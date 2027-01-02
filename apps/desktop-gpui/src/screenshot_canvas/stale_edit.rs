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

use super::model::CanvasEdit;
use crate::i18n::tr;

const KEYWORD: &str = "Cap render";
/// Raised when redactions draw differently, so edits made before are drawn
/// again: 3 keeps a pixelate block's colour.
const VERSION: &str = "3";
const REDRAWN: &str = "Cap redrawn";
const DRAWN_FROM: &str = "Cap project";
/// Beside `edited.png` when a write of a newer edit failed: the image on disk
/// no longer shows the project, so it is stale whatever it covers.
const SUPERSEDED: &str = "edited.superseded";

#[cfg(test)]
pub fn mark(png: Vec<u8>) -> Vec<u8> {
    image_meta::with_text(png, KEYWORD, VERSION)
}

pub(super) fn edit_chunks(
    meta: &image_meta::ImageMeta,
    redrawn: bool,
    drawn_from: Option<&str>,
) -> Vec<u8> {
    let mut chunks = Vec::new();
    if let Some(digest) = drawn_from {
        image_meta::append_text_chunk(&mut chunks, DRAWN_FROM, digest);
    }
    if redrawn {
        image_meta::append_text_chunk(&mut chunks, REDRAWN, "1");
    }
    image_meta::append_text_chunk(&mut chunks, KEYWORD, VERSION);
    chunks.extend(image_meta::png_chunks(meta));
    chunks
}

#[cfg(test)]
fn mark_redrawn(png: Vec<u8>) -> Vec<u8> {
    image_meta::with_text(mark(png), REDRAWN, "1")
}

/// An edit without one (written before it was recorded) counts as drawn
/// from another project.
#[cfg(test)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CanvasSource {
    Window,
    Edited,
    Inverse([u8; 32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Here {
    /// Replaced; `redraw` when the project on disk is the one the editor
    /// showed, so drawing from it gives the edit that failed to save.
    Replaced {
        redraw: bool,
        canvas: Option<CanvasSource>,
    },
    /// Written again since.
    Cleared,
}

/// What this run decided per capture. It outranks the file, so a mark that
/// could not be written still holds while Cap runs, and one that could not
/// be removed after a new edit was written does not make every hand-out
/// draw it again.
fn superseded_here() -> &'static Mutex<HashMap<PathBuf, Here>> {
    static HERE: OnceLock<Mutex<HashMap<PathBuf, Here>>> = OnceLock::new();
    HERE.get_or_init(Default::default)
}

/// Both maps below are keyed like the editor's: a capture reached by two
/// spellings of its path is one capture.
fn here(bundle: &Path) -> Option<Here> {
    let lock = || {
        superseded_here()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    // Most runs replace nothing: a list drawn every frame does not resolve
    // each capture's path.
    if lock().is_empty() {
        return None;
    }
    let key = editor_key(bundle);
    lock().get(&key).copied()
}

fn set_here(bundle: &Path, state: Here) {
    let key = editor_key(bundle);
    superseded_here()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key, state);
}

/// The mark's content when the project on disk is older than the edit that
/// failed to save: nothing is drawn again from it.
const UNSAVED: &[u8] = b"unsaved";
const UNSAVED_WINDOW: &[u8] = b"unsaved window";
const UNSAVED_CANVAS: &[u8] = b"unsaved canvas";
const UNSAVED_INVERSE: &[u8] = b"unsaved inverse ";

/// Where the mark goes when the capture's own folder cannot take it: Cap's
/// data folder, one file per capture, named by a stable hash of its path as
/// the editor spells it.
fn data_mark(bundle: &Path) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in editor_key(bundle).to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    crate::store::app_data_dir()
        .join("replaced-edits")
        .join(format!("{hash:016x}"))
}

/// Whether Cap's data folder may hold marks: it did at launch, or one was
/// written since. Most runs never write one, so a list drawn every frame
/// does not look there for each capture.
fn data_marks_exist() -> &'static std::sync::atomic::AtomicBool {
    static EXIST: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();
    EXIST.get_or_init(|| {
        let dir = crate::store::app_data_dir().join("replaced-edits");
        std::sync::atomic::AtomicBool::new(dir.is_dir())
    })
}

fn write_data_mark(bundle: &Path, content: &[u8]) -> std::io::Result<()> {
    let path = data_mark(bundle);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    data_marks_exist().store(true, std::sync::atomic::Ordering::Relaxed);
    write_mark(&path, content)
}

fn inverse_key(bundle: &Path, key: &[u8]) -> Option<[u8; 32]> {
    if let Ok(key) = key.try_into() {
        return Some(key);
    }
    if key.len() != 64 {
        return None;
    }
    let edit = saved_canvas(bundle)?;
    let project = super::output::project_digest(bundle)?;
    let CanvasSource::Inverse(current) = inverse_source(&edit, &project)? else {
        return None;
    };
    key.chunks_exact(32)
        .any(|entry| entry == current)
        .then_some(current)
}

/// The marks on disk, in the capture's folder and Cap's data folder, taken
/// together: an older mark in one place never hides a newer one in the other.
fn mark_on_disk(bundle: &Path) -> Option<Here> {
    let local = std::fs::read(bundle.join(SUPERSEDED)).ok();
    let data = data_marks_exist()
        .load(std::sync::atomic::Ordering::Relaxed)
        .then(|| std::fs::read(data_mark(bundle)).ok())
        .flatten();
    if local.is_none() && data.is_none() {
        return None;
    }
    let marks = [local.as_deref(), data.as_deref()];
    let inverse = |mark: &[u8]| inverse_key(bundle, mark.strip_prefix(UNSAVED_INVERSE)?);
    Some(Here::Replaced {
        redraw: marks.iter().flatten().all(|mark| mark.is_empty()),
        canvas: if marks.contains(&Some(UNSAVED_CANVAS)) {
            Some(CanvasSource::Edited)
        } else if let Some(mark) = marks
            .iter()
            .flatten()
            .find(|mark| mark.starts_with(UNSAVED_INVERSE))
        {
            Some(match inverse(mark) {
                Some(key)
                    if marks
                        .iter()
                        .flatten()
                        .all(|other| inverse(other) == Some(key)) =>
                {
                    CanvasSource::Inverse(key)
                }
                _ => CanvasSource::Edited,
            })
        } else if marks.contains(&Some(UNSAVED_WINDOW)) {
            Some(CanvasSource::Window)
        } else {
            None
        },
    })
}

/// How many times each capture's edit was replaced this run. A redraw that
/// began before the latest replacement drew from what that replacement made
/// out of date, so it never clears its mark.
fn generations() -> &'static Mutex<HashMap<PathBuf, u64>> {
    static GENERATIONS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    GENERATIONS.get_or_init(Default::default)
}

pub(crate) fn generation(bundle: &Path) -> u64 {
    let key = editor_key(bundle);
    generations()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .copied()
        .unwrap_or(0)
}

/// [`clear_superseded`] for a redraw that began at `generation`: only when
/// the edit was not replaced since. Checked and cleared under one lock, so a
/// replacement landing meanwhile keeps its mark.
pub(crate) fn clear_superseded_since(bundle: &Path, generation: u64) {
    let key = editor_key(bundle);
    let generations = generations()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if generations.get(&key).copied().unwrap_or(0) == generation {
        clear_superseded(bundle);
    }
}

fn edit_state(bundle: &Path) -> Here {
    here(bundle)
        .or_else(|| mark_on_disk(bundle))
        .unwrap_or(Here::Cleared)
}

pub(crate) fn saved_canvas(bundle: &Path) -> Option<CanvasEdit> {
    match std::fs::read(CanvasEdit::path(bundle)) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(CanvasEdit::default()),
        Err(_) => None,
    }
}

pub(super) fn canvas_baseline(edit: &CanvasEdit) -> bool {
    if edit.base.as_deref() == Some(super::window_shot::BARE_WINDOW) {
        let mut geometry = edit.clone();
        geometry.base = None;
        geometry.is_identity()
    } else {
        edit.is_identity()
    }
}

pub(super) fn canvas_source(edit: &CanvasEdit) -> Option<CanvasSource> {
    if edit.is_identity() {
        None
    } else if canvas_baseline(edit) {
        Some(CanvasSource::Window)
    } else {
        Some(CanvasSource::Edited)
    }
}

pub(super) fn inverse_source(edit: &CanvasEdit, project: &str) -> Option<CanvasSource> {
    use sha2::Digest as _;

    canvas_baseline(edit).then(|| {
        let key = sha2::Sha256::new()
            .chain_update(project)
            .chain_update([u8::from(edit.base.is_some())])
            .finalize();
        CanvasSource::Inverse(key.into())
    })
}

fn pending_canvas(bundle: &Path) -> Option<CanvasSource> {
    match edit_state(bundle) {
        Here::Replaced { canvas, .. } => canvas,
        Here::Cleared => None,
    }
}

pub(crate) fn pending_inverse(bundle: &Path) -> bool {
    matches!(pending_canvas(bundle), Some(CanvasSource::Inverse(_)))
}

pub(crate) fn inverse_project_matches(
    bundle: &Path,
    loaded: &std::io::Result<ProjectConfiguration>,
) -> bool {
    let Some(required @ CanvasSource::Inverse(_)) = pending_canvas(bundle) else {
        return true;
    };
    let Some(json) = loaded
        .as_ref()
        .ok()
        .and_then(|config| config.to_file_json().ok())
    else {
        return false;
    };
    let digest = super::output::digest(json.as_bytes());
    if saved_canvas(bundle).and_then(|edit| inverse_source(&edit, &digest)) != Some(required) {
        return false;
    }
    let verified = Here::Replaced {
        redraw: false,
        canvas: Some(required),
    };
    let key = editor_key(bundle);
    let mut states = superseded_here()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *states.entry(key).or_insert(verified) == verified
}

fn write_mark(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if !content.starts_with(UNSAVED_INVERSE) {
        return std::fs::write(path, content);
    }
    use std::io::Write as _;

    let mut staged = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| std::io::Error::other("Missing marker directory"))?,
    )?;
    staged.write_all(content)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

fn stage_inverse(bundle: &Path, old: &[u8; 32], new: &[u8; 32]) -> std::io::Result<PathBuf> {
    let local = bundle.join(SUPERSEDED);
    let data = data_mark(bundle);
    let content = [UNSAVED_INVERSE, old, new].concat();
    let (path, other) = if write_mark(&local, &content).is_ok() {
        (local, data)
    } else {
        if let Some(dir) = data.parent() {
            std::fs::create_dir_all(dir)?;
        }
        data_marks_exist().store(true, std::sync::atomic::Ordering::Relaxed);
        write_mark(&data, &content)?;
        (data, local)
    };
    match std::fs::read(&other) {
        Ok(bytes)
            if bytes
                .strip_prefix(UNSAVED_INVERSE)
                .and_then(|key| inverse_key(bundle, key))
                == Some(*old) =>
        {
            std::fs::remove_file(other)?
        }
        Ok(_) => return Err(std::io::Error::other("The screenshot marker changed")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound || other.is_dir() => {}
        Err(error) => return Err(error),
    }
    Ok(path)
}

pub(crate) fn write_project(bundle: &Path, config: &ProjectConfiguration) -> std::io::Result<()> {
    let Some(required @ CanvasSource::Inverse(old)) = pending_canvas(bundle) else {
        return config.write(bundle);
    };
    let changed = || std::io::Error::other("The screenshot project changed");
    let edit = saved_canvas(bundle).ok_or_else(changed)?;
    let current = super::output::project_digest(bundle).ok_or_else(changed)?;
    if inverse_source(&edit, &current) != Some(required) {
        return Err(changed());
    }
    let digest = super::output::digest(config.to_file_json()?.as_bytes());
    let Some(next @ CanvasSource::Inverse(new)) = inverse_source(&edit, &digest) else {
        return Err(changed());
    };
    if next == required {
        return config.write(bundle);
    }

    // Either side of the atomic project rename must be recoverable after a crash.
    let path = stage_inverse(bundle, &old, &new)?;
    if saved_canvas(bundle).as_ref() != Some(&edit)
        || super::output::project_digest(bundle).as_ref() != Some(&current)
    {
        return Err(changed());
    }
    config.write(bundle)?;
    record_replacement(bundle, false, Some(next));
    if let Err(error) = write_mark(&path, &[UNSAVED_INVERSE, &new].concat()) {
        tracing::warn!(%error, "retaining both screenshot recovery keys");
    }
    Ok(())
}

pub(super) fn needs_editor_save(bundle: &Path) -> bool {
    pending_canvas(bundle).is_some()
}

pub(super) fn needs_canvas_output(bundle: &Path) -> bool {
    saved_canvas(bundle).is_none_or(|edit| {
        edit.crop.is_some()
            || !edit.layers.is_empty()
            || (edit.base.is_some() && !canvas_baseline(&edit))
    })
}

pub(super) fn canvas_source_matches(bundle: &Path, loaded: Option<&CanvasEdit>) -> bool {
    !needs_editor_save(bundle) && editor_source_matches(bundle, loaded, false)
}

pub(crate) fn editor_source_matches(
    bundle: &Path,
    loaded: Option<&CanvasEdit>,
    reverting: bool,
) -> bool {
    saved_canvas(bundle).is_some_and(|saved| {
        match pending_canvas(bundle) {
            Some(required @ CanvasSource::Inverse(_)) => {
                let current = super::output::project_digest(bundle)
                    .and_then(|digest| inverse_source(&saved, &digest));
                if current != Some(required) {
                    return false;
                }
            }
            Some(CanvasSource::Window) if !reverting && saved.base.is_none() => return false,
            Some(CanvasSource::Edited) if !reverting && canvas_baseline(&saved) => return false,
            _ => {}
        }
        loaded.map_or_else(|| saved.is_identity(), |edit| *edit == saved)
    })
}

#[cfg(test)]
pub fn supersede(bundle: &Path, project_saved: bool) -> bool {
    supersede_attempt(bundle, project_saved, None)
}

fn record_replacement(bundle: &Path, redraw: bool, canvas: Option<CanvasSource>) {
    let key = editor_key(bundle);
    *generations()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key)
        .or_default() += 1;
    set_here(bundle, Here::Replaced { redraw, canvas });
}

/// A write of the editor's newer edit failed: the older `edited.png` stays on
/// disk but is never handed out as current. It is drawn again from the
/// project first, or refused; `project_saved` is whether the project on disk
/// is the one the editor showed, and without it nothing is drawn from it.
/// The mark goes in the capture's folder, else in Cap's data folder, so it
/// outlives this run; `false` when neither could take it. The next edit the
/// editor writes clears it.
pub(super) fn supersede_attempt(
    bundle: &Path,
    project_saved: bool,
    attempted_canvas: Option<CanvasSource>,
) -> bool {
    let missing = super::output::edited_image(bundle).is_none();
    let saved = saved_canvas(bundle);
    let pending = pending_canvas(bundle);
    let canvas = attempted_canvas
        .filter(|source| {
            !matches!(source, CanvasSource::Window)
                || !matches!(pending, Some(CanvasSource::Inverse(_)))
        })
        .or(pending)
        .or_else(|| {
            saved
                .as_ref()
                .map_or(Some(CanvasSource::Edited), canvas_source)
        });
    if missing && canvas.is_none() {
        return true;
    }
    // A project does not identify the canvas or the files it referenced
    // when the write failed. Only an editor save can confirm those pixels.
    let redraw = project_saved && !missing && canvas.is_none();
    record_replacement(bundle, redraw, canvas);
    let inverse;
    let content: &[u8] = match canvas {
        Some(CanvasSource::Inverse(key)) => {
            inverse = [UNSAVED_INVERSE, &key].concat();
            &inverse
        }
        Some(CanvasSource::Window) => UNSAVED_WINDOW,
        Some(CanvasSource::Edited) => UNSAVED_CANVAS,
        None if redraw => b"",
        None => UNSAVED,
    };
    let local = bundle.join(SUPERSEDED);
    let written = write_mark(&local, content).or_else(|error| {
        tracing::warn!(bundle = %bundle.display(), %error, "the capture's folder did not take the replaced-edit mark");
        write_data_mark(bundle, content)
    });
    match written {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(bundle = %bundle.display(), %error, "could not mark the older edit as replaced");
            false
        }
    }
}

/// An edit was written: what it replaced is current again.
pub fn clear_superseded(bundle: &Path) {
    set_here(bundle, Here::Cleared);
    let data = data_marks_exist()
        .load(std::sync::atomic::Ordering::Relaxed)
        .then(|| data_mark(bundle));
    for path in std::iter::once(bundle.join(SUPERSEDED)).chain(data) {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::error!(path = %path.display(), %error, "could not clear the replaced-edit mark");
            }
            _ => {}
        }
    }
}

fn superseded(bundle: &Path) -> bool {
    matches!(edit_state(bundle), Here::Replaced { .. })
}

/// Whether a stale edit may be drawn again from the project on disk. Only
/// from a project that reads: without it the render would be the capture
/// itself, redactions and all left out. A replaced edit is drawn from any
/// project that reads (what it misses may be any edit), unless this run
/// knows that project is older than the edit that failed to save.
pub(crate) fn can_redraw(bundle: &Path) -> bool {
    if super::output::edited_image(bundle).is_none() && needs_canvas_output(bundle) {
        return false;
    }
    match edit_state(bundle) {
        Here::Replaced { redraw, canvas } => {
            redraw && canvas.is_none() && ProjectConfiguration::load(bundle).is_ok()
        }
        Here::Cleared => hides_anything(bundle, false) == Some(true),
    }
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

pub(crate) fn project_appeared(bundle: &Path) -> bool {
    bundle.join("project-config.json").try_exists().unwrap_or(true)
        || needs_saved_project(&super::output::edited_path(bundle))
}

pub(crate) fn needs_saved_project(edited: &Path) -> bool {
    let Some(drawn_from) = head_text(edited, DRAWN_FROM) else {
        return false;
    };
    ![
        crate::screenshot_output::capture_config(),
        ProjectConfiguration::default(),
    ]
    .iter()
    .any(|config| {
        config
            .to_file_json()
            .is_ok_and(|json| super::output::digest(json.as_bytes()) == drawn_from)
    })
}

/// The project did not read, or was read again after it was lost and no edit
/// has been saved since: what it held is not on screen.
pub fn project_lost(bundle: &Path, loaded: &std::io::Result<ProjectConfiguration>) -> bool {
    let edited = super::output::edited_path(bundle);
    loaded.as_ref().is_err_and(|error| {
        error.kind() != std::io::ErrorKind::NotFound || needs_saved_project(&edited)
    }) || (lost_project(bundle) && !marked_by_any_version(&edited))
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

type Stamp = Option<(SystemTime, u64)>;

/// The project by content (`None` when there is none, `Some(None)` when it
/// is there but does not read), and the head of the edit, where its markers
/// are.
type Content = (Option<Option<String>>, Option<String>, bool);

type Seen = ([Stamp; 3], Content);

struct Verdict {
    seen: Seen,
    /// All files were last written well before they were read, so a write
    /// since carries a later time: their stamps alone tell it apart.
    settled: bool,
    stale: bool,
}

/// The most a file system rounds modification times by (FAT keeps two
/// seconds), and a margin. Two writes closer than that can share a time.
const TICK: std::time::Duration = std::time::Duration::from_secs(3);

fn seen() -> &'static Mutex<HashMap<PathBuf, Verdict>> {
    static SEEN: OnceLock<Mutex<HashMap<PathBuf, Verdict>>> = OnceLock::new();
    SEEN.get_or_init(Default::default)
}

fn stamp(path: &Path) -> Stamp {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| Some((meta.modified().ok()?, meta.len())))
}

fn content(bundle: &Path, edited: &Path, project: &Path) -> Content {
    use std::io::Read as _;
    #[cfg(test)]
    READS.with(|reads| reads.set(reads.get() + 1));
    let project = match std::fs::read(project) {
        Ok(bytes) => Some(Some(super::output::digest(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(None),
    };
    let mut head = Vec::new();
    let edit = std::fs::File::open(edited)
        .and_then(|file| file.take(1 << 16).read_to_end(&mut head))
        .ok()
        .map(|_| super::output::digest(&head));
    (
        project,
        edit,
        !edited.is_file() && needs_canvas_output(bundle),
    )
}

/// Whether what the files held, read after `checked_at`, can only change
/// with their stamps.
fn settled(stamps: [Stamp; 3], checked_at: SystemTime) -> bool {
    stamps
        .into_iter()
        .flatten()
        .all(|(modified, _)| modified + TICK <= checked_at)
}

#[cfg(test)]
thread_local! {
    static JUDGED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    pub(crate) static LAST_REDRAW: std::cell::Cell<Option<Job>> = const { std::cell::Cell::new(None) };
}

/// The capture's edit predates the marker and covers a redaction (or its
/// project was lost), so handing it out would hand out a redaction drawn the
/// old way; or no edit was drawn yet while the project hides something (or
/// cannot be read), so the capture itself would be handed out. Remembered per
/// edit and project: history and cards ask while they draw, so a project
/// written a while before it was checked is known by its stamp alone, and
/// one written just now by what it holds.
pub fn is_stale(bundle: &Path) -> bool {
    let edited = super::output::edited_path(bundle);
    let project = bundle.join("project-config.json");
    let canvas = CanvasEdit::path(bundle);
    let stamps = || [stamp(&edited), stamp(&project), stamp(&canvas)];
    let before = stamps();
    // A newer edit failed to save over this one: stale whatever it covers.
    if superseded(bundle) {
        return true;
    }
    if let Some(stale) = seen().lock().ok().and_then(|seen| {
        let verdict = seen.get(&edited)?;
        (verdict.settled && verdict.seen.0 == before).then_some(verdict.stale)
    }) {
        return stale;
    }
    let mut checked_at = SystemTime::now();
    let mut key = (before, content(bundle, &edited, &project));
    // Matched and marked settled under one lock: a verdict put in meanwhile
    // for newer files is never marked settled on this one's reading.
    if let Some(stale) = seen().lock().ok().and_then(|mut seen| {
        let verdict = seen
            .get_mut(&edited)
            .filter(|verdict| verdict.seen == key)?;
        verdict.settled |= settled(before, checked_at);
        Some(verdict.stale)
    }) {
        return stale;
    }
    // Kept only when nothing changed while it was judged, so a verdict is
    // never remembered for a project it was not drawn from.
    for _ in 0..3 {
        let stale = judge(bundle, &edited, &key);
        let at = SystemTime::now();
        let after = (stamps(), content(bundle, &edited, &project));
        if after == key {
            if let Ok(mut seen) = seen().lock() {
                let settled = settled(key.0, checked_at);
                seen.insert(
                    edited,
                    Verdict {
                        seen: key,
                        settled,
                        stale,
                    },
                );
            }
            return stale;
        }
        (key, checked_at) = (after, at);
    }
    true
}

fn judge(
    bundle: &Path,
    edited: &Path,
    ([edit, _, _], (project, _, missing_canvas)): &Seen,
) -> bool {
    #[cfg(test)]
    JUDGED.with(|judged| judged.set(judged.get() + 1));
    if *missing_canvas {
        return true;
    }
    match (edit, project) {
        (Some(_), _) if !marked_by_any_version(edited) => {
            lost_project(bundle) || has_redaction(bundle) != Some(false)
        }
        // An earlier version's edit is drawn again only where that can be
        // done: its project reads and covers a redaction. Otherwise it is
        // judged like a current one, so a good edit saved after a project
        // was recovered is still handed out.
        (Some(_), project) => {
            (project.is_some()
                && head_text(edited, DRAWN_FROM).as_ref()
                    != project.as_ref().and_then(Option::as_ref)
                && hides_anything(bundle, false) != Some(false))
                || (!marked(edited) && has_redaction(bundle) == Some(true))
        }
        (None, project) => {
            lost_project(bundle)
                || (project.is_some() && hides_anything(bundle, false) != Some(false))
        }
    }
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
    let generation = generation(bundle);
    let check = bundle.to_path_buf();
    let before = tokio::task::spawn_blocking(move || {
        is_stale(&check).then(|| (sources(&check), super::output::project_digest(&check)))
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some((before, drawn_from)) = before else {
        return Ok(false);
    };
    let readable = bundle.to_path_buf();
    if !tokio::task::spawn_blocking(move || can_redraw(&readable))
        .await
        .map_err(|error| error.to_string())?
    {
        return Err("The capture's project cannot be read".into());
    }
    let started = Instant::now();
    let image = crate::screenshot_output::render_bundle_unedited(bundle.to_path_buf()).await?;
    let target = bundle.to_path_buf();
    let written = tokio::task::spawn_blocking(move || {
        // A turn writes the edit under this hold; the redraw waits for it.
        let _held = super::turn::hold(&target);
        // Replaced while it rendered (a save failed in the editor): what it
        // drew is out of date, so it is dropped and the mark stays.
        if sources(&target) != before || super::stale_edit::generation(&target) != generation {
            return Ok(false);
        }
        if !canvas_source_matches(
            &target,
            super::canvas_info(&target).as_ref().map(|info| &info.edit),
        ) {
            return Err("The capture's canvas source could not be loaded".into());
        }
        super::output::write_redrawn_edit_since(&image, &target, drawn_from.as_deref(), generation)
            .map(|_| true)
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
    #[cfg(test)]
    LAST_REDRAW.set(Some(job.clone()));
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

    /// A marked edit whose newer edit failed to write is stale whatever the
    /// project covers (Black Out included), and current again once a new
    /// edit is written.
    #[test]
    fn a_replaced_edit_is_stale_until_a_new_edit_is_written() {
        use cap_project::RedactStyle;
        for redaction in [
            Some(RedactStyle::BlackOut),
            Some(RedactStyle::Pixelate),
            None,
        ] {
            let dir = tempfile::tempdir().unwrap();
            bundle_with(dir.path(), redaction, true);
            assert!(!is_stale(dir.path()), "{redaction:?}");
            supersede(dir.path(), true);
            assert!(is_stale(dir.path()), "{redaction:?} replaced");
            assert!(can_redraw(dir.path()), "drawn from the saved project");
            assert!(super::super::output::display_image(dir.path()).is_none());
            assert!(redacted_edit(dir.path()).is_none());

            super::super::output::write_edit(&image::RgbaImage::new(4, 4), dir.path()).unwrap();
            assert!(!is_stale(dir.path()), "{redaction:?} written again");
        }
        let none = tempfile::tempdir().unwrap();
        supersede(none.path(), true);
        assert!(!none.path().join(SUPERSEDED).exists(), "nothing to replace");
    }

    /// What a later run of Cap knows: only what is on disk.
    fn forget_here(bundle: &Path) {
        superseded_here()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&editor_key(bundle));
    }

    /// A redraw that began under one spelling of a capture's path keeps the
    /// mark a failed save left under another: both are one capture.
    #[test]
    fn two_spellings_of_a_capture_share_its_mark() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("shot.cap");
        std::fs::create_dir(&bundle).unwrap();
        bundle_with(&bundle, Some(cap_project::RedactStyle::BlackOut), true);
        #[cfg(not(unix))]
        let other = bundle.canonicalize().unwrap();
        #[cfg(unix)]
        let other = {
            let alias = dir.path().join("alias");
            std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
            alias.join("shot.cap")
        };
        assert_ne!(bundle, other);

        let began = generation(&bundle);
        assert!(supersede(&other, false));
        assert_eq!(generation(&bundle), began + 1);
        assert!(matches!(
            here(&bundle),
            Some(Here::Replaced { redraw: false, .. })
        ));
        clear_superseded_since(&bundle, began);
        assert!(other.join(SUPERSEDED).exists(), "the newer mark stays");
        assert!(is_stale(&bundle) && is_stale(&other));
        assert!(!can_redraw(&bundle), "its project did not save");

        clear_superseded_since(&bundle, generation(&other));
        assert!(!other.join(SUPERSEDED).exists());
        assert!(!is_stale(&bundle) && !is_stale(&other));
    }

    /// The mark outlives a quit: in the capture's folder, or in Cap's data
    /// folder when the capture's folder is read-only, with whether the
    /// project saved.
    #[cfg(unix)]
    #[test]
    fn a_replaced_edit_stays_stale_after_cap_restarts() {
        use std::os::unix::fs::PermissionsExt as _;

        let saved = tempfile::tempdir().unwrap();
        bundle_with(saved.path(), Some(cap_project::RedactStyle::BlackOut), true);
        assert!(supersede(saved.path(), true));
        forget_here(saved.path());
        assert!(is_stale(saved.path()));
        assert!(can_redraw(saved.path()), "its project saved");

        let locked = tempfile::tempdir().unwrap();
        bundle_with(
            locked.path(),
            Some(cap_project::RedactStyle::BlackOut),
            true,
        );
        let writable = std::fs::metadata(locked.path()).unwrap().permissions();
        std::fs::set_permissions(locked.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let written = supersede(locked.path(), false);
        let in_bundle = locked.path().join(SUPERSEDED).is_file();
        forget_here(locked.path());
        let stale = is_stale(locked.path());
        let redraw = can_redraw(locked.path());
        let in_data = data_mark(locked.path()).is_file();
        std::fs::set_permissions(locked.path(), writable).unwrap();
        assert!(written);
        assert!(stale, "stale after a restart");
        assert!(!redraw, "its project did not save");
        if !in_bundle {
            assert!(in_data, "kept in Cap's data folder");
        }

        clear_superseded(locked.path());
        forget_here(locked.path());
        assert!(!data_mark(locked.path()).exists());
        assert!(!is_stale(locked.path()), "a written edit clears both");
    }

    /// A redraw that began before the edit was replaced (both saves failing
    /// in the editor meanwhile) never clears the newer mark; one that began
    /// after it does.
    #[test]
    fn a_redraw_from_before_a_replacement_keeps_its_mark() {
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), true);
        let started = generation(dir.path());
        assert!(supersede(dir.path(), false));
        let digest = super::super::output::project_digest(dir.path());
        super::super::output::write_redrawn_edit_since(
            &image::RgbaImage::new(4, 4),
            dir.path(),
            digest.as_deref(),
            started,
        )
        .unwrap();
        assert!(is_stale(dir.path()), "the newer mark stays");
        assert!(!can_redraw(dir.path()));

        let now = generation(dir.path());
        super::super::output::write_redrawn_edit_since(
            &image::RgbaImage::new(4, 4),
            dir.path(),
            digest.as_deref(),
            now,
        )
        .unwrap();
        assert!(!is_stale(dir.path()), "a redraw from after it clears it");
    }

    /// An older mark in the capture's folder (project saved) and a newer one
    /// that only Cap's data folder took (project not saved): the newer one
    /// still counts.
    #[test]
    fn an_older_mark_never_hides_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), true);
        assert!(supersede(dir.path(), true));
        write_data_mark(dir.path(), UNSAVED).unwrap();
        forget_here(dir.path());
        assert!(is_stale(dir.path()));
        assert!(matches!(
            mark_on_disk(dir.path()),
            Some(Here::Replaced { redraw: false, .. })
        ));
        assert!(
            !can_redraw(dir.path()),
            "the newer mark's project did not save"
        );

        clear_superseded(dir.path());
        forget_here(dir.path());
        assert_eq!(mark_on_disk(dir.path()), None, "a written edit clears both");
    }

    /// A replaced edit whose project did not save is not drawn again from the
    /// older project this run: it stays stale and every hand-out refuses it.
    #[test]
    fn a_replaced_edit_over_an_unsaved_project_is_not_drawn_again() {
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::BlackOut), true);
        supersede(dir.path(), false);
        assert!(is_stale(dir.path()));
        assert!(!can_redraw(dir.path()), "the project on disk is older");
    }

    /// A mark whose file cannot be removed after a new edit was written does
    /// not keep the edit stale this run (each hand-out would draw it again).
    #[cfg(unix)]
    #[test]
    fn a_mark_that_cannot_be_removed_does_not_keep_the_edit_stale() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), true);
        assert!(supersede(dir.path(), true));
        let writable = std::fs::metadata(dir.path()).unwrap().permissions();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        clear_superseded(dir.path());
        let left = dir.path().join(SUPERSEDED).is_file();
        let stale = is_stale(dir.path());
        std::fs::set_permissions(dir.path(), writable).unwrap();
        if !left {
            // Running as root: the mark could be removed after all.
            return;
        }
        assert!(!stale, "cleared this run although the file stays");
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

    #[test]
    fn canvas_output_missing_after_a_crop_or_flatten() {
        use super::super::model::{CanvasEdit, IRect};
        use super::super::output::{display_image, write_edit};

        for edit in [
            CanvasEdit {
                crop: Some(IRect::new(1, 0, 3, 4)),
                ..Default::default()
            },
            CanvasEdit {
                base: Some("flattened-1.png".into()),
                ..Default::default()
            },
        ] {
            let dir = tempfile::tempdir().unwrap();
            let bundle = dir.path();
            let image = image::RgbaImage::new(4, 4);
            image.save(bundle.join("original.png")).unwrap();
            crate::screenshot_output::capture_config()
                .write(bundle)
                .unwrap();
            assert!(!is_stale(bundle));
            edit.save(bundle).unwrap();
            let path = write_edit(&image, bundle).unwrap();
            assert_eq!(display_image(bundle), Some(path.clone()));
            std::fs::remove_file(&path).unwrap();
            assert!(!bundle.join(SUPERSEDED).exists());
            assert!(display_image(bundle).is_none());
            assert!(!can_redraw(bundle));
            std::fs::create_dir(&path).unwrap();
            assert!(display_image(bundle).is_none());
            std::fs::remove_dir(&path).unwrap();
            write_edit(&image, bundle).unwrap();
            assert_eq!(display_image(bundle), Some(path));
        }
    }

    #[tokio::test]
    async fn canvas_output_redraw_checks_the_loaded_source() {
        use super::super::model::{CanvasEdit, IRect};
        use super::super::output::{display_image, write_edit};

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        crate::screenshot_output::capture_config()
            .write(bundle)
            .unwrap();
        let original = image::RgbaImage::from_pixel(8, 4, image::Rgba([100, 0, 0, 255]));
        original.save(bundle.join("original.png")).unwrap();
        let previous = image::RgbaImage::new(8, 4);
        let path = write_edit(&previous, bundle).unwrap();
        let flattened = bundle.join("flattened-1.png");
        CanvasEdit {
            base: Some("flattened-1.png".into()),
            ..Default::default()
        }
        .save(bundle)
        .unwrap();
        assert!(supersede(bundle, true));
        let canvas = CanvasEdit::path(bundle);
        let saved = std::fs::read(&canvas).unwrap();
        std::fs::remove_file(&canvas).unwrap();
        forget_here(bundle);
        assert!(refresh(bundle.to_owned()).await.is_err());
        assert!(display_image(bundle).is_none());
        assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
        assert!(!canvas_source_matches(bundle, Some(&CanvasEdit::default())));
        std::fs::write(canvas, saved).unwrap();
        for damaged in [false, true] {
            if damaged {
                std::fs::write(&flattened, b"invalid").unwrap();
            }
            assert!(refresh(bundle.to_owned()).await.is_err());
            assert!(display_image(bundle).is_none());
            assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
        }
        let restored = image::RgbaImage::from_pixel(8, 4, image::Rgba([0, 100, 0, 255]));
        restored.save(&flattened).unwrap();
        assert!(refresh(bundle.to_owned()).await.is_err());
        assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
        write_edit(&restored, bundle).unwrap();
        assert_eq!(display_image(bundle), Some(path.clone()));
        CanvasEdit {
            crop: Some(IRect::new(1, 0, 6, 4)),
            ..Default::default()
        }
        .save(bundle)
        .unwrap();
        assert!(supersede(bundle, true));
        assert!(refresh(bundle.to_owned()).await.is_err());
        assert!(display_image(bundle).is_none());
    }

    #[tokio::test]
    async fn canvas_output_waits_for_the_editor_after_a_replacement() {
        use super::super::model::IRect;
        use super::super::output::{display_image, write_edit};

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        crate::screenshot_output::capture_config()
            .write(bundle)
            .unwrap();
        let original = image::RgbaImage::from_pixel(16, 8, image::Rgba([100, 0, 0, 255]));
        original.save(bundle.join("original.png")).unwrap();
        let previous = image::RgbaImage::new(8, 8);
        let path = write_edit(&previous, bundle).unwrap();
        let mut edit = CanvasEdit {
            crop: Some(IRect::new(8, 0, 8, 8)),
            ..Default::default()
        };
        edit.save(bundle).unwrap();
        assert!(supersede(bundle, true));
        forget_here(bundle);
        edit.crop = Some(IRect::new(0, 0, 8, 8));
        edit.save(bundle).unwrap();
        assert!(refresh(bundle.to_owned()).await.is_err());
        assert!(display_image(bundle).is_none());
        assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
    }

    #[tokio::test]
    async fn canvas_output_keeps_the_crop_on_its_layer() {
        use super::super::model::{CanvasLayer, IRect};
        use super::super::output::{display_image, write_edit};

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        crate::screenshot_output::capture_config()
            .write(bundle)
            .unwrap();
        let original = image::RgbaImage::from_pixel(8, 4, image::Rgba([100, 0, 0, 255]));
        original.save(bundle.join("original.png")).unwrap();
        let previous = image::RgbaImage::new(8, 4);
        let path = write_edit(&previous, bundle).unwrap();
        let layer = bundle.join("layer-1.png");
        let mut edit = CanvasEdit {
            layers: vec![CanvasLayer {
                file: "layer-1.png".into(),
                x: -8,
                y: 0,
            }],
            crop: Some(IRect::new(0, 0, 8, 4)),
            ..Default::default()
        };
        edit.save(bundle).unwrap();
        assert!(supersede(bundle, true));
        assert!(refresh(bundle.to_owned()).await.is_err());
        assert!(display_image(bundle).is_none());
        assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
        let restored = image::RgbaImage::from_pixel(8, 4, image::Rgba([0, 100, 0, 255]));
        restored.save(&layer).unwrap();
        assert!(refresh(bundle.to_owned()).await.is_err());
        assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
        write_edit(&restored, bundle).unwrap();
        assert_eq!(display_image(bundle), Some(path.clone()));
        edit.crop = None;
        edit.save(bundle).unwrap();
        std::fs::write(layer, b"invalid").unwrap();
        assert!(supersede(bundle, true));
        assert!(refresh(bundle.to_owned()).await.is_err());
        std::fs::remove_file(path).unwrap();
        clear_superseded(bundle);
        assert!(display_image(bundle).is_none());
    }

    #[test]
    fn canvas_output_reuses_a_settled_sidecar_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        assert!(!is_stale(bundle));
        let edit = CanvasEdit {
            base: Some("flattened-1.png".into()),
            ..Default::default()
        };
        edit.save(bundle).unwrap();
        let path = CanvasEdit::path(bundle);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now().checked_sub(TICK * 2).unwrap())
            .unwrap();
        assert!(is_stale(bundle));
        let reads = READS.get();
        assert!(is_stale(bundle));
        assert_eq!(READS.get(), reads);
        std::fs::remove_file(path).unwrap();
        assert!(!is_stale(bundle));
        assert!(READS.get() > reads);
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

    /// Sets the project's and the edit's modification times to `tick`, as
    /// writes in one file system time tick would leave them.
    fn same_tick(dir: &Path, tick: SystemTime) {
        for path in [
            dir.join("project-config.json"),
            super::super::output::edited_path(dir),
        ] {
            if let Ok(file) = std::fs::File::options().write(true).open(&path) {
                file.set_modified(tick).unwrap();
            }
        }
    }

    /// A time no check has settled yet however slow the run: an hour
    /// ahead, so what the files hold is always read.
    fn fresh() -> SystemTime {
        SystemTime::now() + std::time::Duration::from_secs(3600)
    }

    fn masked(config: &mut ProjectConfiguration, x: f32) {
        config.annotations = vec![cap_project::Annotation {
            id: "mask".into(),
            annotation_type: AnnotationType::Mask,
            x: x.into(),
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
            style: None,
        }];
    }

    /// A project written again within one modification time tick is told
    /// apart by what it holds: a mask added to it is never shown uncovered.
    #[test]
    fn a_project_changed_in_the_same_tick_is_checked_again() {
        let tick = fresh();
        // No edit yet: the capture itself is shown until a mask is added.
        let unedited = tempfile::tempdir().unwrap();
        let mut config = crate::screenshot_output::capture_config();
        config.write(unedited.path()).unwrap();
        same_tick(unedited.path(), tick);
        assert!(!is_stale(unedited.path()));
        masked(&mut config, 0.);
        config.write(unedited.path()).unwrap();
        same_tick(unedited.path(), tick);
        assert!(is_stale(unedited.path()), "a mask added in the same tick");
        assert!(super::super::output::display_image(unedited.path()).is_none());

        // An edit drawn from the project before a mask was added to it.
        let edited = tempfile::tempdir().unwrap();
        let mut config = crate::screenshot_output::capture_config();
        config.write(edited.path()).unwrap();
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        super::super::output::write_edit(&image, edited.path()).unwrap();
        same_tick(edited.path(), tick);
        assert!(!is_stale(edited.path()));
        masked(&mut config, 0.);
        config.write(edited.path()).unwrap();
        same_tick(edited.path(), tick);
        assert!(is_stale(edited.path()), "a mask added in the same tick");
        assert!(super::super::output::display_image(edited.path()).is_none());

        // Moved, with the project's size unchanged: an edit drawn from the
        // project before the move does not show where the mask is now.
        super::super::output::write_edit(&image, edited.path()).unwrap();
        same_tick(edited.path(), tick);
        let before = std::fs::metadata(edited.path().join("project-config.json")).unwrap();
        assert!(!is_stale(edited.path()), "drawn from the project there");
        masked(&mut config, 1.);
        config.write(edited.path()).unwrap();
        same_tick(edited.path(), tick);
        let after = std::fs::metadata(edited.path().join("project-config.json")).unwrap();
        assert_eq!(
            (before.len(), before.modified().unwrap()),
            (after.len(), after.modified().unwrap())
        );
        assert!(is_stale(edited.path()), "the mask moved in the same tick");
    }

    /// An edit written again within one tick at the same size is told apart
    /// by its head: one drawn from another project is never shown as current.
    #[test]
    fn an_edit_rewritten_in_the_same_tick_is_checked_again() {
        let tick = fresh();
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), true);
        same_tick(dir.path(), tick);
        let edited = super::super::output::edited_path(dir.path());
        let before = std::fs::metadata(&edited).unwrap().len();
        assert!(!is_stale(dir.path()), "drawn from the project there");

        let rgb = vec![200u8; 4 * 4 * 3];
        let png =
            cap_gpui_kernels::png::encode(&rgb, 4, 4, image::ExtendedColorType::Rgb8).unwrap();
        let other = "0".repeat(64);
        std::fs::write(&edited, with_project(mark(png), Some(&other))).unwrap();
        same_tick(dir.path(), tick);
        assert_eq!(std::fs::metadata(&edited).unwrap().len(), before);
        assert!(is_stale(dir.path()), "drawn from another project");
        assert!(super::super::output::display_image(dir.path()).is_none());
    }

    /// Asked again with nothing changed, the verdict is remembered: a list
    /// drawn every frame does not load each capture's project again.
    #[test]
    fn an_unchanged_capture_is_not_judged_again() {
        let judged = || JUDGED.with(std::cell::Cell::get);
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), true);
        let start = judged();
        assert!(!is_stale(dir.path()));
        assert_eq!(judged(), start + 1);
        for _ in 0..10 {
            assert!(!is_stale(dir.path()));
        }
        assert_eq!(judged(), start + 1, "remembered");

        let mut config = ProjectConfiguration::load(dir.path()).unwrap();
        masked(&mut config, 2.);
        config.write(dir.path()).unwrap();
        assert!(is_stale(dir.path()));
        assert_eq!(judged(), start + 2, "judged again once it changed");
        assert!(is_stale(dir.path()));
        assert_eq!(judged(), start + 2);
    }

    /// A project last written well before it was checked is known by its
    /// stamp: asking again reads nothing. One written just now is read
    /// each time, but not judged again.
    #[test]
    fn a_settled_project_is_not_read_again() {
        let reads = || READS.with(std::cell::Cell::get);
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), true);
        same_tick(dir.path(), SystemTime::now() - TICK * 2);
        assert!(!is_stale(dir.path()));
        let start = reads();
        for _ in 0..10 {
            assert!(!is_stale(dir.path()));
        }
        assert_eq!(reads(), start, "known by its stamp");

        let mut config = ProjectConfiguration::load(dir.path()).unwrap();
        masked(&mut config, 3.);
        config.write(dir.path()).unwrap();
        same_tick(dir.path(), fresh());
        assert!(is_stale(dir.path()));
        let start = reads();
        assert!(is_stale(dir.path()));
        assert_eq!(reads(), start + 1, "written just now: read again");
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

#[cfg(test)]
mod speed_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    fn previous(
        png: Vec<u8>,
        meta: &image_meta::ImageMeta,
        redrawn: bool,
        project: Option<&str>,
    ) -> Vec<u8> {
        let tagged = image_meta::tag_png(png, meta);
        with_project(
            if redrawn {
                mark_redrawn(tagged)
            } else {
                mark(tagged)
            },
            project,
        )
    }

    #[test]
    fn streamed_edits_preserve_metadata_and_marker_order() {
        use cap_gpui_kernels::png;
        let rgba = vec![42; 121 * 72 * 4];
        let color = image::ExtendedColorType::Rgba8;
        let plain = png::encode(&rgba, 121, 72, color).unwrap();
        for meta in [
            image_meta::ImageMeta::default(),
            image_meta::ImageMeta {
                dpi: Some(144.),
                colour: image_meta::Colour::Srgb,
            },
        ] {
            for redrawn in [false, true] {
                for project in [None, Some("abc")] {
                    let mut out = Vec::new();
                    let writer = image_meta::PngChunkWriter::new(
                        &mut out,
                        edit_chunks(&meta, redrawn, project),
                    );
                    png::write(writer, &rgba, 121, 72, color).unwrap();
                    assert_eq!(out, previous(plain.clone(), &meta, redrawn, project));
                }
            }
        }
    }

    #[test]
    #[ignore = "optimized benchmark"]
    fn bench_edit_markers() {
        use std::io::Write as _;
        let rgba: Vec<_> = (0..1920u32 * 1080 * 4)
            .scan(37u32, |state, _| {
                *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                Some((*state >> 24) as u8)
            })
            .collect();
        let encoded =
            cap_gpui_kernels::png::encode(&rgba, 1920, 1080, image::ExtendedColorType::Rgba8)
                .unwrap();
        let meta = image_meta::ImageMeta {
            dpi: Some(144.),
            colour: image_meta::Colour::Srgb,
        };
        let render = |stream| {
            let mut png = Vec::new();
            if stream {
                let mut writer = image_meta::PngChunkWriter::new(
                    &mut png,
                    edit_chunks(&meta, true, Some("abc")),
                );
                for data in encoded.chunks(65536) {
                    writer.write_all(data).unwrap();
                }
                png
            } else {
                for data in encoded.chunks(65536) {
                    png.extend_from_slice(data);
                }
                previous(png, &meta, true, Some("abc"))
            }
        };
        assert_eq!(render(false), render(true));
        for stream in [false, true] {
            let mut times = [std::time::Duration::ZERO; 13];
            for t in &mut times {
                let start = Instant::now();
                black_box(render(stream));
                *t = start.elapsed();
            }
            times.sort_unstable();
            eprintln!("stream={stream} {:?}", times[6]);
        }
    }
}
