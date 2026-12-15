use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use cap_meetings::{
    library::{AudioTrack, DocKind, DocMeta, Library, ListFilter, TrashFilter},
    session::StopReason,
    settings::MeetingSettings,
    transcript::{Gap, LogLine, Source, Transcript, append_jsonl},
};
use chrono::{Duration, Utc};

use super::{audio_file, capture, engine::AudioPart, timeline};

pub const SETTINGS_FILE: &str = "settings.json";
pub const CALENDARS_FILE: &str = "calendars.json";
pub const CALENDAR_CACHE_FILE: &str = "calendar-cache.json";
pub const TEMPLATES_FILE: &str = "templates.json";
pub const AUDIO_PARTS_KEY: &str = "audioParts";
/// Set while a meeting's ledger still holds audio to transcribe again.
pub const REPAIR_KEY: &str = "repairPending";
pub const FINISH_KEY: &str = "finishPending";
/// Set on a meeting closed after Cap quit unexpectedly, until shown.
pub const RECOVERED_KEY: &str = "recovered";
/// The meeting does not keep its audio, so a scratch copy outside the note
/// stands in until the meeting is complete (only repair reads it).
pub const SCRATCH_KEY: &str = "scratchAudio";
pub const SCRATCH_PARTS_KEY: &str = "scratchParts";
const SCRATCH_DIR: &str = "scratch-audio";

/// Where scratch copies live: the app's own data, never a note's folder,
/// so nothing lists, plays or uploads them.
pub fn scratch_root() -> PathBuf {
    meetings_dir().join(SCRATCH_DIR)
}

pub fn scratch_dir_in(root: &Path, doc_id: &str) -> PathBuf {
    let safe: String = doc_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    root.join(safe)
}

pub fn scratch_dir(doc_id: &str) -> PathBuf {
    scratch_dir_in(&scratch_root(), doc_id)
}

// A capture can open its files before the metadata save. Rollovers use
// the same session number, even when the first file is no longer present.
pub fn resume_suffix(
    meeting: &cap_meetings::library::MeetingDetails,
    dirs: &[&Path],
) -> io::Result<String> {
    let mut occupied = std::collections::HashSet::<usize>::new();
    let mut reserve = |file: &str| {
        let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
        if let Some((stem, rest)) = name.split_once('-')
            && (stem.eq_ignore_ascii_case("you") || stem.eq_ignore_ascii_case("others"))
            && let Some((number, _)) = rest.split_once('.')
            && let Ok(number) = number.parse::<usize>()
        {
            occupied.insert(number);
        }
    };
    let mut count = 0;
    for key in [AUDIO_PARTS_KEY, SCRATCH_PARTS_KEY] {
        if let Some(parts) = meeting.extra.get(key).and_then(|v| v.as_array()) {
            count += parts.len();
            for file in parts.iter().filter_map(part_file) {
                reserve(file);
            }
        }
    }
    for track in &meeting.audio {
        reserve(&track.file);
    }
    for dir in dirs {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            if let Some(file) = entry?.file_name().to_str() {
                reserve(file);
            }
        }
    }
    let mut next = count.max(1) + 1;
    while occupied.contains(&next) {
        next += 1;
    }
    Ok(format!("-{next}"))
}

/// Deletes a meeting's scratch copy and forgets it.
pub fn drop_scratch_in(root: &Path, meta: &mut DocMeta) {
    let dir = scratch_dir_in(root, &meta.id);
    if dir.exists()
        && let Err(error) = fs::remove_dir_all(&dir)
    {
        tracing::warn!(%error, "could not delete a meeting's scratch audio");
        return;
    }
    set_flag(meta, SCRATCH_KEY, false);
    if let Some(meeting) = meta.meeting.as_mut() {
        meeting.extra.remove(SCRATCH_PARTS_KEY);
    }
}

/// Where a recording that started with Keep audio on begins in the kept
/// parts. It stays until the meeting is complete, when Keep audio as it is
/// then decides whether that audio stays.
pub const KEPT_FROM_KEY: &str = "keptAudioFrom";

/// Applies Keep audio as it is once the meeting is complete: on, a scratch
/// copy joins the note; off, the scratch copy goes, and so does the audio
/// this recording kept. An earlier recording's kept audio stays. Returns
/// whether `meta` changed.
pub fn settle_audio_in(library: &Library, root: &Path, meta: &mut DocMeta, keep: bool) -> bool {
    let (Ok(audio_dir), Some(meeting)) = (library.audio_dir(&meta.id), meta.meeting.as_mut())
    else {
        return false;
    };
    let Some(base) = audio_dir.parent() else {
        return false;
    };
    let scratch = scratch_dir_in(root, &meta.id);
    let kept_from = meeting.extra.remove(KEPT_FROM_KEY);
    let had_scratch = meeting.extra.get(SCRATCH_KEY).and_then(|v| v.as_bool()) == Some(true);
    if kept_from.is_none() && !had_scratch {
        return false;
    }
    let mut kept = parts_list(meeting, AUDIO_PARTS_KEY);
    let mut left = Vec::new();
    let mut files_changed = false;
    if keep && had_scratch {
        if let Err(error) = fs::create_dir_all(&audio_dir) {
            tracing::warn!(%error, "could not make a meeting's audio folder");
        }
        for mut part in parts_list(meeting, SCRATCH_PARTS_KEY) {
            let Some(name) = part_file(&part).map(str::to_string) else {
                continue;
            };
            let (from, to) = (scratch.join(&name), audio_dir.join(&name));
            // Moved by an earlier pass whose save did not land: it is kept.
            let moved = match (from.exists(), to.exists()) {
                (false, false) => continue,
                (false, true) => Ok(()),
                (true, true) => Err(io::Error::from(io::ErrorKind::AlreadyExists)),
                (true, false) => fs::rename(&from, &to),
            };
            match moved {
                Ok(()) => {
                    let side_from = cap_meetings::levels::sidecar_path(&from);
                    if side_from.exists()
                        && let Err(error) =
                            fs::rename(&side_from, cap_meetings::levels::sidecar_path(&to))
                    {
                        tracing::warn!(%error, "could not keep a meeting's level log");
                    }
                    part["file"] = format!("{}/{name}", cap_meetings::library::AUDIO_DIR).into();
                    kept.push(part);
                    files_changed = true;
                }
                Err(error) => {
                    tracing::warn!(%error, "could not keep a meeting's scratch audio");
                    left.push(part);
                }
            }
        }
    } else if !keep && let Some(from) = kept_from.and_then(|v| v.as_u64()) {
        let since = kept.split_off((from as usize).min(kept.len()));
        files_changed = !since.is_empty();
        let boundary = kept.len();
        for part in since {
            let path = part_file(&part).map(|file| base.join(file));
            match path.as_ref().map(fs::remove_file) {
                Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => {
                    tracing::warn!(%error, "could not delete a meeting's audio");
                    kept.push(part);
                }
                _ => {
                    if let Some(path) = &path {
                        let _ = fs::remove_file(cap_meetings::levels::sidecar_path(path));
                    }
                }
            }
        }
        // What could not be deleted is tried again at the next pass.
        if kept.len() > boundary {
            meeting.extra.insert(KEPT_FROM_KEY.into(), boundary.into());
        }
    }
    if files_changed {
        meeting
            .extra
            .insert(AUDIO_PARTS_KEY.into(), serde_json::Value::Array(kept));
    }
    if !left.is_empty() {
        meeting
            .extra
            .insert(SCRATCH_PARTS_KEY.into(), serde_json::Value::Array(left));
    } else if had_scratch {
        drop_scratch_in(root, meta);
    }
    if files_changed {
        let tracks = audio_tracks(library, &meta.id);
        if let Some(meeting) = meta.meeting.as_mut() {
            meeting.audio = tracks;
        }
    }
    true
}

/// Meetings an earlier run finished without applying Keep audio (it quit or
/// crashed while their notes were being written): settled now, before the
/// sweep of old scratch copies. Returns the ids settled.
pub fn settle_finished(
    library: &Library,
    root: &Path,
    keep: bool,
    opened: &OpenedHere,
) -> Vec<String> {
    let Ok(listing) = library.list(&ListFilter {
        kind: Some(DocKind::Meeting),
        trash: TrashFilter::Include,
        folder_id: None,
    }) else {
        return Vec::new();
    };
    let mut settled = Vec::new();
    for listed in listing.docs {
        let waiting = listed.meeting.as_ref().is_some_and(|m| {
            m.ended_at.is_some()
                && (m.extra.contains_key(KEPT_FROM_KEY) || flag(&listed, SCRATCH_KEY))
        });
        if !waiting || flag(&listed, REPAIR_KEY) {
            continue;
        }
        let opened = opened.lock();
        let _meta = cap_meetings::library::lock_meta();
        if opened.contains(&listed.id) {
            continue;
        }
        let Ok(mut meta) = library.load(&listed.id) else {
            continue;
        };
        if flag(&meta, REPAIR_KEY) || !settle_audio_in(library, root, &mut meta, keep) {
            continue;
        }
        if library.save(&meta).is_ok() {
            settled.push(meta.id.clone());
        }
    }
    settled
}

fn parts_list(
    meeting: &cap_meetings::library::MeetingDetails,
    key: &str,
) -> Vec<serde_json::Value> {
    meeting
        .extra
        .get(key)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// A part's file, relative to its folder: only files inside the meeting's
/// own folder.
fn part_file(part: &serde_json::Value) -> Option<&str> {
    let file = part.get("file")?.as_str()?;
    let path = Path::new(file);
    (!file.contains("..") && !path.is_absolute() && !path.has_root()).then_some(file)
}

/// A scratch copy written to this recently may belong to a meeting that is
/// recording right now (its files change every 2 s).
const SCRATCH_IN_USE: std::time::Duration = std::time::Duration::from_secs(120);

/// When the copy's files were last written (the folder's own time when it
/// holds none).
fn newest_write(dir: &Path) -> Option<std::time::SystemTime> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .max()
        .or_else(|| fs::metadata(dir).ok()?.modified().ok())
}

/// Scratch copies nobody needs any more (their meeting is gone, or has
/// nothing left to repair, and nothing has written to them for a while):
/// deleted. Returns the ids removed.
pub fn drop_stale_scratch_in(root: &Path, needed: impl Fn(&str) -> bool) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let recent = newest_write(&entry.path())
            .and_then(|at| at.elapsed().ok())
            .is_none_or(|age| age < SCRATCH_IN_USE);
        if needed(&name) || recent {
            continue;
        }
        match fs::remove_dir_all(entry.path()) {
            Ok(()) => removed.push(name),
            Err(error) => tracing::warn!(%error, "could not delete stale scratch audio"),
        }
    }
    removed
}

/// Set when a repair added words after the notes were written, or the
/// person changed who is left out of them.
pub const NOTES_STALE_KEY: &str = "notesStale";
/// A repair that adds this many characters is worth new notes.
pub const NOTES_STALE_CHARS: usize = 80;
/// Which lines were left out of the notes when the summary was written
/// ([`Transcript::left_out_basis`]). Missing: none were.
pub const NOTES_LEFT_OUT_KEY: &str = "notesLeftOut";

/// Which lines were left out when the summary was written.
pub fn notes_left_out(meta: &DocMeta) -> &str {
    meta.meeting
        .as_ref()
        .and_then(|m| m.extra.get(NOTES_LEFT_OUT_KEY))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

pub fn set_notes_left_out(meta: &mut DocMeta, basis: &str) {
    let Some(meeting) = meta.meeting.as_mut() else {
        return;
    };
    if basis.is_empty() {
        meeting.extra.remove(NOTES_LEFT_OUT_KEY);
    } else {
        meeting
            .extra
            .insert(NOTES_LEFT_OUT_KEY.into(), serde_json::Value::from(basis));
    }
}

/// Whether the saved summary was written with the lines left out that
/// `transcript` leaves out now. One written before a voice was left out
/// can hold its words.
pub fn summary_follows(meta: &DocMeta, transcript: &Transcript) -> bool {
    notes_left_out(meta) == transcript.left_out_basis()
}

/// After the person changed who is left out of the notes, or a summary was
/// written: one written under other choices is offered for an update, and a
/// finished meeting's count of voices follows the transcript.
/// Returns whether the note changed.
pub fn follow_left_out(library: &Library, doc_id: &str, transcript: &Transcript) -> bool {
    let _lock = cap_meetings::library::lock_meta();
    let Ok(mut meta) = library.load(doc_id) else {
        return false;
    };
    let mut changed = sync_speaker_count(&mut meta, transcript);
    if meta.meeting.as_ref().is_some_and(|m| m.has_enhanced)
        && !summary_follows(&meta, transcript)
        && set_flag(&mut meta, NOTES_STALE_KEY, true)
    {
        changed = true;
    }
    if !changed {
        return false;
    }
    match library.save(&meta) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "could not offer to update the notes");
            false
        }
    }
}

/// A finished meeting's count of voices, which the notes list shows, follows
/// its transcript. Returns whether it changed.
fn sync_speaker_count(meta: &mut DocMeta, transcript: &Transcript) -> bool {
    let Some(meeting) = meta.meeting.as_mut().filter(|m| m.ended_at.is_some()) else {
        return false;
    };
    let speakers = transcript.speaker_count();
    if meeting.speaker_count() == Some(speakers as u64) {
        return false;
    }
    meeting.set_speaker_count(speakers);
    true
}

/// After lines of a finished meeting were edited (deleted, moved to another
/// voice): its count of voices follows. Returns whether the note changed.
pub fn follow_speakers(library: &Library, doc_id: &str, transcript: &Transcript) -> bool {
    let _lock = cap_meetings::library::lock_meta();
    let Ok(mut meta) = library.load(doc_id) else {
        return false;
    };
    if !sync_speaker_count(&mut meta, transcript) {
        return false;
    }
    match library.save(&meta) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "could not save the meeting's voices");
            false
        }
    }
}

pub fn has_audio(gap: &Gap, parts: &[AudioPart]) -> bool {
    parts
        .iter()
        .any(|p| p.source == gap.source && p.offset_samples < gap.end_sample)
}

pub fn register_capture(
    library: &Library,
    meta: &mut DocMeta,
) -> cap_meetings::library::Result<()> {
    if let Some(meeting) = meta.meeting.as_mut() {
        meeting.ended_at = None;
        meeting.stop_reason = None;
    }
    library.save(meta)
}

pub fn resume_pending(meta: &DocMeta) -> bool {
    flag(meta, FINISH_KEY)
        || scan_pending(meta)
        || meta.meeting.as_ref().is_some_and(|meeting| {
            meeting.started_at.is_some()
                && meeting.ended_at.is_none()
                && [AUDIO_PARTS_KEY, SCRATCH_PARTS_KEY].iter().any(|key| {
                    meeting
                        .extra
                        .get(*key)
                        .and_then(|v| v.as_array())
                        .is_some_and(|parts| parts.iter().any(|part| part_file(part).is_some()))
                })
        })
}

pub fn ledger_end_ms(gaps: &[Gap]) -> u64 {
    gaps.iter()
        .map(|gap| timeline::samples_to_ms(gap.end_sample))
        .max()
        .unwrap_or(0)
}

/// The gaps a meeting can still fill: their track's audio was kept.
pub fn repairable(gaps: &[Gap], parts: &[AudioPart]) -> Vec<Gap> {
    gaps.iter()
        .filter(|g| has_audio(g, parts))
        .cloned()
        .collect()
}
/// Recorded audio after the last line this close is left alone: it is the
/// end of a line already written, not speech nobody transcribed.
const TAIL_MARGIN_MS: u64 = 300;

pub fn meetings_dir() -> PathBuf {
    crate::store::app_data_dir().join("meetings")
}

pub fn documents_dir() -> PathBuf {
    crate::store::app_data_dir().join("documents")
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// Sees each temp file the moment it exists, before any byte is in it.
    static TEMP_CREATED: std::cell::RefCell<Option<Box<dyn FnMut(&Path)>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn watch_temp_files(watch: Option<Box<dyn FnMut(&Path)>>) {
    TEMP_CREATED.with(|slot| *slot.borrow_mut() = watch);
}

/// A watch for [`watch_temp_files`] that records each temp file's
/// permission bits and length.
#[cfg(all(test, unix))]
pub(crate) fn private_watch() -> (
    std::rc::Rc<std::cell::RefCell<Vec<(u32, u64)>>>,
    Box<dyn FnMut(&Path)>,
) {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = seen.clone();
    let watch = Box::new(move |tmp: &Path| {
        let len = fs::metadata(tmp).map(|m| m.len()).unwrap_or(u64::MAX);
        sink.borrow_mut().push((mode(tmp), len));
    });
    (seen, watch)
}

#[cfg(all(test, unix))]
pub(crate) fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0)
}

/// Reads a JSON store file. One that exists but cannot be read as `T` (cut
/// short, or written by a later version) is moved aside first, so the next
/// save starts a new file instead of overwriting what it held.
pub fn read_store<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".unreadable");
            tracing::warn!(%error, "a meetings store file is unreadable; keeping it aside");
            if let Err(error) = fs::rename(path, &aside) {
                tracing::warn!(%error, "could not move the unreadable store file aside");
            }
            None
        }
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically(path, bytes, false)
}

/// [`atomic_write`] for secrets (calendar refresh tokens, feed addresses):
/// the temp file is owner-only from the moment it exists, so nothing is ever
/// readable by other users, and so is the folder that holds it.
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically(path, bytes, true)
}

fn write_atomically(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = create_temp(&tmp, private)?;
        #[cfg(test)]
        TEMP_CREATED.with(|slot| {
            if let Some(watch) = slot.borrow_mut().as_mut() {
                watch(&tmp);
            }
        });
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn create_temp(tmp: &Path, private: bool) -> io::Result<fs::File> {
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        return fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp);
    }
    #[cfg(not(unix))]
    let _ = private;
    fs::File::create(tmp)
}

pub fn load_settings() -> MeetingSettings {
    settings_in(&meetings_dir())
}

/// The meetings settings saved in `dir`. Until a dictionary is saved, the
/// caption words saved before it existed join it.
fn settings_in(dir: &Path) -> MeetingSettings {
    let json = fs::read_to_string(dir.join(SETTINGS_FILE)).ok();
    let mut settings = json
        .as_deref()
        .map_or_else(MeetingSettings::default, MeetingSettings::from_json);
    if !has_dictionary(json.as_deref()) {
        settings.transcription.adopt_hints(&saved_caption_words(
            crate::store::transcription_hints_saved(),
        ));
    }
    settings
}

/// Dictionary entries for Studio captions: the ones someone added
/// (`user_entries`) to the dictionary the Dictionary page shows, so caption
/// words saved before the dictionary existed spell captions too. Cap's own
/// entries stay out.
pub fn caption_entries(dir: &Path) -> Vec<cap_meetings::dictionary::Entry> {
    settings_in(dir).transcription.user_entries()
}

/// Settings written before the dictionary existed (or none at all).
fn has_dictionary(json: Option<&str>) -> bool {
    json.and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .is_some_and(|value| value["transcription"].get("dictionary").is_some())
}

/// Caption words someone chose; Cap's own example list is not a choice.
pub fn saved_caption_words(saved: Option<Vec<String>>) -> Vec<String> {
    match saved {
        Some(words)
            if words
                != crate::store::DEFAULT_TRANSCRIPTION_HINTS
                    .iter()
                    .map(|w| (*w).to_string())
                    .collect::<Vec<_>>() =>
        {
            words
        }
        _ => Vec::new(),
    }
}

pub fn save_settings(settings: &MeetingSettings) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(settings)?;
    atomic_write(&meetings_dir().join(SETTINGS_FILE), &bytes)
}

pub fn entropy() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    nanos ^ (u64::from(std::process::id()) << 32) ^ TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
}

pub fn audio_tracks(library: &Library, id: &str) -> Vec<AudioTrack> {
    let Ok(dir) = library.audio_dir(id) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ogg") && !n.starts_with('.'))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|name| {
            let source = if name.starts_with(capture::audio_stem(Source::System)) {
                Source::System
            } else {
                Source::Mic
            };
            let duration_ms = audio_file::probe_duration_ms(&dir.join(&name)).unwrap_or(0);
            AudioTrack {
                source,
                file: format!("{}/{name}", cap_meetings::library::AUDIO_DIR),
                codec: "opus".into(),
                duration_ms,
            }
        })
        .collect()
}

/// The meeting's saved files and where each starts on its timeline.
pub fn audio_parts(library: &Library, meta: &DocMeta) -> Vec<AudioPart> {
    audio_parts_with(library, meta, &scratch_root())
}

fn restrict_parts(parts: &mut Vec<AudioPart>, subset: Option<&serde_json::Value>) {
    if let Some(subset) = subset
        && let Ok(allowed) = serde_json::from_value::<Vec<(Source, u64)>>(subset.clone())
    {
        parts.retain(|part| allowed.contains(&(part.source, part.offset_samples)));
    }
}

/// The kept files (relative to the note) and any scratch copy (relative to
/// its scratch folder).
pub fn audio_parts_with(library: &Library, meta: &DocMeta, scratch_root: &Path) -> Vec<AudioPart> {
    let mut parts = Vec::new();
    if let Some(base) = library
        .audio_dir(&meta.id)
        .ok()
        .and_then(|d| d.parent().map(Path::to_path_buf))
    {
        parts.extend(parts_under(meta, AUDIO_PARTS_KEY, &base));
    }
    parts.extend(parts_under(
        meta,
        SCRATCH_PARTS_KEY,
        &scratch_dir_in(scratch_root, &meta.id),
    ));
    parts
}

fn parts_under(meta: &DocMeta, key: &str, base: &Path) -> Vec<AudioPart> {
    meta.meeting
        .as_ref()
        .and_then(|m| m.extra.get(key))
        .and_then(|v| v.as_array())
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| {
                    let file = part_file(part)?;
                    let source: Source =
                        serde_json::from_value(part.get("source")?.clone()).ok()?;
                    let offset_ms = part.get("offsetMs").and_then(|v| v.as_u64()).unwrap_or(0);
                    Some(AudioPart {
                        source,
                        path: base.join(file),
                        offset_samples: timeline::ms_to_samples(offset_ms),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

// A writer flushes both Opus headers before its first packet. A crash
// there leaves no duration for the decoder and no audio to recover.
fn empty_opus_recording(path: &Path) -> bool {
    fn complete_page(page: &[u8], flags: u8, number: u32) -> bool {
        if page.len() < 28
            || !page.starts_with(b"OggS\0")
            || page[5] != flags
            || page[6..14] != [0; 8]
            || page[18..22] != number.to_le_bytes()
            || page[26] != 1
            || page[27] == 255
            || page.len() != 28 + usize::from(page[27])
        {
            return false;
        }
        let mut crc = 0u32;
        for (index, &byte) in page.iter().enumerate() {
            if !(22..26).contains(&index) {
                crc ^= u32::from(byte) << 24;
            }
            for _ in 0..8 {
                crc = if crc & 0x8000_0000 == 0 {
                    crc << 1
                } else {
                    (crc << 1) ^ 0x04c1_1db7
                };
            }
        }
        page[22..26] == crc.to_le_bytes()
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let Some((head, tags)) = bytes.split_at_checked(47) else {
        return false;
    };
    complete_page(head, 2, 0)
        && complete_page(tags, 0, 1)
        && head[14..18] == tags[14..18]
        && head[28..].starts_with(b"OpusHead\x01\x01")
        && head[40..44] == 16_000u32.to_le_bytes()
        && head[46] == 0
        && tags[28..].starts_with(b"OpusTags")
        && tags.get(40..44) == Some(b"Lavf")
}

/// What each track recorded after its last written line: the part a crash
/// cut off before it was transcribed.
pub(super) fn tail_gaps(
    parts: &[AudioPart],
    transcript: &Transcript,
) -> (Vec<Gap>, Vec<(Source, u64)>, u64) {
    let mut recorded_ms = 0;
    let mut gaps = Vec::new();
    let mut unreadable = Vec::new();
    let min_ms = u64::from(cap_meetings::segment::SegmenterConfig::default().min_speech_ms);
    let session_start = parts
        .iter()
        .filter(|part| {
            !part
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| {
                    stem.rsplit_once(".r")
                        .is_some_and(|(_, index)| index.parse::<u64>().is_ok())
                })
        })
        .map(|part| part.offset_samples)
        .max()
        .unwrap_or(0);
    for source in [Source::Mic, Source::System] {
        let mut covered = Vec::new();
        for gap in transcript.gaps().iter().filter(|g| g.source == source) {
            if gap.segments.is_empty() {
                covered.push((gap.start_sample, gap.end_sample));
            } else {
                covered.extend(
                    gap.segments
                        .iter()
                        .map(|&(start, len)| (start, start.saturating_add(len))),
                );
            }
        }
        for part in parts
            .iter()
            .filter(|p| p.source == source && p.offset_samples >= session_start)
        {
            let Some(duration_ms) = audio_file::probe_duration_ms(&part.path) else {
                match fs::metadata(&part.path) {
                    Ok(file) if file.len() == 0 => continue,
                    Ok(file) if file.len() <= 329 && empty_opus_recording(&part.path) => continue,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    _ => {
                        unreadable.push((source, part.offset_samples));
                        continue;
                    }
                }
            };
            let end = part
                .offset_samples
                .saturating_add(timeline::ms_to_samples(duration_ms));
            recorded_ms = recorded_ms.max(timeline::samples_to_ms(end));
            let start = transcript
                .utterances()
                .iter()
                .filter(|u| {
                    u.source == source
                        && u.is_final
                        && timeline::ms_to_samples(u.start_ms) < end
                        && timeline::ms_to_samples(u.end_ms) > part.offset_samples
                })
                .map(|u| u.end_ms)
                .max()
                .map_or(part.offset_samples, |ms| {
                    timeline::ms_to_samples(ms.saturating_add(TAIL_MARGIN_MS))
                });
            for (start_sample, end_sample) in cap_meetings::sweep::uncovered(start, end, &covered) {
                if timeline::samples_to_ms(end_sample - start_sample) < min_ms {
                    continue;
                }
                gaps.push(Gap {
                    id: Gap::id_for(source, start_sample),
                    source,
                    start_sample,
                    end_sample,
                    segments: Vec::new(),
                    reason: super::engine::reason::TAIL.into(),
                });
            }
        }
    }
    (gaps, unreadable, recorded_ms)
}

pub fn settle_and_sweep_at_launch(
    library: &Library,
    root: &Path,
    keep: bool,
    opened: &OpenedHere,
) -> (Vec<String>, Vec<String>) {
    let settled = settle_finished(library, root, keep, opened);
    if !settled.is_empty() {
        tracing::info!(
            count = settled.len(),
            keep,
            "earlier meetings' audio follows Keep audio"
        );
    }
    let pending = pending_repairs(library);
    // A list that could not be read says nothing about what is still
    // needed: nothing is deleted on its word.
    let Some((needed, done)) = scratch_needs(library) else {
        return (settled, pending);
    };
    let removed = drop_stale_scratch_in(root, |name| {
        let among = |ids: &[String]| {
            ids.iter()
                .any(|id| scratch_dir_in(Path::new(""), id).as_os_str() == name)
        };
        // Nothing was learnt about this one's note: kept while a note may
        // stand there, and not for good.
        let unsure = || !(note_is_gone(library, name) || unsure_too_long(&root.join(name)));
        among(&pending) || among(&needed) || (!among(&done) && unsure())
    });
    if !removed.is_empty() {
        tracing::info!(
            count = removed.len(),
            "deleted scratch audio nothing needs any more"
        );
    }
    (settled, pending)
}

/// What the notes that were read say of their scratch audio: the ones that
/// still need it (waiting for a repair, or still listing some), then the
/// ones that need none. A note whose record could not be read, or that the
/// list passed over, is in neither (what it needs is unknown). `None` when
/// the notes could not be listed at all.
fn scratch_needs(library: &Library) -> Option<(Vec<String>, Vec<String>)> {
    let listing = match library.list(&ListFilter {
        kind: None,
        trash: TrashFilter::Include,
        folder_id: None,
    }) {
        Ok(listing) => listing,
        Err(error) => {
            tracing::warn!(%error, "the notes could not be listed; scratch audio is left as it is");
            return None;
        }
    };
    let (needed, done): (Vec<DocMeta>, Vec<DocMeta>) = listing.docs.into_iter().partition(|meta| {
        let repair = flag(meta, REPAIR_KEY) && !meta.is_trashed();
        let listed = flag(meta, SCRATCH_KEY)
            && meta
                .meeting
                .as_ref()
                .is_some_and(|m| !parts_list(m, SCRATCH_PARTS_KEY).is_empty());
        repair || listed
    });
    let ids = |docs: Vec<DocMeta>| docs.into_iter().map(|meta| meta.id).collect();
    Some((ids(needed), ids(done)))
}

/// No note stands where the note of this scratch folder would be: no
/// folder, or a folder with no record in it (what a delete that did not
/// finish leaves). Not knowing counts as still there.
fn note_is_gone(library: &Library, name: &str) -> bool {
    match library.doc_dir(name) {
        Ok(dir) => matches!(
            dir.join(cap_meetings::library::DOC_FILE).try_exists(),
            Ok(false)
        ),
        // No note can have this name.
        Err(_) => true,
    }
}

/// Scratch audio of a note nothing could be learnt about is kept this long
/// after it was last written (as long as Trash keeps a note), not for good.
const SCRATCH_UNSURE_FOR: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);

fn unsure_too_long(scratch: &Path) -> bool {
    newest_write(scratch)
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age > SCRATCH_UNSURE_FOR)
}

pub fn ready_to_repair(meta: &DocMeta) -> bool {
    flag(meta, REPAIR_KEY)
        && !flag(meta, FINISH_KEY)
        && meta.meeting.as_ref().is_some_and(|m| m.ended_at.is_some())
}

/// Meetings whose ledger still holds audio to transcribe again.
pub fn pending_repairs(library: &Library) -> Vec<String> {
    let Ok(listing) = library.list(&ListFilter {
        kind: Some(DocKind::Meeting),
        trash: TrashFilter::Exclude,
        folder_id: None,
    }) else {
        return Vec::new();
    };
    listing
        .docs
        .into_iter()
        .filter(ready_to_repair)
        .map(|meta| meta.id)
        .collect()
}

/// Applies "Keep audio for": deletes the audio of meetings that ended longer
/// ago than `days`, except meetings in `busy` or still waiting for a repair
/// that reads their audio.
pub fn sweep_old_audio(
    library: &Library,
    now: chrono::DateTime<Utc>,
    days: u32,
    busy: &[String],
    opened: &OpenedHere,
) -> Vec<String> {
    match library.sweep_audio_claimed(now, days, |meta| {
        opened.claim(meta, busy, flag(meta, REPAIR_KEY))
    }) {
        Ok(swept) => cleaned(swept, "could not delete a meeting's old audio"),
        Err(error) => {
            tracing::warn!(%error, "could not delete old meeting audio");
            Vec::new()
        }
    }
}

/// Empties trash older than the 30 days the trash promises, except items in
/// `busy` (open in a window).
pub fn purge_old_trash(
    library: &Library,
    now: chrono::DateTime<Utc>,
    busy: &[String],
    opened: &OpenedHere,
) -> Vec<String> {
    match library.purge_trash_claimed(now, |meta| opened.claim(meta, busy, false)) {
        Ok(purged) => cleaned(purged, "could not delete an old item in the trash"),
        Err(error) => {
            tracing::warn!(%error, "could not empty old trash");
            Vec::new()
        }
    }
}

fn cleaned(result: cap_meetings::library::Cleaned, message: &str) -> Vec<String> {
    for (doc_id, error) in &result.failed {
        tracing::warn!(%doc_id, %error, "{message}");
    }
    result.done
}

pub fn flag(meta: &DocMeta, key: &str) -> bool {
    meta.meeting
        .as_ref()
        .and_then(|m| m.extra.get(key))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub fn set_flag(meta: &mut DocMeta, key: &str, on: bool) -> bool {
    let Some(meeting) = meta.meeting.as_mut() else {
        return false;
    };
    let was = meeting
        .extra
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if on {
        meeting
            .extra
            .insert(key.into(), serde_json::Value::Bool(true));
    } else {
        meeting.extra.remove(key);
    }
    was != on
}

/// Audio a meeting never received (the app was held up), in ms, added up
/// over its recordings, until the person dismisses the note's line about it.
pub const MISSED_AUDIO_KEY: &str = "missedAudioMs";

pub fn missed_audio_ms(meta: &DocMeta) -> u64 {
    meta.meeting
        .as_ref()
        .and_then(|m| m.extra.get(MISSED_AUDIO_KEY))
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
}

/// Adds what one recording missed; a clean recording changes nothing.
pub fn add_missed_audio(meta: &mut DocMeta, ms: u64) -> bool {
    if ms == 0 {
        return false;
    }
    let total = missed_audio_ms(meta).saturating_add(ms);
    let Some(meeting) = meta.meeting.as_mut() else {
        return false;
    };
    meeting
        .extra
        .insert(MISSED_AUDIO_KEY.into(), serde_json::Value::from(total));
    true
}

pub fn clear_missed_audio(meta: &mut DocMeta) -> bool {
    meta.meeting
        .as_mut()
        .is_some_and(|m| m.extra.remove(MISSED_AUDIO_KEY).is_some())
}

/// How many finishes in a row left a meeting with audio still waiting for
/// its words.
pub const REPAIR_TRIES_KEY: &str = "repairTries";
/// After this many, the repair stops: whatever kept those words out (audio
/// that ends early, a model that hears nothing there) won't change by
/// itself, and every launch would try again for nothing.
pub const REPAIR_TRIES_MAX: u64 = 3;

pub fn mark_finishing(meta: &mut DocMeta) {
    set_flag(meta, FINISH_KEY, true);
    set_flag(meta, REPAIR_KEY, true);
}

const REPAIR_AFTER_KEY: &str = "repairAfter";
const SCAN_PARTS_KEY: &str = "tailScanParts";
const GAP_TRIES_KEY: &str = "repairGapTries";

pub fn scan_pending(meta: &DocMeta) -> bool {
    meta.meeting
        .as_ref()
        .is_some_and(|m| m.extra.contains_key(SCAN_PARTS_KEY))
}

pub fn waiting_for_reset(meta: &DocMeta) -> bool {
    let now = Utc::now().timestamp();
    meta.meeting
        .as_ref()
        .and_then(|m| m.extra.get(REPAIR_AFTER_KEY))
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|until| until > now && until <= now + 86_400)
}

pub fn migrate_repair_tries(library: &Library, meta: &DocMeta, existing: &[Gap]) -> bool {
    if !meta.meeting.as_ref().is_some_and(|m| {
        m.extra.contains_key(REPAIR_TRIES_KEY) && !m.extra.contains_key(GAP_TRIES_KEY)
    }) {
        return true;
    }
    let _lock = cap_meetings::library::lock_meta();
    let Ok(mut current) = library.load(&meta.id) else {
        return false;
    };
    seed_repair_tries(&mut current, existing);
    library.save(&current).is_ok()
}

pub fn seed_repair_tries(meta: &mut DocMeta, existing: &[Gap]) -> bool {
    let Some(meeting) = meta.meeting.as_mut() else {
        return false;
    };
    if !meeting.extra.contains_key(GAP_TRIES_KEY)
        && let Some(tries) = meeting.extra.get(REPAIR_TRIES_KEY).and_then(|v| v.as_u64())
    {
        let counts: serde_json::Map<_, _> = existing
            .iter()
            .map(|gap| (gap.id.clone(), tries.into()))
            .collect();
        meeting.extra.insert(GAP_TRIES_KEY.into(), counts.into());
        return true;
    }
    false
}

pub fn exhausted(meta: &DocMeta, gap: &Gap) -> bool {
    meta.meeting
        .as_ref()
        .and_then(|m| m.extra.get(GAP_TRIES_KEY))
        .and_then(|v| v.get(&gap.id))
        .and_then(|v| v.as_u64())
        .is_some_and(|tries| tries >= REPAIR_TRIES_MAX)
}

pub fn excluded_from_repair(meta: &DocMeta, gaps: &[Gap], parts: &[AudioPart]) -> Vec<Gap> {
    let waiting = meta
        .meeting
        .as_ref()
        .and_then(|m| m.extra.get(SCAN_PARTS_KEY))
        .and_then(|v| serde_json::from_value::<Vec<(Source, u64)>>(v.clone()).ok())
        .unwrap_or_default();
    gaps.iter()
        .filter(|gap| {
            exhausted(meta, gap)
                || waiting.iter().any(|&(source, offset)| {
                    source == gap.source
                        && offset < gap.end_sample
                        && !parts.iter().any(|part| {
                            part.source == source
                                && part.offset_samples > offset
                                && part.offset_samples <= gap.start_sample
                        })
                })
        })
        .cloned()
        .collect()
}

pub fn only_exhausted_gaps(meta: &DocMeta, gaps: &[Gap], parts: &[AudioPart]) -> bool {
    gaps.iter().any(|g| exhausted(meta, g))
        && gaps
            .iter()
            .all(|g| exhausted(meta, g) || !has_audio(g, parts))
}

pub fn pending_gaps(meta: &DocMeta, gaps: &[Gap]) -> Vec<Gap> {
    gaps.iter()
        .filter(|g| !exhausted(meta, g))
        .cloned()
        .collect()
}

#[cfg(test)]
pub fn after_repair(meta: &mut DocMeta, open: bool) -> (bool, bool) {
    let attempts = open.then(|| ("gap".to_string(), true));
    after_drain(meta, attempts.as_slice(), false, None)
}

pub fn after_drain(
    meta: &mut DocMeta,
    open: &[(String, bool)],
    disk_failed: bool,
    wait: Option<super::engine::RepairWait>,
) -> (bool, bool) {
    if disk_failed {
        mark_finishing(meta);
        return (true, false);
    }
    let awaiting_scan = scan_pending(meta);
    let Some(meeting) = meta.meeting.as_mut() else {
        return (false, false);
    };
    meeting.extra.remove(REPAIR_AFTER_KEY);
    let legacy = meeting
        .extra
        .remove(REPAIR_TRIES_KEY)
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let prior = meeting.extra.remove(GAP_TRIES_KEY);
    let mut counts = prior
        .as_ref()
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    counts.retain(|id, count| {
        awaiting_scan
            || count.as_u64().is_some_and(|n| n >= REPAIR_TRIES_MAX)
            || open.iter().any(|(gap, _)| gap == id)
    });
    let mut pending = false;
    let mut most_tries = 0;
    for (id, tried) in open {
        let previous = counts
            .get(id)
            .and_then(|n| n.as_u64())
            .unwrap_or(if prior.is_none() { legacy } else { 0 });
        let attempts = previous
            .saturating_add(u64::from(*tried))
            .min(REPAIR_TRIES_MAX);
        counts.insert(id.clone(), attempts.into());
        if attempts < REPAIR_TRIES_MAX {
            pending = true;
            most_tries = most_tries.max(attempts);
        }
    }
    if !counts.is_empty() {
        meeting.extra.insert(GAP_TRIES_KEY.into(), counts.into());
    }
    if most_tries > 0 {
        meeting
            .extra
            .insert(REPAIR_TRIES_KEY.into(), most_tries.into());
    }
    if pending && let Some(super::engine::RepairWait::DailyLimit(until)) = wait {
        meeting.extra.insert(REPAIR_AFTER_KEY.into(), until.into());
    }
    if !pending && awaiting_scan {
        mark_finishing(meta);
        return (true, false);
    }
    set_flag(meta, FINISH_KEY, false);
    set_flag(meta, REPAIR_KEY, pending);
    (pending, !pending && !open.is_empty())
}

/// Whether a process with this pid runs; true when it can't tell.
#[cfg(unix)]
pub fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return true;
    };
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH))
}

/// Whether a process with this pid runs; true when it can't tell.
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    const STILL_ACTIVE: u32 = 259;
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return unsafe { GetLastError() } != ERROR_INVALID_PARAMETER;
    }
    let mut code = 0u32;
    let known = unsafe { GetExitCodeProcess(handle, &mut code) } != 0;
    unsafe { CloseHandle(handle) };
    !known || code == STILL_ACTIVE
}

/// Appends edits to a meeting no engine is writing. They go through the
/// documents writer, one thread, so they land in the order they were made.
pub fn append_edits(path: PathBuf, lines: Vec<LogLine>) {
    crate::meetings_ui::documents::queue_after_saves(move || {
        if let Err(error) = append_jsonl(&path, &lines) {
            tracing::warn!(%error, "could not edit the meeting transcript");
        }
    });
}

/// Meetings this run of the app opened for recording. They are live, not
/// left over from a crash, so startup recovery leaves them alone: it checks
/// and saves under the same lock that opening a meeting takes first.
#[derive(Clone, Default)]
pub struct OpenedHere(Arc<Mutex<std::collections::HashSet<String>>>);

impl OpenedHere {
    pub(super) fn lock(&self) -> MutexGuard<'_, std::collections::HashSet<String>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn mark(&self, doc_id: &str) {
        self.lock().insert(doc_id.to_string());
    }

    /// For cleanup: None when the note is busy, held back or opened in this
    /// run; else the lock, held through the note's delete and save so a
    /// resume can't start in between.
    fn claim(
        &self,
        meta: &DocMeta,
        busy: &[String],
        held: bool,
    ) -> Option<MutexGuard<'_, std::collections::HashSet<String>>> {
        let opened = self.lock();
        (!held && !busy.contains(&meta.id) && !opened.contains(&meta.id)).then_some(opened)
    }
}

pub fn recover_unfinished(library: &Library, opened: &OpenedHere) -> Vec<String> {
    recover_unfinished_in(library, opened, &scratch_root())
}

pub fn recover_unfinished_in(library: &Library, opened: &OpenedHere, root: &Path) -> Vec<String> {
    let Ok(listing) = library.list(&ListFilter {
        kind: Some(DocKind::Meeting),
        trash: TrashFilter::Include,
        folder_id: None,
    }) else {
        return Vec::new();
    };
    let mut recovered = Vec::new();
    for listed in listing.docs {
        let Some(meeting) = listed.meeting.as_ref() else {
            continue;
        };
        let Some(started_at) = meeting.started_at else {
            continue;
        };
        if meeting.ended_at.is_some() && !flag(&listed, FINISH_KEY) && !scan_pending(&listed) {
            continue;
        }
        let Ok(path) = library.transcript_path(&listed.id) else {
            continue;
        };
        let Ok((transcript, _)) = Transcript::load_jsonl(&path) else {
            continue;
        };
        let stats = transcript.stats();
        let tracks = audio_tracks(library, &listed.id);
        let audio_ms = tracks.iter().map(|t| t.duration_ms).max().unwrap_or(0);
        let duration_ms = meeting
            .duration_ms
            .max(stats.last_speech_end_ms.unwrap_or(0))
            .max(audio_ms);
        let mut parts = audio_parts_with(library, &listed, root);
        restrict_parts(&mut parts, meeting.extra.get(SCAN_PARTS_KEY));
        let (tail, unreadable, recorded_ms) = tail_gaps(&parts, &transcript);
        let duration_ms = duration_ms
            .max(recorded_ms)
            .max(ledger_end_ms(transcript.gaps()));
        let scan_only = !unreadable.is_empty()
            && tail.is_empty()
            && transcript.gaps().iter().all(|gap| exhausted(&listed, gap));
        let opened = opened.lock();
        let _meta = cap_meetings::library::lock_meta();
        if opened.contains(&listed.id) {
            continue;
        }
        let Ok(mut meta) = library.load(&listed.id) else {
            continue;
        };
        let finishing = flag(&meta, FINISH_KEY) || scan_pending(&meta);
        // If the final save fails, the next launch must still distinguish
        // earlier attempts from the gaps about to enter the ledger.
        if seed_repair_tries(&mut meta, transcript.gaps())
            && !tail.is_empty()
            && library.save(&meta).is_err()
        {
            continue;
        }
        let Some(meeting) = meta
            .meeting
            .as_mut()
            .filter(|m| m.ended_at.is_none() || finishing)
        else {
            continue;
        };
        meeting.duration_ms = meeting.duration_ms.max(duration_ms);
        let interrupted_capture = meeting.ended_at.is_none();
        if interrupted_capture {
            meeting.ended_at =
                Some(started_at + Duration::milliseconds(meeting.duration_ms as i64));
            meeting.stop_reason = Some(StopReason::Error);
        }
        meeting.transcript_chars = stats.total_chars as u64;
        meeting.set_speaker_count(transcript.speaker_count());
        if !tracks.is_empty() {
            meeting.audio = tracks;
        }
        if unreadable.is_empty() {
            meeting.extra.remove(SCAN_PARTS_KEY);
        } else {
            meeting
                .extra
                .insert(SCAN_PARTS_KEY.into(), serde_json::json!(unreadable));
        }
        // What was recorded but never transcribed goes in the ledger, so the
        // repair after launch finishes the meeting.
        // The repair after launch also writes the notes the meeting missed.
        if !tail.is_empty() {
            let lines: Vec<LogLine> = tail.into_iter().map(|gap| LogLine::Gap { gap }).collect();
            if let Err(error) = append_jsonl(&path, &lines) {
                tracing::warn!(%error, "could not note the untranscribed end of a recovered meeting");
                continue;
            }
        }
        set_flag(&mut meta, FINISH_KEY, scan_only);
        set_flag(&mut meta, REPAIR_KEY, true);
        if interrupted_capture {
            set_flag(&mut meta, RECOVERED_KEY, true);
        }
        meta.updated_at = Utc::now();
        if library.save(&meta).is_ok() {
            recovered.push(meta.id.clone());
        }
    }
    recovered
}
