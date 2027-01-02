//! Caption transcription -- the gpui port of the Tauri binary's `captions.rs`
//! model management and transcription pipeline, driving
//! the editor's Captions tab.
//!
//! Three pieces, all mirrored from the shipping app so the two binaries share
//! one model library on disk:
//!
//! * **models** -- the catalogue lives in `editor_tabs.rs` (`CAPTION_MODELS`);
//!   the files live in `{appLocalDataDir}/transcription_models/`, the exact
//!   directory the Tauri app resolves (`captions.ts:25,529-535`), so a model
//!   either app downloads is downloaded for both.
//! * **downloads** -- `download_whisper_model` / `download_parakeet_model`
//!   from `captions.rs:2062-2573`, streamed through reqwest with the same URL
//!   tables, part sizes and staging-directory finalisation. Status lives in a
//!   process-global [`Hub`], the stand-in for Tauri's `MODEL_DOWNLOADS` map +
//!   `DownloadProgress` events: the tab polls it instead of listening.
//! * **transcribe** -- `transcribe_audio` (`captions.rs:1315-1439`): mix the
//!   bundle's per-segment mic/system audio to 16kHz mono WAV via ffmpeg, then
//!   transcribe with word timestamps and chunk the words
//!   into caption segments. `apply_caption_result` is
//!   `applyCaptionResultToProject` (`captions.ts:469-527`) plus the
//!   `deriveCaptionTrackSegments` projection (`captions.ts:323-366`) that the
//!   Tauri app runs in TypeScript.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, PoisonError, TryLockError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

use cap_editor::{TranscriptionAudioSource, TranscriptionAudioTake, append_transcription_audio};
use cap_project::{
    CaptionSegment, CaptionSettings, CaptionTrackSegment, CaptionWord, CaptionsData,
    ProjectConfiguration, RecordingMeta, StudioRecordingMeta, TimelineConfiguration,
    TimelineSegment,
};
use ffmpeg::{
    ChannelLayout,
    format::{self as avformat},
    software::resampling,
};
use futures_util::StreamExt;
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
use parakeet_rs::{ParakeetTDT, TimestampMode, Transcriber};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::i18n::tr;
use crate::{editor_timeline::clip_timeline_offsets, store};

mod align;
pub(crate) mod fetch;
mod nano;
mod refine;
mod verbatim;

pub use refine::{
    RefinedCaptions, RefinementRequest, apply_refined_captions, clear_refinement_request,
    lower_thread_priority, refine_blocking, refinement_request, save_refinement_request,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VerbatimOptions {
    pub parakeet_subword_words: bool,
    pub whisper_filler_prompt: bool,
    pub recover_speech: bool,
    pub split_stutters: bool,
    pub align_words: bool,
    pub snap_to_pauses: bool,
}

impl VerbatimOptions {
    /// The steps that run before the transcript is shown. They cost nothing
    /// over plain recognition; the rest wait for [`refine_blocking`].
    pub fn first_pass(self) -> Self {
        Self {
            recover_speech: false,
            align_words: false,
            snap_to_pauses: false,
            ..self
        }
    }

    #[cfg(test)]
    pub const BASELINE: Self = Self {
        parakeet_subword_words: false,
        whisper_filler_prompt: false,
        recover_speech: false,
        split_stutters: false,
        align_words: false,
        snap_to_pauses: false,
    };
}

impl Default for VerbatimOptions {
    fn default() -> Self {
        Self {
            parakeet_subword_words: true,
            whisper_filler_prompt: true,
            recover_speech: true,
            split_stutters: true,
            align_words: true,
            snap_to_pauses: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Model catalogue & shared paths
// ---------------------------------------------------------------------------

/// `CAPTION_MODEL_FOLDER` (`captions.ts:25`).
pub const CAPTION_MODEL_FOLDER: &str = "transcription_models";

pub const NANO_MODEL: &str = "cohere-nano";
pub(crate) const UNCLEAR_SPEECH: &str = "[unclear]";
const MODEL_NAMES: [&str; 5] = [NANO_MODEL, "best", "best-max", "small", "medium"];

/// The models on disk worth knowing about here: the catalogue's, and on a
/// computer too slow for those, Cap Notes' Whisper base too.
fn scanned_models() -> impl Iterator<Item = &'static str> {
    let slow = crate::meetings::device::slow().then_some(crate::meetings::SLOW_NOTES_MODEL);
    MODEL_NAMES.into_iter().chain(slow)
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
const PARAKEET_UNSUPPORTED_MESSAGE: &str = "Parakeet transcription is not available on Intel macOS";

/// The section of the shared tauri-plugin-store file this app parks its own
/// keys in; the Tauri app ignores sections it does not know. The two key names
/// mirror the `localStorage` keys `CaptionsTab.tsx` persists under.
pub const GPUI_STORE_SECTION: &str = "gpui";
pub const SELECTED_MODEL_KEY: &str = "selectedTranscriptionModel";
pub const SELECTED_LANGUAGE_KEY: &str = "selectedTranscriptionLanguage";

/// `supportsParakeetTranscription` (`captions.ts:54-56`), on this computer:
/// Parakeet, the speaker models and the word aligner run on ONNX Runtime, so
/// they need its library to load here.
pub fn supports_parakeet() -> bool {
    parakeet_built() && onnx_runtime_loads()
}

/// Whether this build carries Parakeet at all (every build but Intel macOS).
pub fn parakeet_built() -> bool {
    cfg!(not(all(target_os = "macos", target_arch = "x86_64")))
}

/// The ONNX Runtime dylib names the oldest macOS it runs on, and below that
/// it does not load (1.30.0's arm64 build says 14.0 and binds libc++ symbols
/// older macOS lacks, under Cap's own 12.3 minimum): there Cap uses Whisper,
/// as on an Intel Mac. Read from the file's load commands, once, so nothing
/// is loaded to find out. Elsewhere, and in tests, it loads.
fn onnx_runtime_loads() -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use std::io::Read as _;
        static LOADS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *LOADS.get_or_init(|| {
            let path = cap_camera_effects::onnx_runtime_library_path();
            let needs = path.as_deref().map(|path| {
                let mut head = Vec::new();
                File::open(path)
                    .and_then(|file| file.take(64 * 1024).read_to_end(&mut head))
                    .map_err(|_| ())
                    .and_then(|_| macos_needed_by_dylib(&head))
            });
            let running = crate::permissions::macos::product_version()
                .as_deref()
                .and_then(parse_macos_version);
            // Only a library that names a newer macOS than this one is left
            // out: one Cap cannot find or read is tried as before.
            let loads = match needs {
                Some(Ok(Some(needs))) => running.is_none_or(|running| running >= needs),
                Some(Ok(None) | Err(())) | None => true,
            };
            if loads {
                tracing::info!(?needs, ?running, "ONNX Runtime runs on this macOS");
            } else {
                tracing::warn!(
                    ?path,
                    ?needs,
                    ?running,
                    "ONNX Runtime cannot load on this macOS: Whisper transcribes, without Parakeet or speaker labels"
                );
            }
            loads
        })
    }
    #[cfg(not(all(target_os = "macos", not(test))))]
    {
        true
    }
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_version(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version
        .trim()
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    let major = parts.next()??;
    let minor = parts.next().unwrap_or(Some(0))?;
    let patch = parts.next().unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

/// The minimum macOS a thin 64-bit Mach-O names (`LC_BUILD_VERSION`, or the
/// older `LC_VERSION_MIN_MACOSX`). `Ok(None)`: a universal file or one that
/// names none, taken as loadable. `Err`: not a Mach-O at all.
#[cfg(any(target_os = "macos", test))]
fn macos_needed_by_dylib(bytes: &[u8]) -> Result<Option<(u32, u32, u32)>, ()> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const FAT_MAGIC: u32 = 0xcafe_babe;
    const LC_VERSION_MIN_MACOSX: u32 = 0x24;
    const LC_BUILD_VERSION: u32 = 0x32;
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    match word(0) {
        Some(MH_MAGIC_64) => {}
        Some(magic) if magic.swap_bytes() == FAT_MAGIC => return Ok(None),
        _ => return Err(()),
    }
    let commands = word(16).ok_or(())?;
    let unpack = |v: u32| (v >> 16, (v >> 8) & 0xff, v & 0xff);
    let mut at = 32;
    for _ in 0..commands {
        let (Some(cmd), Some(size)) = (word(at), word(at + 4)) else {
            break;
        };
        match cmd {
            LC_BUILD_VERSION => return Ok(word(at + 12).map(unpack)),
            LC_VERSION_MIN_MACOSX => return Ok(word(at + 8).map(unpack)),
            _ => {}
        }
        if size < 8 {
            break;
        }
        at += size as usize;
    }
    Ok(None)
}

/// `PARAKEET_DIR_MODELS` (`captions.ts:26`).
pub fn is_parakeet_model(model: &str) -> bool {
    matches!(model, "best" | "best-max")
}

/// The 25 languages parakeet-tdt-0.6b-v3 transcribes. It takes no language
/// hint and its vocabulary has no other scripts, so any other language comes
/// out as phonetic Latin text.
const PARAKEET_LANGUAGES: [&str; 25] = [
    "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt", "lv", "mt",
    "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk",
];

const PARAKEET_UNSUPPORTED_LANGUAGE: &str = "Parakeet cannot transcribe language";

/// Whether parakeet-tdt-0.6b-v3 writes `language` (a code, or "auto").
pub fn parakeet_writes(language: &str) -> bool {
    language == "auto" || PARAKEET_LANGUAGES.contains(&language)
}

pub fn supports_nano() -> bool {
    cap_nano_metal::is_supported()
}

pub fn nano_writes(language: &str) -> bool {
    cap_nano_metal::supports_language(language)
}

pub fn nano_recommended(language: &str) -> bool {
    supports_nano() && nano_writes(language)
}

pub fn model_supports_language(model: &str, language: &str) -> bool {
    match model {
        NANO_MODEL => nano_recommended(language),
        "best" | "best-max" => supports_parakeet() && parakeet_writes(language),
        "small" | "medium" | "base" => true,
        _ => false,
    }
}

const NANO_UNSUPPORTED_LANGUAGE: &str = "Cohere Nano cannot transcribe language";

fn nano_fallback(
    language: &str,
    parakeet: bool,
    downloaded: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    ["best", "best-max", "medium", "small"]
        .into_iter()
        .find(|m| {
            (!is_parakeet_model(m) || (parakeet && parakeet_writes(language))) && downloaded(m)
        })
}

fn transcription_model<'a>(
    model: &'a str,
    language: &str,
    downloaded: impl Fn(&str) -> bool,
) -> Result<&'a str, String> {
    if model == NANO_MODEL {
        if nano_recommended(language) && downloaded(model) {
            return Ok(model);
        }
        return nano_fallback(language, supports_parakeet(), downloaded).ok_or_else(|| {
            if nano_writes(language) {
                "Model file not found for Cohere Nano".to_string()
            } else {
                format!("{NANO_UNSUPPORTED_LANGUAGE} {language}")
            }
        });
    }
    if !is_parakeet_model(model) || parakeet_writes(language) {
        return Ok(model);
    }
    ["medium", "small"]
        .into_iter()
        .find(|whisper| downloaded(whisper))
        .ok_or_else(|| format!("{PARAKEET_UNSUPPORTED_LANGUAGE} {language}"))
}

/// Tauri's `appLocalDataDir()` for the `so.cap.desktop` identifier: on macOS
/// `~/Library/Application Support`, on Windows `%LOCALAPPDATA%` (deliberately
/// *not* the roaming dir [`store::app_data_dir`] uses), on Linux
/// `$XDG_DATA_HOME`/`~/.local/share`.
fn app_local_data_dir() -> PathBuf {
    if let Some(dir) = store::app_data_override() {
        return dir;
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("so.cap.desktop")
}

pub fn models_dir() -> PathBuf {
    app_local_data_dir().join(CAPTION_MODEL_FOLDER)
}

pub fn model_path(model: &str) -> PathBuf {
    if model == NANO_MODEL {
        models_dir().join("cohere-nano-metal-v1")
    } else if is_parakeet_model(model) {
        models_dir().join(format!("parakeet-{model}"))
    } else {
        models_dir().join(format!("{model}.bin"))
    }
}

/// `check_model_exists` / `check_parakeet_model_exists`
/// (`captions.rs:2223-2226,2579-2597`).
fn model_files_present(model: &str) -> bool {
    let path = model_path(model);
    match model {
        NANO_MODEL => supports_nano() && nano::installed(&path),
        "best" | "best-max" => supports_parakeet() && parakeet_model_installed(&path),
        "small" | "medium" | "base" => path.is_file(),
        _ => false,
    }
}

pub(crate) fn model_available(model: &str) -> bool {
    if !model_files_present(model) {
        return false;
    }
    let state = hub();
    !(state.downloading(model) || (model == NANO_MODEL && state.nano_load_failed))
        && state.deleting.as_deref() != Some(model)
}

/// Every file the directory's download writes is there. A `parakeet-best`
/// directory holding only the older encoder, whose dynamically quantized
/// activations lose short clips, is not an installed model.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn parakeet_model_installed(dir: &Path) -> bool {
    parakeet_model_files_for_dir(dir)
        .iter()
        .all(|(filename, _)| dir.join(filename).is_file())
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn parakeet_model_installed(_dir: &Path) -> bool {
    false
}

/// A download from before the Recommended model's encoder changed: the old
/// int8 encoder is there and the current files are not. Only these installs
/// are asked to download again.
fn parakeet_model_outdated(dir: &Path) -> bool {
    dir.join("encoder-model.int8.onnx").is_file() && !parakeet_model_installed(dir)
}

// ---------------------------------------------------------------------------
// Shared UI state -- the stand-in for Tauri's MODEL_DOWNLOADS + events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Downloading,
    Completed,
    Failed,
}

#[derive(Debug, Clone)]
pub struct ModelDownload {
    pub model: String,
    pub state: DownloadState,
    pub progress: f64,
    pub message: String,
}

#[derive(Default)]
struct Hub {
    /// One download at a time -- the tab disables its button while one runs,
    /// so Tauri's per-path map collapses to a single slot here.
    download: Option<ModelDownload>,
    /// `None` until the first disk scan.
    downloaded: Option<HashSet<String>>,
    nano_load_failed: bool,
    /// The disk holds the Recommended model from before its encoder changed.
    recommended_outdated: bool,
    deleting: Option<String>,
    generating: HashSet<PathBuf>,
    generation_errors: HashMap<PathBuf, String>,
    /// Projects whose last transcription worked but heard no words.
    no_speech: HashSet<PathBuf>,
    /// Word-timing refinements running, with the flag that stops each.
    refining: HashMap<PathBuf, Arc<AtomicBool>>,
}

impl Hub {
    fn downloading(&self, model: &str) -> bool {
        self.download.as_ref().is_some_and(|download| {
            download.model == model && download.state == DownloadState::Downloading
        })
    }

    fn work_in_flight(&self) -> bool {
        self.download
            .as_ref()
            .is_some_and(|download| download.state == DownloadState::Downloading)
            || !self.generating.is_empty()
            || self.deleting.is_some()
    }
}

static HUB: LazyLock<Mutex<Hub>> = LazyLock::new(|| Mutex::new(Hub::default()));

fn hub() -> std::sync::MutexGuard<'static, Hub> {
    HUB.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Everything `render_captions_tab` reads, snapshotted under one lock.
pub struct CaptionsUiSnapshot {
    pub download: Option<ModelDownload>,
    pub downloaded: HashSet<String>,
    /// [`parakeet_model_outdated`] for the Recommended model.
    pub recommended_outdated: bool,
    pub deleting: Option<String>,
    pub generating: bool,
    pub generation_error: Option<String>,
    pub no_speech: bool,
    pub refining: bool,
}

pub fn ui_snapshot(project_path: &Path) -> CaptionsUiSnapshot {
    let hub = hub();
    CaptionsUiSnapshot {
        download: hub.download.clone(),
        downloaded: hub.downloaded.clone().unwrap_or_default(),
        recommended_outdated: hub.recommended_outdated,
        deleting: hub.deleting.clone(),
        generating: hub.generating.contains(project_path),
        generation_error: hub.generation_errors.get(project_path).cloned(),
        no_speech: hub.no_speech.contains(project_path),
        refining: hub.refining.contains_key(project_path),
    }
}

pub fn download_active() -> bool {
    hub()
        .download
        .as_ref()
        .is_some_and(|download| download.state == DownloadState::Downloading)
}

pub fn work_in_flight() -> bool {
    hub().work_in_flight()
}

/// Rescan the catalogue against the disk -- `refreshDownloadedModels`
/// (`CaptionsTab.tsx:481-492`), minus the async round-trips.
pub fn refresh_downloaded_models() {
    let mut downloaded: HashSet<String> = scanned_models()
        .filter(|model| model_files_present(model))
        .map(str::to_string)
        .collect();
    let recommended_outdated = supports_parakeet() && parakeet_model_outdated(&model_path("best"));
    let mut hub = hub();
    if hub.nano_load_failed {
        downloaded.remove(NANO_MODEL);
    }
    hub.downloaded = Some(downloaded);
    hub.recommended_outdated = recommended_outdated;
}

pub fn begin_download(model: &str) -> bool {
    let mut hub = hub();
    if hub.deleting.as_deref() == Some(model) {
        return false;
    }
    if hub
        .download
        .as_ref()
        .is_some_and(|download| download.state == DownloadState::Downloading)
    {
        return false;
    }
    hub.download = Some(ModelDownload {
        model: model.to_string(),
        state: DownloadState::Downloading,
        progress: 0.0,
        message: tr::transcription::download::preparing().to_string(),
    });
    true
}

fn set_download_progress(model: &str, progress: f64, message: String) {
    let mut hub = hub();
    if let Some(download) = hub.download.as_mut()
        && download.model == model
        && download.state == DownloadState::Downloading
    {
        download.progress = progress.clamp(0.0, 100.0);
        download.message = message;
    }
}

/// The whole download, run on the tokio runtime; final status lands in the
/// hub the way Tauri's spawned task lands it in `MODEL_DOWNLOADS`
/// (`captions.rs:2079-2100`).
pub async fn run_model_download(model: String) {
    let result = if model == NANO_MODEL {
        nano::download().await
    } else if is_parakeet_model(&model) {
        download_parakeet_model(&model).await
    } else {
        download_whisper_model(&model).await
    };

    let status = match &result {
        Ok(()) => ModelDownload {
            model: model.clone(),
            state: DownloadState::Completed,
            progress: 100.0,
            message: tr::transcription::download::complete().to_string(),
        },
        Err(error) => {
            tracing::error!(model, "caption model download failed: {error}");
            ModelDownload {
                model: model.clone(),
                state: DownloadState::Failed,
                progress: 0.0,
                message: tr::transcription::download::failed(error),
            }
        }
    };
    hub().download = Some(status);
    refresh_downloaded_models();
}

pub fn begin_delete(model: &str) -> bool {
    let mut hub = hub();
    if hub.deleting.is_some() || hub.downloading(model) {
        return false;
    }
    hub.deleting = Some(model.to_string());
    true
}

/// `delete_whisper_model` / `delete_parakeet_model`
/// (`captions.rs:2231-2245,2613-2628`), run on a background thread.
pub fn run_model_delete(model: &str) {
    if let Err(error) = delete_model_files(model) {
        tracing::warn!(model, "failed to delete caption model: {error}");
    }
    remove_word_aligner_if_unused();
    {
        let mut hub = hub();
        if hub.deleting.as_deref() == Some(model) {
            hub.deleting = None;
        }
        // A finished download record for this model no longer matches disk.
        if hub
            .download
            .as_ref()
            .is_some_and(|d| d.model == model && d.state != DownloadState::Downloading)
        {
            hub.download = None;
        }
    }
    refresh_downloaded_models();
}

fn delete_model_files(model: &str) -> Result<(), String> {
    let path = model_path(model);
    if !path.exists() {
        return Err(format!("Model file not found: {}", path.display()));
    }
    if model == NANO_MODEL {
        let _guard = lock_transcription_worker_slot();
        nano::release();
        nano::clear_verified_cache();
        std::fs::remove_dir_all(&path).map_err(|e| format!("Failed to delete Cohere Nano: {e}"))?;
        hub().nano_load_failed = false;
        Ok(())
    } else if is_parakeet_model(model) {
        invalidate_parakeet_cache_for_dir(&path);
        std::fs::remove_dir_all(&path).map_err(|e| format!("Failed to delete model directory: {e}"))
    } else {
        std::fs::remove_file(&path).map_err(|e| format!("Failed to delete model file: {e}"))?;
        invalidate_whisper_cache_for_path(&path);
        Ok(())
    }
}

pub fn begin_generation(project_path: &Path) -> bool {
    let mut hub = hub();
    if hub.generating.contains(project_path) {
        return false;
    }
    if let Some(stop) = hub.refining.remove(project_path) {
        stop.store(true, Ordering::Relaxed);
    }
    hub.generation_errors.remove(project_path);
    hub.no_speech.remove(project_path);
    hub.generating.insert(project_path.to_path_buf());
    drop(hub);
    clear_recent_transcription_audio_for(project_path);
    true
}

pub fn finish_generation(project_path: &Path, error: Option<String>) {
    let mut hub = hub();
    hub.generating.remove(project_path);
    hub.no_speech.remove(project_path);
    match error {
        Some(message) => {
            hub.generation_errors
                .insert(project_path.to_path_buf(), message);
        }
        None => {
            hub.generation_errors.remove(project_path);
        }
    }
}

/// A transcription that worked but heard no words: an empty state, not an
/// error.
pub fn finish_generation_without_speech(project_path: &Path) {
    let mut hub = hub();
    hub.generating.remove(project_path);
    hub.generation_errors.remove(project_path);
    hub.no_speech.insert(project_path.to_path_buf());
}

/// Claims the project's one refinement slot; `None` while one already runs.
pub fn begin_refinement(project_path: &Path) -> Option<Arc<AtomicBool>> {
    let mut hub = hub();
    if hub.refining.contains_key(project_path) || hub.generating.contains(project_path) {
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    hub.refining
        .insert(project_path.to_path_buf(), Arc::clone(&stop));
    Some(stop)
}

pub fn finish_refinement(project_path: &Path, stop: &Arc<AtomicBool>) {
    let mut hub = hub();
    if hub
        .refining
        .get(project_path)
        .is_some_and(|current| Arc::ptr_eq(current, stop))
    {
        hub.refining.remove(project_path);
    }
}

/// Stops a running refinement, for a closed editor or a deleted project. The
/// request stays on disk, so it resumes when the project opens again.
pub fn cancel_refinement(project_path: &Path) {
    if let Some(stop) = hub().refining.remove(project_path) {
        stop.store(true, Ordering::Relaxed);
    }
    clear_recent_transcription_audio_for(project_path);
}

/// Threads each refinement model gets: fewer than recognition's four, so the
/// editor stays smooth while it runs.
const REFINEMENT_THREADS: usize = 2;

// ---------------------------------------------------------------------------
// Downloads
// ---------------------------------------------------------------------------

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);

/// `download_whisper_model_to_path` (`captions.rs:2105-2196`), restricted to
/// the two Whisper entries the catalogue offers, and Cap Notes' Whisper base
/// for a computer too slow for them.
async fn download_whisper_model(model: &str) -> Result<(), String> {
    let model_parts: &[&str] = match model {
        "base" => &[
            "https://github.com/CapSoftware/transcription-models/releases/download/whisper-v1/ggml-base.bin",
        ],
        "small" => &[
            "https://github.com/CapSoftware/transcription-models/releases/download/whisper-v1/ggml-small.bin",
        ],
        "medium" => &[
            "https://github.com/CapSoftware/transcription-models/releases/download/whisper-v1/ggml-medium.bin.part0",
            "https://github.com/CapSoftware/transcription-models/releases/download/whisper-v1/ggml-medium.bin.part1",
        ],
        _ => return Err(format!("Unknown Whisper model: {model}")),
    };

    let path = model_path(model);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create parent directories: {e}"))?;
    }

    let total_size = total_content_length(model_parts).await;
    let have = whisper_resumable_bytes(&path, model_parts.len(), total_size);
    if let Some(dir) = path.parent()
        && let Some(missing) = fetch::missing_space(dir, total_size.saturating_sub(have))
    {
        return Err(tr::transcription::download::no_space(fetch::size_label(
            missing,
        )));
    }

    let result = write_whisper_parts(model, model_parts, &path, total_size).await;
    if result.is_err() && model_parts.len() > 1 {
        // An interrupted process can leave this file behind without making
        // an incomplete download look installed on the next disk scan. A
        // one-part model keeps it, and the next try resumes it.
        let _ = std::fs::remove_file(staging_path(&path));
    }
    result
}

/// What an earlier try of a one-part model left to resume: its staging file,
/// unless it is longer than the model.
fn whisper_resumable_bytes(path: &Path, parts: usize, total_size: u64) -> u64 {
    let len = std::fs::metadata(staging_path(path)).map_or(0, |m| m.len());
    match (parts, total_size) {
        (1, 0) => len,
        (1, total) if len <= total => len,
        _ => 0,
    }
}

async fn write_whisper_parts(
    model: &str,
    model_parts: &[&str],
    path: &Path,
    total_size: u64,
) -> Result<(), String> {
    let staging = staging_path(path);
    let have = whisper_resumable_bytes(path, model_parts.len(), total_size);
    let (mut file, on_disk) =
        fetch::reopen(&staging).map_err(|e| format!("Failed to create file: {e}"))?;
    if on_disk != have {
        fetch::restart(&mut file).map_err(|e| format!("Failed to create file: {e}"))?;
    }

    let mut downloaded: u64 = have;
    let part_count = model_parts.len() as f64;

    for (idx, url) in model_parts.iter().enumerate() {
        let mut downloaded_part: u64 = 0;
        let part_size = if model_parts.len() == 1 {
            total_size
        } else {
            0
        };
        let from = if idx == 0 { have } else { 0 };
        let base = downloaded.saturating_sub(from);
        let mut on_progress = |event: fetch::Progress<'_>| {
            match event {
                fetch::Progress::Bytes(chunk) => {
                    downloaded = downloaded.saturating_add(chunk.len() as u64);
                    downloaded_part = downloaded_part.saturating_add(chunk.len() as u64);
                }
                fetch::Progress::Rewound(bytes) => {
                    downloaded = downloaded.saturating_sub(bytes);
                    downloaded_part = downloaded_part.saturating_sub(bytes);
                }
            }
            let progress = if total_size > 0 {
                (downloaded as f64 / total_size as f64) * 100.0
            } else if part_size > 0 {
                ((idx as f64 + downloaded_part as f64 / part_size as f64) / part_count) * 100.0
            } else {
                (idx as f64 / part_count) * 100.0
            };
            set_download_progress(
                model,
                progress,
                tr::transcription::download::progress(format!("{progress:.0}")),
            );
        };
        fetch::part(
            url,
            &mut file,
            base,
            from,
            fetch::Patience::default(),
            &mut on_progress,
        )
        .await
        .map_err(|e| format!("Failed to download model: {e}"))?;
    }

    file.flush()
        .map_err(|e| format!("Failed to flush file: {e}"))?;
    drop(file);
    if total_size > 0 && std::fs::metadata(&staging).map_or(0, |m| m.len()) != total_size {
        let _ = std::fs::remove_file(&staging);
        return Err("Downloaded model file did not match the expected size".to_string());
    }
    std::fs::rename(&staging, path).map_err(|e| format!("Failed to install model: {e}"))
}

/// Downloads land here and are renamed into place once complete, so a
/// half-written file never sits at the path that marks a model installed.
fn staging_path(path: &Path) -> PathBuf {
    path.with_extension("bin.downloading")
}

/// `total_content_length` (`captions.rs:2198-2218`).
async fn total_content_length(urls: &[&str]) -> u64 {
    let mut total: u64 = 0;
    for url in urls {
        let Ok(resp) = HTTP
            .head(*url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
        else {
            return 0;
        };
        if !resp.status().is_success() {
            return 0;
        }
        match resp.content_length() {
            Some(size) => total = total.saturating_add(size),
            None => return 0,
        }
    }
    total
}

/// The Recommended model. Its encoder keeps 8-bit block-wise weights
/// (`MatMulNBits`) with float activations: the v1 `encoder-model.int8.onnx`
/// also quantized every activation tensor to 8 bits with one dynamic scale,
/// which moved its output far from the full model's and made it hear nothing
/// on some short clips. It is named `encoder-model.onnx` because Parakeet
/// loads that name first.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_TDT_INT8_MODEL_FILES: &[(&str, &[&str])] = &[
    (
        "encoder-model.onnx",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v2/encoder-model.q8.onnx",
        ],
    ),
    (
        "decoder_joint-model.int8.onnx",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/decoder_joint-model.int8.onnx",
        ],
    ),
    (
        "vocab.txt",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/vocab.txt",
        ],
    ),
];

/// `PARAKEET_TDT_FULL_MODEL_FILES` (`captions.rs:2270-2296`).
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_TDT_FULL_MODEL_FILES: &[(&str, &[&str])] = &[
    (
        "encoder-model.onnx",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/encoder-model.onnx",
        ],
    ),
    (
        "encoder-model.onnx.data",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/encoder-model.onnx.data.part0",
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/encoder-model.onnx.data.part1",
        ],
    ),
    (
        "decoder_joint-model.onnx",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/decoder_joint-model.onnx",
        ],
    ),
    (
        "vocab.txt",
        &[
            "https://github.com/CapSoftware/transcription-models/releases/download/parakeet-tdt-v1/vocab.txt",
        ],
    ),
];

/// `PARAKEET_MODEL_CLEANUP_FILES` (`captions.rs:2298-2306`).
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_MODEL_CLEANUP_FILES: &[&str] = &[
    "encoder-model.onnx",
    "encoder-model.onnx.data",
    "decoder_joint-model.onnx",
    "encoder-model.int8.onnx",
    "decoder_joint-model.int8.onnx",
    "nemo128.onnx",
    "vocab.txt",
];

/// `PARAKEET_KNOWN_PART_SIZES` (`captions.rs:2308-2316`).
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_KNOWN_PART_SIZES: &[(&str, u64)] = &[
    ("encoder-model.q8.onnx", 895_802_223),
    ("decoder_joint-model.int8.onnx", 18_202_004),
    ("encoder-model.onnx", 41_770_866),
    ("encoder-model.onnx.data.part0", 1_300_000_000),
    ("encoder-model.onnx.data.part1", 1_135_420_160),
    ("decoder_joint-model.onnx", 72_520_893),
    ("vocab.txt", 93_939),
];

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn parakeet_known_part_size(url: &str) -> Option<u64> {
    PARAKEET_KNOWN_PART_SIZES
        .iter()
        .find_map(|(name, size)| url.ends_with(name).then_some(*size))
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn parakeet_model_files_for_dir(
    output_dir: &Path,
) -> &'static [(&'static str, &'static [&'static str])] {
    match output_dir.file_name().and_then(|name| name.to_str()) {
        Some("parakeet-best-max") => PARAKEET_TDT_FULL_MODEL_FILES,
        _ => PARAKEET_TDT_INT8_MODEL_FILES,
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn parakeet_staging_dir(validated_dir: &Path) -> PathBuf {
    validated_dir.with_file_name(format!(
        "{}.downloading",
        validated_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("model")
    ))
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
async fn parakeet_model_file_sizes(
    model_files: &'static [(&'static str, &'static [&'static str])],
) -> Result<Vec<(&'static str, u64)>, String> {
    let mut sizes = Vec::with_capacity(model_files.len());
    for (filename, urls) in model_files {
        let mut file_size = 0_u64;
        for url in *urls {
            let resp = HTTP
                .head(*url)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| format!("Failed to get size for {filename}: {e}"))?;

            if !resp.status().is_success() {
                return Err(format!(
                    "Failed to get size for {filename}: HTTP {}",
                    resp.status()
                ));
            }

            let part_size = resp
                .content_length()
                .filter(|size| *size > 0)
                .or_else(|| parakeet_known_part_size(url))
                .unwrap_or(0);
            file_size = file_size.saturating_add(part_size);
        }
        sizes.push((*filename, file_size));
    }
    Ok(sizes)
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn parakeet_model_files_match(dir: &Path, expected_files: &[(&str, u64)]) -> bool {
    expected_files.iter().all(|(filename, expected_size)| {
        let Ok(metadata) = std::fs::metadata(dir.join(filename)) else {
            return false;
        };
        metadata.is_file() && (*expected_size == 0 || metadata.len() == *expected_size)
    })
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn finalize_parakeet_model_download(
    validated_dir: &Path,
    staging_dir: &Path,
    model_files: &'static [(&'static str, &'static [&'static str])],
) -> Result<(), String> {
    std::fs::create_dir_all(validated_dir)
        .map_err(|e| format!("Failed to create model directory: {e}"))?;

    for filename in PARAKEET_MODEL_CLEANUP_FILES {
        let file_path = validated_dir.join(filename);
        if file_path.exists() {
            let _ = std::fs::remove_file(&file_path);
        }
    }

    for (filename, _) in model_files {
        let src = staging_dir.join(filename);
        let dst = validated_dir.join(filename);
        std::fs::rename(&src, &dst)
            .map_err(|e| format!("Failed to move {filename} to final location: {e}"))?;
    }

    let _ = std::fs::remove_dir_all(staging_dir);
    Ok(())
}

/// What an interrupted try left in the staging folder that the next one can
/// keep, per model file: a file no longer than expected (a longer one, or
/// one of several parts with unknown sizes, starts again).
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn resumable_parakeet_bytes(
    staging_dir: &Path,
    model_files: &[(&str, &[&str])],
    expected_file_sizes: &[(&str, u64)],
) -> Vec<u64> {
    model_files
        .iter()
        .zip(expected_file_sizes)
        .map(|((filename, urls), (_, expected))| {
            let len = std::fs::metadata(staging_dir.join(filename)).map_or(0, |m| m.len());
            let sizes_known =
                urls.len() == 1 || urls.iter().all(|u| parakeet_known_part_size(u).is_some());
            match *expected {
                0 if sizes_known => len,
                0 => 0,
                expected if len <= expected && sizes_known => len,
                _ => 0,
            }
        })
        .collect()
}

/// `download_parakeet_model_to_dir` (`captions.rs:2455-2565`): staged into a
/// sibling `.downloading` directory, size-verified, then renamed into place.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
async fn download_parakeet_model(model: &str) -> Result<(), String> {
    let validated_dir = model_path(model);
    std::fs::create_dir_all(&validated_dir)
        .map_err(|e| format!("Failed to create model directory: {e}"))?;

    let model_files = parakeet_model_files_for_dir(&validated_dir);
    let expected_file_sizes = parakeet_model_file_sizes(model_files).await?;

    let staging_dir = parakeet_staging_dir(&validated_dir);
    if parakeet_model_files_match(&staging_dir, &expected_file_sizes) {
        tracing::info!("Finalizing previously completed Parakeet model download");
        finalize_parakeet_model_download(&validated_dir, &staging_dir, model_files)?;
        invalidate_parakeet_cache_for_dir(&validated_dir);
        split_after_download(validated_dir);
        return Ok(());
    }

    std::fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Failed to create staging directory: {e}"))?;

    let total_size = expected_file_sizes
        .iter()
        .fold(0_u64, |acc, (_, size)| acc.saturating_add(*size));
    // What an earlier, interrupted try already wrote is kept and resumed.
    let resumable = resumable_parakeet_bytes(&staging_dir, model_files, &expected_file_sizes);
    if let Some(missing) = fetch::missing_space(
        &staging_dir,
        total_size.saturating_sub(resumable.iter().sum()),
    ) {
        return Err(tr::transcription::download::no_space(fetch::size_label(
            missing,
        )));
    }

    let mut downloaded_total: u64 = resumable.iter().sum();

    let download_result: Result<(), String> = async {
        for (idx, (filename, urls)) in model_files.iter().enumerate() {
            let file_path = staging_dir.join(filename);
            let expected = expected_file_sizes[idx].1;
            if expected > 0 && resumable[idx] == expected {
                continue;
            }
            let (mut file, written) = fetch::reopen(&file_path)
                .map_err(|e| format!("Failed to create {filename}: {e}"))?;
            if written != resumable[idx] {
                fetch::restart(&mut file)
                    .map_err(|e| format!("Failed to create {filename}: {e}"))?;
            }
            let mut base = 0_u64;
            for url in *urls {
                let part_size = parakeet_known_part_size(url);
                // Only the part the earlier try stopped in resumes; parts it
                // finished are skipped, by their known sizes.
                let on_disk = resumable[idx].saturating_sub(base);
                if part_size.is_some_and(|size| on_disk >= size) {
                    base += part_size.unwrap_or(0);
                    continue;
                }
                tracing::info!(have = on_disk, "Downloading {filename} part from {url}");
                let mut on_progress = |event: fetch::Progress<'_>| {
                    match event {
                        fetch::Progress::Bytes(chunk) => {
                            downloaded_total = downloaded_total.saturating_add(chunk.len() as u64);
                        }
                        fetch::Progress::Rewound(bytes) => {
                            downloaded_total = downloaded_total.saturating_sub(bytes);
                        }
                    }
                    let progress = if total_size > 0 {
                        (downloaded_total as f64 / total_size as f64) * 100.0
                    } else {
                        ((idx as f64 + 0.5) / model_files.len() as f64) * 100.0
                    };
                    set_download_progress(
                        model,
                        progress,
                        tr::transcription::download::file_progress(
                            filename,
                            format!("{progress:.0}"),
                        ),
                    );
                };
                let written = fetch::part(
                    url,
                    &mut file,
                    base,
                    on_disk,
                    fetch::Patience::default(),
                    &mut on_progress,
                )
                .await
                .map_err(|e| format!("Failed to download {filename}: {e}"))?;
                base += written;
            }

            file.flush()
                .map_err(|e| format!("Failed to flush {filename}: {e}"))?;

            tracing::info!("Finished downloading {filename}");
        }
        Ok(())
    }
    .await;

    if let Err(e) = &download_result {
        // The staging folder stays, so the next try picks up where this one
        // stopped rather than downloading every byte again.
        tracing::warn!("Download failed, keeping what arrived for the next try: {e}");
        return Err(e.clone());
    }

    if !parakeet_model_files_match(&staging_dir, &expected_file_sizes) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err("Downloaded model files did not match expected sizes".to_string());
    }

    finalize_parakeet_model_download(&validated_dir, &staging_dir, model_files)?;
    invalidate_parakeet_cache_for_dir(&validated_dir);
    split_after_download(validated_dir);
    Ok(())
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
async fn download_parakeet_model(_model: &str) -> Result<(), String> {
    Err(PARAKEET_UNSUPPORTED_MESSAGE.to_string())
}

// ---------------------------------------------------------------------------
// Word aligner
// ---------------------------------------------------------------------------

/// wav2vec2-base-960h (Apache-2.0) as an int8 ONNX export, pinned to a commit
/// and checked by hash. It only refines the timing of words an engine already
/// heard, in English, so a missing or failed download just keeps the engine's
/// own timings.
const ALIGNER_FILE: &str = "word-aligner-wav2vec2-base-960h-int8.onnx";
const ALIGNER_URL: &str = "https://huggingface.co/Xenova/wav2vec2-base-960h/resolve/a19f851b3d42865797e410752b4c570c871e4825/onnx/model_quantized.onnx";
const ALIGNER_SHA256: &str = "cd5040c147381580ed73258143dd8e0c28e800a09e74ee42ee2b3e8cb4d760a3";
const ALIGNER_BYTES: u64 = 95_286_046;
const ALIGNER_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);

static ALIGNER_DOWNLOAD: Mutex<()> = Mutex::new(());

fn aligner_path() -> PathBuf {
    models_dir().join(ALIGNER_FILE)
}

fn aligner_installed(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.len() == ALIGNER_BYTES)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ctime: (i64, i64),
    #[cfg(unix)]
    dev_ino: (u64, u64),
}

impl FileStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            ctime: (meta.ctime(), meta.ctime_nsec()),
            #[cfg(unix)]
            dev_ino: (meta.dev(), meta.ino()),
        }
    }

    fn read_regular(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        meta.is_file().then(|| Self::from_metadata(&meta))
    }

    fn is_settled(self) -> bool {
        self.modified.is_some_and(|modified| {
            SystemTime::now()
                .duration_since(modified)
                .is_ok_and(|age| age >= Duration::from_millis(50))
        })
    }
}

mod sha256 {
    use std::{
        fs::File,
        io::{self, Read},
        sync::atomic::{AtomicBool, Ordering},
    };

    pub(super) const FILE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
    const MIN_BUFFER_BYTES: usize = 4 * 1024;
    const DEFAULT_BUFFER_BYTES: usize = 64 * 1024;

    #[cfg(target_os = "macos")]
    mod imp {
        use std::ffi::c_void;

        #[repr(C)]
        struct CcSha256Ctx {
            count: [u32; 2],
            hash: [u32; 8],
            wbuf: [u32; 16],
        }

        unsafe extern "C" {
            fn CC_SHA256_Init(c: *mut CcSha256Ctx) -> i32;
            fn CC_SHA256_Update(c: *mut CcSha256Ctx, data: *const c_void, len: u32) -> i32;
            fn CC_SHA256_Final(md: *mut u8, c: *mut CcSha256Ctx) -> i32;
        }

        pub(super) struct Hasher {
            ctx: CcSha256Ctx,
        }

        impl Hasher {
            pub(super) fn new() -> Self {
                let mut ctx = CcSha256Ctx {
                    count: [0; 2],
                    hash: [0; 8],
                    wbuf: [0; 16],
                };
                // SAFETY: `ctx` is an aligned `CC_SHA256_CTX` owned by `self`.
                unsafe {
                    CC_SHA256_Init(&mut ctx);
                }
                Self { ctx }
            }

            pub(super) fn update(&mut self, data: &[u8]) {
                for chunk in data.chunks(u32::MAX as usize) {
                    // SAFETY: `self.ctx` was initialized by `CC_SHA256_Init` and `chunk.len() <= u32::MAX`.
                    unsafe {
                        CC_SHA256_Update(
                            &mut self.ctx,
                            chunk.as_ptr().cast::<c_void>(),
                            chunk.len() as u32,
                        );
                    }
                }
            }

            pub(super) fn finalize(mut self) -> [u8; 32] {
                let mut digest = [0u8; 32];
                // SAFETY: `digest` holds `CC_SHA256_DIGEST_LENGTH` (32) bytes and `self.ctx` is initialized.
                unsafe {
                    CC_SHA256_Final(digest.as_mut_ptr(), &mut self.ctx);
                }
                digest
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    mod imp {
        use sha2::{Digest as _, Sha256};

        pub(super) struct Hasher(Sha256);

        impl Hasher {
            pub(super) fn new() -> Self {
                Self(Sha256::new())
            }

            pub(super) fn update(&mut self, data: &[u8]) {
                self.0.update(data);
            }

            pub(super) fn finalize(self) -> [u8; 32] {
                self.0.finalize().into()
            }
        }
    }

    pub(super) struct Hasher(imp::Hasher);

    impl Hasher {
        pub(super) fn new() -> Self {
            Self(imp::Hasher::new())
        }

        pub(super) fn update(&mut self, data: &[u8]) {
            self.0.update(data);
        }

        pub(super) fn update_file(&mut self, file: &mut File) -> io::Result<u64> {
            let buffer_len = file
                .metadata()
                .ok()
                .map(|m| m.len())
                .filter(|&len| len > 0)
                .map_or(DEFAULT_BUFFER_BYTES, |len| {
                    usize::try_from(len.min(FILE_BUFFER_BYTES as u64))
                        .unwrap_or(FILE_BUFFER_BYTES)
                        .max(MIN_BUFFER_BYTES)
                });
            self.update_reader_cancellable(file, buffer_len, None)
        }

        pub(super) fn update_reader_cancellable(
            &mut self,
            reader: &mut impl Read,
            buffer_len: usize,
            stop: Option<&AtomicBool>,
        ) -> io::Result<u64> {
            let mut buf = vec![0u8; buffer_len.max(MIN_BUFFER_BYTES)];
            let mut total = 0u64;
            loop {
                if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "SHA-256 verification cancelled",
                    ));
                }
                let read = match reader.read(&mut buf) {
                    Ok(0) => return Ok(total),
                    Ok(n) => n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                };
                self.update(&buf[..read]);
                total = total.saturating_add(read as u64);
            }
        }

        pub(super) fn finalize(self) -> [u8; 32] {
            self.0.finalize()
        }

        pub(super) fn finalize_hex(self) -> String {
            to_hex(&self.finalize())
        }
    }

    #[cfg(test)]
    pub(super) fn file_hex(path: &std::path::Path) -> io::Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Hasher::new();
        hasher.update_file(&mut file)?;
        Ok(hasher.finalize_hex())
    }

    pub(super) fn to_hex(digest: &[u8; 32]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &byte in digest {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }
}

async fn download_aligner(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create {parent:?}: {e}"))?;
    }
    let staging = path.with_extension("onnx.downloading");
    let result = async {
        let response = HTTP
            .get(ALIGNER_URL)
            .timeout(ALIGNER_DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("Failed to download the word aligner: {e}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "Failed to download the word aligner: HTTP {}",
                response.status()
            ));
        }
        let mut file =
            File::create(&staging).map_err(|e| format!("Failed to create {staging:?}: {e}"))?;
        let mut hasher = sha256::Hasher::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("Error while downloading: {e}"))?;
            hasher.update(&chunk);
            file.write_all(&chunk)
                .map_err(|e| format!("Error while writing the word aligner: {e}"))?;
        }
        file.flush()
            .map_err(|e| format!("Failed to flush the word aligner: {e}"))?;
        let hex = hasher.finalize_hex();
        if hex != ALIGNER_SHA256 {
            return Err(format!(
                "The word aligner download is corrupt (sha256 {hex})"
            ));
        }
        std::fs::rename(&staging, path)
            .map_err(|e| format!("Failed to install the word aligner: {e}"))
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

/// The aligner, downloaded on first use. `None` when it cannot be had now:
/// offline, no async runtime to download on, or a platform without ONNX
/// Runtime.
fn load_word_aligner(runtime: Option<&tokio::runtime::Handle>) -> Option<align::Acoustic> {
    if !supports_parakeet() {
        return None;
    }
    let path = aligner_path();
    {
        let _download = ALIGNER_DOWNLOAD
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !aligner_installed(&path) {
            tracing::info!("Downloading the word aligner");
            if let Err(error) = runtime?.block_on(download_aligner(&path)) {
                tracing::warn!("{error}");
                return None;
            }
        }
    }
    align::Acoustic::load(&path, REFINEMENT_THREADS)
        .inspect_err(|error| tracing::warn!("{error}"))
        .ok()
}

fn aligns_words_in(language: &str, groups: &[Vec<CaptionWord>]) -> bool {
    match language {
        "en" => true,
        "auto" => {
            let words: Vec<CaptionWord> = groups.iter().flatten().cloned().collect();
            cap_project::caption_words::reads_as_english(&words)
        }
        _ => false,
    }
}

/// Whether a transcript's hesitation fillers are English ones. A language
/// picked as something else never is, however English its words look ("Er
/// ist in Berlin").
fn transcript_is_english<'a>(
    language: &str,
    words: impl IntoIterator<Item = &'a CaptionWord>,
) -> bool {
    matches!(language, "en" | "auto") && cap_project::caption_words::reads_as_english(words)
}

fn remove_word_aligner_if_unused() {
    if scanned_models().any(|m| m != NANO_MODEL && model_files_present(m)) {
        return;
    }
    let path = aligner_path();
    if path.exists()
        && let Err(error) = std::fs::remove_file(&path)
    {
        tracing::warn!("Failed to delete the word aligner: {error}");
    }
}

// ---------------------------------------------------------------------------
// Engine contexts
// ---------------------------------------------------------------------------

/// `TRANSCRIPTION_LOCK` (`captions.rs:58`): one engine run at a time,
/// process-wide.
static TRANSCRIPTION_LOCK: Mutex<()> = Mutex::new(());

fn lock_transcription_worker_slot() -> std::sync::MutexGuard<'static, ()> {
    TRANSCRIPTION_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

struct CachedWhisperContext {
    model_path: String,
    context: Arc<WhisperContext>,
}

static WHISPER_CONTEXT: LazyLock<Mutex<Option<CachedWhisperContext>>> =
    LazyLock::new(|| Mutex::new(None));

fn invalidate_whisper_cache_for_path(model_path: &Path) {
    let removed = {
        let mut guard = WHISPER_CONTEXT
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard
            .as_ref()
            .is_some_and(|cached| Path::new(&cached.model_path) == model_path)
        {
            guard.take()
        } else {
            None
        }
    };
    drop(removed);
}

/// `get_whisper_context_blocking` (`captions.rs:691-707`), keyed by model path
/// so switching small -> medium reloads instead of reusing the stale context.
fn get_whisper_context(model_path: &str) -> Result<Arc<WhisperContext>, String> {
    cap_utils::local_captions::ensure_whisper_cpu_support()?;
    let mut guard = WHISPER_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    if let Some(cached) = guard.as_ref()
        && cached.model_path == model_path
    {
        tracing::info!("Reusing cached Whisper context");
        return Ok(cached.context.clone());
    }

    tracing::info!("Initializing Whisper context with model: {model_path}");
    let context = WhisperContext::new_with_params(model_path, WhisperContextParameters::default())
        .map_err(|e| format!("Failed to load Whisper model: {e}"))?;

    let context = Arc::new(context);
    *guard = Some(CachedWhisperContext {
        model_path: model_path.to_string(),
        context: context.clone(),
    });
    Ok(context)
}

/// `release_whisper_context_after_transcription` (`captions.rs:709-716`):
/// Apple-silicon Macs drop the context after every run to give the memory
/// back; elsewhere it is kept for the next run.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn release_whisper_context_after_transcription() {
    *WHISPER_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn release_whisper_context_after_transcription() {}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
struct CachedParakeet<T> {
    model_dir: String,
    model: Arc<Mutex<T>>,
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
type CachedParakeetContext = CachedParakeet<ParakeetTDT>;

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
static PARAKEET_CONTEXT: LazyLock<Mutex<Option<CachedParakeetContext>>> =
    LazyLock::new(|| Mutex::new(None));

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn with_refinement_parakeet_from<T, R>(
    cache: &Mutex<Option<CachedParakeet<T>>>,
    model_dir: &str,
    live_meetings: usize,
    load: impl FnOnce() -> Result<T, String>,
    on_warm_use: impl FnOnce(),
    on_warm_done: impl FnOnce(),
    run: impl FnOnce(&mut T) -> R,
) -> Result<(R, bool), String> {
    let warm = {
        let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.as_ref() {
            Some(cached) if cached.model_dir == model_dir => Some(Arc::clone(&cached.model)),
            Some(_) if live_meetings == 0 => {
                let evicted = guard.take();
                drop(guard);
                drop(evicted);
                None
            }
            _ => None,
        }
    };
    if let Some(model_arc) = warm {
        tracing::debug!("Reusing warm Parakeet TDT model for caption refinement");
        on_warm_use();
        let mut parakeet = model_arc
            .lock()
            .map_err(|e| format!("Failed to lock Parakeet model: {e}"))?;
        let result = run(&mut parakeet);
        drop(parakeet);
        if live_meetings == 0 {
            on_warm_done();
        }
        return Ok((result, true));
    }
    let mut parakeet = load()?;
    Ok((run(&mut parakeet), false))
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn with_refinement_parakeet<R>(
    model_dir: &str,
    run: impl FnOnce(&mut ParakeetTDT) -> R,
) -> Result<R, String> {
    let live_meetings = LIVE_MEETINGS.load(Ordering::Acquire);
    let (result, _) = with_refinement_parakeet_from(
        &PARAKEET_CONTEXT,
        model_dir,
        live_meetings,
        || load_parakeet(model_dir, Some(REFINEMENT_THREADS)),
        keep_parakeet_loaded,
        schedule_parakeet_release,
        run,
    )?;
    Ok(result)
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn release_idle_parakeet_for_aligner() {
    if LIVE_MEETINGS.load(Ordering::Acquire) != 0 {
        return;
    }
    let evicted = {
        let mut guard = PARAKEET_CONTEXT
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.take()
    };
    if evicted.is_some() {
        drop(evicted);
        return_freed_memory();
    }
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn release_idle_parakeet_for_aligner() {}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn invalidate_parakeet_cache_for_dir(model_dir: &Path) {
    let mut guard = PARAKEET_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if guard
        .as_ref()
        .is_some_and(|cached| cached.model_dir.as_str() == model_dir.to_string_lossy().as_ref())
    {
        tracing::info!(
            "Invalidating cached Parakeet context for {}",
            model_dir.display()
        );
        *guard = None;
    }
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn invalidate_parakeet_cache_for_dir(_model_dir: &Path) {}

/// The loaded Parakeet model and its ONNX Runtime arena hold ~1.8 GB for
/// `best`; keep them only long enough for a quick regenerate.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_IDLE_RELEASE: Duration = Duration::from_secs(60);

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
static PARAKEET_LAST_USE: AtomicU64 = AtomicU64::new(0);

/// Call with `slot` held, so a run in flight always bumps the generation
/// before the release thread can take the slot. The thread returns whether it
/// dropped a cached value.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn schedule_idle_release<T: Send + 'static>(
    slot: &'static Mutex<()>,
    cache: &'static Mutex<Option<T>>,
    last_use: &'static AtomicU64,
    delay: Duration,
) -> std::io::Result<std::thread::JoinHandle<bool>> {
    let generation = last_use.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::Builder::new()
        .name("parakeet-release".into())
        .spawn(move || {
            std::thread::sleep(delay);
            let _slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if last_use.load(Ordering::Acquire) != generation {
                return false;
            }
            let released = cache.lock().unwrap_or_else(PoisonError::into_inner).take();
            let was_cached = released.is_some();
            drop(released);
            if was_cached {
                tracing::info!("Released idle Parakeet TDT model");
                return_freed_memory();
            }
            was_cached
        })
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn schedule_parakeet_release() {
    let spawned = schedule_idle_release(
        &TRANSCRIPTION_LOCK,
        &PARAKEET_CONTEXT,
        &PARAKEET_LAST_USE,
        PARAKEET_IDLE_RELEASE,
    );
    if let Err(error) = spawned {
        tracing::warn!("Failed to schedule Parakeet release: {error}");
    }
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn schedule_parakeet_release() {}

/// Drops the cached Parakeet now and cancels any idle release still waiting.
/// Call with the transcription slot held.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn release_parakeet_now() {
    PARAKEET_LAST_USE.fetch_add(1, Ordering::AcqRel);
    let released = PARAKEET_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if released.is_some() {
        drop(released);
        tracing::info!("Released Parakeet TDT model after the meeting");
    }
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn release_parakeet_now() {}

// ---------------------------------------------------------------------------
// Audio extraction
// ---------------------------------------------------------------------------

/// `cap_audio::AudioData::SAMPLE_RATE` -- the rate every source is decoded to
/// before mixing, matching the Tauri pipeline's intermediate format.
const DECODE_SAMPLE_RATE: u32 = 48_000;
/// `WHISPER_SAMPLE_RATE` (`captions.rs:66`).
const WHISPER_SAMPLE_RATE: u32 = 16_000;

fn decode_transcription_source(
    path: &Path,
    offset_secs: f64,
    range: Range<f64>,
) -> Result<TranscriptionAudioSource, String> {
    let rate = f64::from(DECODE_SAMPLE_RATE);
    let start = (range.start * rate).round() as i64;
    let end = (range.end * rate).round() as i64;
    let offset = (offset_secs * rate).round() as i64;
    let source_start = (start + offset).max(0) as usize;
    let source_end = (end + offset).max(0) as usize;
    let decoded = cap_audio::AudioData::from_file_range(path, source_start, source_end)?;
    Ok(TranscriptionAudioSource {
        channels: usize::from(decoded.channels()),
        samples: decoded.into_samples(),
        offset_secs: (start + offset - source_start as i64) as f64 / rate,
    })
}

fn apply_transcription_gain(samples: &mut [f32], gain: f32) {
    if (gain - 1.0).abs() > 0.01 {
        for sample in samples {
            *sample = (*sample * gain).clamp(-0.98, 0.98);
        }
    }
}

/// `normalize_audio_for_transcription` (`captions.rs:885-915`).
fn normalize_audio_for_transcription(samples: &mut [f32]) -> f32 {
    let gain = transcription_gain(samples);
    apply_transcription_gain(samples, gain);
    gain
}

fn transcription_gain(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 1.0;
    }

    let (peak, sum_sq) = samples
        .iter()
        .fold((0.0_f32, 0.0_f32), |(peak, sum_sq), &sample| {
            (peak.max(sample.abs()), sum_sq + sample * sample)
        });
    if peak <= f32::EPSILON {
        return 1.0;
    }

    let rms = (sum_sq / samples.len() as f32).sqrt();
    if rms <= f32::EPSILON {
        return 1.0;
    }

    let target_rms = 0.08_f32;
    let desired_gain = (target_rms / rms).clamp(1.0, 8.0);
    let peak_limited_gain = 0.98 / peak;
    desired_gain.min(peak_limited_gain)
}

fn extract_project_audio(
    meta: &RecordingMeta,
    studio: &StudioRecordingMeta,
    recording_durations: &[f64],
    range: Range<f64>,
    final_samples: &mut Vec<f32>,
    mut audio_stamps: Option<&mut Option<Vec<(PathBuf, FileStamp)>>>,
) -> Result<bool, String> {
    let tracks: Vec<Vec<(&cap_project::AudioMeta, f64)>> = match studio {
        StudioRecordingMeta::SingleSegment { segment } => {
            vec![segment.audio.iter().map(|audio| (audio, 0.0)).collect()]
        }
        StudioRecordingMeta::MultipleSegments { inner } => inner
            .segments
            .iter()
            .map(|segment| {
                let offsets = segment.calculate_audio_offsets();
                [
                    (
                        segment.system_audio.as_ref(),
                        f64::from(offsets.system_audio),
                    ),
                    (segment.mic.as_ref(), f64::from(offsets.mic)),
                ]
                .into_iter()
                .filter_map(|(audio, offset)| Some((audio?, offset)))
                .collect()
            })
            .collect(),
    };
    if tracks.len() != recording_durations.len() {
        return Err("Recording durations do not match the recording metadata".to_string());
    }
    let initial_len = final_samples.len();
    let mut any_audio = false;
    let mut take_start = 0.0;
    for (tracks, duration) in tracks.into_iter().zip(recording_durations) {
        let start = (range.start - take_start).max(0.0);
        let end = (range.end - take_start).min(*duration);
        take_start += duration;
        if start >= end {
            continue;
        }
        let mut sources = Vec::new();
        for (audio, offset) in tracks {
            let path = meta.path(&audio.path);
            if !path.exists() {
                continue;
            }
            if let Some(stamps_slot) = audio_stamps.as_deref_mut()
                && let Some(stamps) = stamps_slot.as_mut()
                && !stamps.iter().any(|(seen, _)| seen == &path)
            {
                match FileStamp::read_regular(&path) {
                    Some(stamp) => stamps.push((path.clone(), stamp)),
                    None => *stamps_slot = None,
                }
            }
            match decode_transcription_source(&path, offset, start..end) {
                Ok(source) => {
                    any_audio = true;
                    sources.push(source);
                }
                Err(error) => tracing::warn!(
                    path = %path.display(),
                    "Failed to process audio source: {error}"
                ),
            }
        }
        let take = TranscriptionAudioTake {
            display_duration_secs: end - start,
            sources,
        };
        append_transcription_audio(final_samples, &take, DECODE_SAMPLE_RATE)
            .map_err(|error| format!("Failed to assemble transcription audio: {error}"))?;
    }
    if !any_audio {
        final_samples.truncate(initial_len);
    }
    Ok(any_audio)
}

fn resample_48k_to_16k_mono(mixed_samples: &[f32]) -> Result<Vec<f32>, String> {
    if mixed_samples.is_empty() {
        return Ok(Vec::new());
    }
    const CHUNK_SAMPLES: usize = 1024;
    let channel_layout = ChannelLayout::MONO;
    let mut resampler = resampling::Context::get(
        avformat::Sample::F32(avformat::sample::Type::Packed),
        channel_layout,
        DECODE_SAMPLE_RATE,
        avformat::Sample::I16(avformat::sample::Type::Packed),
        channel_layout,
        WHISPER_SAMPLE_RATE,
    )
    .map_err(|e| format!("Failed to create resampler: {e}"))?;

    let mut out = Vec::with_capacity(mixed_samples.len() / 3 + 16);
    let mut input_frame = ffmpeg::frame::Audio::new(
        avformat::Sample::F32(avformat::sample::Type::Packed),
        CHUNK_SAMPLES,
        channel_layout,
    );
    input_frame.set_rate(DECODE_SAMPLE_RATE);
    let mut output_frame = ffmpeg::frame::Audio::new(
        avformat::Sample::I16(avformat::sample::Type::Packed),
        CHUNK_SAMPLES,
        channel_layout,
    );
    output_frame.set_rate(WHISPER_SAMPLE_RATE);

    for chunk in mixed_samples.chunks(CHUNK_SAMPLES) {
        input_frame.set_samples(chunk.len());
        // SAFETY: `chunk` is a valid slice of native-endian `f32` samples copied into FFmpeg's packed `F32` frame buffer.
        let bytes = unsafe {
            std::slice::from_raw_parts(chunk.as_ptr().cast::<u8>(), std::mem::size_of_val(chunk))
        };
        input_frame.data_mut(0)[..bytes.len()].copy_from_slice(bytes);

        // `swr_convert_frame` shrinks `nb_samples` to the actual produced count; restore allocated capacity before each chunk.
        output_frame.set_samples(CHUNK_SAMPLES);
        if let Err(error) = resampler.run(&input_frame, &mut output_frame) {
            tracing::error!("Failed to resample chunk: {error}");
            continue;
        }
        let sample_count = output_frame.samples();
        let pcm = &output_frame.data(0)[..sample_count * 2];
        out.extend(
            pcm.chunks_exact(2)
                .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0),
        );
    }

    Ok(out)
}

/// The samples of a 16 kHz mono 16-bit PCM WAV, read past its header and any
/// extra chunks so the first sample lands at time zero.
#[cfg(test)]
fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| format!("Failed to open audio file: {e} at path: {path:?}"))?
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read audio file: {e}"))?;
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("{} is not a WAV file", path.display()));
    }
    let mut offset = 12;
    let mut format = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let body = offset + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            format = Some((channels, rate, bits));
        }
        if id == b"data" {
            if format != Some((1, WHISPER_SAMPLE_RATE, 16)) {
                return Err(format!(
                    "Expected 16 kHz mono 16-bit audio in {}, got {format:?}",
                    path.display()
                ));
            }
            let end = body.saturating_add(size).min(bytes.len());
            return Ok(bytes[body..end]
                .chunks_exact(2)
                .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0)
                .collect());
        }
        offset = body.saturating_add(size).saturating_add(size & 1);
    }
    Err(format!("{} has no audio data", path.display()))
}

/// The WAV encode half of the recording-directory arm
/// (`captions.rs:372-515`): 48kHz f32 mono in, 16kHz s16le mono WAV out.
#[cfg(test)]
fn write_wav_16k_mono(mixed_samples: &[f32], output_path: &Path) -> Result<(), String> {
    use ffmpeg::codec as avcodec;
    let mut output =
        avformat::output(&output_path).map_err(|e| format!("Failed to create output file: {e}"))?;

    let codec = avcodec::encoder::find_by_name("pcm_s16le")
        .ok_or_else(|| "PCM encoder not found".to_string())?;

    let mut encoder = avcodec::Context::new()
        .encoder()
        .audio()
        .map_err(|e| format!("Failed to create encoder: {e}"))?;

    encoder.set_rate(WHISPER_SAMPLE_RATE as i32);
    let channel_layout = ChannelLayout::MONO;
    encoder.set_channel_layout(channel_layout);
    encoder.set_format(avformat::Sample::I16(avformat::sample::Type::Packed));

    let mut encoder = encoder
        .open_as(codec)
        .map_err(|e| format!("Failed to open encoder: {e}"))?;

    let mut stream = output
        .add_stream(codec)
        .map_err(|e| format!("Failed to add stream: {e}"))?;
    stream.set_parameters(&encoder);

    output
        .write_header()
        .map_err(|e| format!("Failed to write header: {e}"))?;

    let mut resampler = resampling::Context::get(
        avformat::Sample::F32(avformat::sample::Type::Packed),
        channel_layout,
        DECODE_SAMPLE_RATE,
        avformat::Sample::I16(avformat::sample::Type::Packed),
        channel_layout,
        WHISPER_SAMPLE_RATE,
    )
    .map_err(|e| format!("Failed to create resampler: {e}"))?;

    let frame_size = encoder.frame_size() as usize;
    let frame_size = if frame_size == 0 { 1024 } else { frame_size };

    for chunk in mixed_samples.chunks(frame_size) {
        let mut input_frame = ffmpeg::frame::Audio::new(
            avformat::Sample::F32(avformat::sample::Type::Packed),
            chunk.len(),
            channel_layout,
        );
        input_frame.set_rate(DECODE_SAMPLE_RATE);

        // SAFETY: reinterpreting the f32 chunk as its little-endian bytes for
        // the frame copy, exactly as the Tauri encoder does.
        let bytes = unsafe {
            std::slice::from_raw_parts(chunk.as_ptr() as *const u8, std::mem::size_of_val(chunk))
        };
        input_frame.data_mut(0)[0..bytes.len()].copy_from_slice(bytes);

        let mut output_frame = ffmpeg::frame::Audio::new(
            avformat::Sample::I16(avformat::sample::Type::Packed),
            frame_size,
            ChannelLayout::MONO,
        );
        output_frame.set_rate(WHISPER_SAMPLE_RATE);

        if let Err(error) = resampler.run(&input_frame, &mut output_frame) {
            tracing::error!("Failed to resample chunk: {error}");
            continue;
        }

        if let Err(error) = encoder.send_frame(&output_frame) {
            tracing::error!("Failed to send frame to encoder: {error}");
            continue;
        }

        loop {
            let mut packet = ffmpeg::Packet::empty();
            if encoder.receive_packet(&mut packet).is_err() {
                break;
            }
            if let Err(error) = packet.write_interleaved(&mut output) {
                tracing::error!("Failed to write packet: {error}");
            }
        }
    }

    encoder
        .send_eof()
        .map_err(|e| format!("Failed to send EOF: {e}"))?;

    loop {
        let mut packet = ffmpeg::Packet::empty();
        if encoder.receive_packet(&mut packet).is_err() {
            break;
        }
        packet
            .write_interleaved(&mut output)
            .map_err(|e| format!("Failed to write final packet: {e}"))?;
    }

    output
        .write_trailer()
        .map_err(|e| format!("Failed to write trailer: {e}"))
}

// ---------------------------------------------------------------------------
// Whisper
// ---------------------------------------------------------------------------

/// Whisper copies the style of its prompt, and without a disfluent one it
/// writes clean prose: fillers and repeats disappear and can never be offered
/// for removal. One short sentence with its fillers in the middle: a longer
/// prompt made Whisper medium decode about 7% slower, and fillers at the start
/// of the prompt made it invent them at the start of fluent sentences.
const VERBATIM_PROMPT: &str = "So, um, I think, uh, we should start.";

fn whisper_prompt(transcription_hints: &[String], verbatim: bool) -> Option<String> {
    let hints = build_initial_prompt(transcription_hints);
    if !verbatim {
        return hints;
    }
    Some(match hints {
        Some(hints) => format!("{hints}. {VERBATIM_PROMPT}"),
        None => VERBATIM_PROMPT.to_string(),
    })
}

/// `build_initial_prompt` (`captions.rs:1181-1200`).
fn build_initial_prompt(transcription_hints: &[String]) -> Option<String> {
    let mut normalized = Vec::new();

    for hint in transcription_hints {
        let value = hint.replace('\0', "").trim().to_string();
        if value.is_empty() || normalized.contains(&value) {
            continue;
        }
        normalized.push(value);
    }

    if normalized.is_empty() {
        None
    } else {
        Some(format!(
            "Preferred spellings, names, and capitalization for this transcript: {}",
            normalized.join("; ")
        ))
    }
}

fn default_transcription_hints() -> Vec<String> {
    ["Cap", "TypeScript", "My Brand Name", "mywebsite.com"]
        .map(str::to_string)
        .to_vec()
}

/// `general_settings.transcriptionHints`, with the Rust store's own default
/// list when the key is absent (`general_settings.rs:286-293`).
fn transcription_hints() -> Vec<String> {
    let section = store::store_section(store::GENERAL_SETTINGS);
    match section.get("transcriptionHints").and_then(|v| v.as_array()) {
        Some(values) => values
            .iter()
            .filter_map(|value| value.as_str())
            .map(str::to_string)
            .collect(),
        None => default_transcription_hints(),
    }
}

/// `is_special_token` (`captions.rs:718-735`).
fn is_special_token(token_text: &str) -> bool {
    let trimmed = token_text.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.contains('[')
        || trimmed.contains(']')
        || trimmed.contains("_TT_")
        || trimmed.contains("_BEG_")
        || trimmed.contains("<|")
}

/// Threads for each Whisper pass: whisper.cpp's own default, at most 4 and
/// no more than the cores, but counting the cores this process may run on.
/// whisper.cpp counts every core of the computer (`hardware_concurrency`),
/// so with fewer allowed (CPU affinity, a container's limit) its threads
/// outnumber them and its spinning barriers starve each other.
fn whisper_threads(available: Option<usize>) -> i32 {
    available.unwrap_or(4).clamp(1, 4) as i32
}

fn whisper_params<'a, 'b>(strategy: SamplingStrategy) -> FullParams<'a, 'b> {
    let mut params = FullParams::new(strategy);
    params.set_n_threads(whisper_threads(
        std::thread::available_parallelism().ok().map(|n| n.get()),
    ));
    params
}

fn detect_whisper_language(
    context: &WhisperContext,
    samples: &[f32],
) -> Result<&'static str, String> {
    let mut params = whisper_params(SamplingStrategy::Greedy { best_of: 1 });
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_language(Some("auto"));
    params.set_detect_language(true);
    let mut state = context
        .create_state()
        .map_err(|e| format!("Failed to create Whisper state: {e}"))?;
    let window = samples.len().min(30 * WHISPER_SAMPLE_RATE as usize);
    state
        .full(params, &samples[..window])
        .map_err(|e| format!("Failed to detect the spoken language: {e}"))?;
    let id = state
        .full_lang_id_from_state()
        .map_err(|e| format!("Failed to read the detected language: {e}"))?;
    whisper_rs::get_lang_str(id).ok_or_else(|| format!("Unknown Whisper language id {id}"))
}

/// `process_with_whisper` (`captions.rs:917-1179`).
fn process_with_whisper(
    samples: &[f32],
    context: Arc<WhisperContext>,
    language: &str,
    transcription_hints: &[String],
    options: &VerbatimOptions,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    let gain = transcription_gain(samples);
    let audio_data_f32: std::borrow::Cow<'_, [f32]> = if (gain - 1.0).abs() > 0.01 {
        let mut boosted = samples.to_vec();
        apply_transcription_gain(&mut boosted, gain);
        tracing::info!("Applied Whisper input gain: {gain:.2}x");
        boosted.into()
    } else {
        samples.into()
    };
    let language =
        if options.whisper_filler_prompt && language == "auto" && !audio_data_f32.is_empty() {
            let detected = detect_whisper_language(&context, &audio_data_f32)?;
            tracing::info!("Whisper detected language: {detected}");
            detected
        } else {
            language
        };

    let mut params = whisper_params(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: 1.0,
    });

    params.set_translate(false);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_token_timestamps(true);
    params.set_language(Some(if language == "auto" { "auto" } else { language }));
    params.set_max_len(i32::MAX);

    let verbatim = options.whisper_filler_prompt && language == "en";
    if let Some(initial_prompt) = whisper_prompt(transcription_hints, verbatim) {
        params.set_initial_prompt(&initial_prompt);
    }

    tracing::info!(
        "Whisper input: {} samples ({:.2}s at {}Hz), language: {language}",
        audio_data_f32.len(),
        audio_data_f32.len() as f32 / WHISPER_SAMPLE_RATE as f32,
        WHISPER_SAMPLE_RATE
    );

    let mut state = context
        .create_state()
        .map_err(|e| format!("Failed to create Whisper state: {e}"))?;

    state
        .full(params, &audio_data_f32[..])
        .map_err(|e| format!("Failed to run Whisper transcription: {e}"))?;

    let num_segments = state
        .full_n_segments()
        .map_err(|e| format!("Failed to get number of segments: {e}"))?;

    let mut groups = Vec::new();

    for i in 0..num_segments {
        let start_i64 = state
            .full_get_segment_t0(i)
            .map_err(|e| format!("Failed to get segment start time: {e}"))?;

        let start_time = (start_i64 as f32) / 100.0;

        let mut words = Vec::new();
        let num_tokens = state
            .full_n_tokens(i)
            .map_err(|e| format!("Failed to get token count: {e}"))?;

        let mut current_word = String::new();
        let mut word_start: Option<f32> = None;
        let mut word_end: f32 = start_time;

        for t in 0..num_tokens {
            let token_text = state.full_get_token_text(i, t).unwrap_or_default();

            if is_special_token(&token_text) {
                continue;
            }

            let Some(data) = state.full_get_token_data(i, t).ok() else {
                continue;
            };

            let token_start = (data.t0 as f32) / 100.0;
            let token_end = (data.t1 as f32) / 100.0;

            if token_text.starts_with(' ') || token_text.starts_with('\n') {
                if !current_word.is_empty()
                    && let Some(ws) = word_start
                {
                    words.push(CaptionWord {
                        text: current_word.trim().to_string(),
                        start: ws,
                        end: word_end,
                    });
                }
                current_word = token_text.trim().to_string();
                word_start = Some(token_start);
            } else {
                if word_start.is_none() {
                    word_start = Some(token_start);
                }
                current_word.push_str(&token_text);
            }
            word_end = token_end;
        }

        if !current_word.trim().is_empty()
            && let Some(ws) = word_start
        {
            words.push(CaptionWord {
                text: current_word.trim().to_string(),
                start: ws,
                end: word_end,
            });
        }

        let words = normalize_caption_words(words);
        if !words.is_empty() {
            groups.push(words);
        }
    }

    tracing::info!(
        "Whisper produced {} segments ({} words)",
        groups.len(),
        groups.iter().map(Vec::len).sum::<usize>()
    );

    Ok(groups)
}

// ---------------------------------------------------------------------------
// Parakeet
// ---------------------------------------------------------------------------

/// Parakeet's encoder fails with an ONNX broadcast error past 400 s of audio
/// (5,000 frames of 80 ms), and below that its time and memory per second of
/// audio grow with the input's length. Minute-long windows, cut at the quietest
/// 100 ms near each boundary so words stay whole, keep cost linear in the
/// recording's length and lift the 400 s cap.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_CHUNK_SECONDS: usize = 60;
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
const PARAKEET_CUT_SEARCH_SECONDS: usize = 5;

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn parakeet_chunk_ranges(samples: &[f32], sample_rate: usize) -> Vec<std::ops::Range<usize>> {
    let target = PARAKEET_CHUNK_SECONDS * sample_rate;
    let search = PARAKEET_CUT_SEARCH_SECONDS * sample_rate;
    let window = sample_rate / 10;
    let energy = |at: usize| -> f32 { samples[at..at + window].iter().map(|s| s * s).sum() };
    let mut ranges = Vec::new();
    let mut start = 0;
    while samples.len() - start > target {
        let end = start + target;
        let quietest = (end - search..=end - window)
            .step_by(sample_rate / 100)
            .min_by(|a, b| energy(*a).total_cmp(&energy(*b)))
            .unwrap_or(end - window);
        let cut = quietest + window / 2;
        ranges.push(start..cut);
        start = cut;
    }
    ranges.push(start..samples.len());
    ranges
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn cached_parakeet(model_dir: &str) -> Result<Arc<Mutex<ParakeetTDT>>, String> {
    let cached_model = {
        let mut guard = PARAKEET_CONTEXT
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match guard.as_ref() {
            Some(cached) if cached.model_dir == model_dir => Some(Arc::clone(&cached.model)),
            Some(_) => {
                let evicted = guard.take();
                drop(guard);
                drop(evicted);
                None
            }
            None => None,
        }
    };

    if let Some(model) = cached_model {
        tracing::debug!("Reusing cached Parakeet TDT model");
        return Ok(model);
    }
    tracing::info!("Loading Parakeet TDT model from: {model_dir}");
    let loaded_model = Arc::new(Mutex::new(load_parakeet(model_dir, None)?));
    let mut guard = PARAKEET_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(cached) = guard
        .as_ref()
        .filter(|cached| cached.model_dir == model_dir)
    {
        Ok(Arc::clone(&cached.model))
    } else {
        *guard = Some(CachedParakeetContext {
            model_dir: model_dir.to_string(),
            model: Arc::clone(&loaded_model),
        });
        Ok(loaded_model)
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn load_parakeet(model_dir: &str, threads: Option<usize>) -> Result<ParakeetTDT, String> {
    cap_camera_effects::initialize_onnx_runtime().map_err(|error| format!("{error:#}"))?;
    // Once per install: the encoder's weights move to a side file ONNX
    // Runtime maps, which halves what the loaded model holds. Normally done
    // right after the download; this catches a model downloaded before that,
    // and waits for a split still running.
    split_parakeet_encoder(Path::new(model_dir));
    // ONNX Runtime's workers spin between runs by default. A meeting runs the
    // model for a moment every couple of seconds, so they spun in between and
    // kept about two cores busy for the whole meeting. The speaker and aligner
    // sessions already turn spinning off.
    let config = parakeet_rs::ExecutionConfig::default().with_custom_configure(|builder| {
        Ok(builder
            .with_intra_op_spinning(false)?
            .with_inter_op_spinning(false)?)
    });
    let config = match threads {
        Some(threads) => config.with_intra_threads(threads),
        None => config,
    };
    ParakeetTDT::from_pretrained(model_dir, Some(config)).map_err(|e| format!("{e}"))
}

/// Moves the encoder's weights to their side file if they are still inside
/// it. A failure keeps the file as downloaded. Test builds never rewrite a
/// model folder unless asked (the eval tests read the developer's own models).
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn split_parakeet_encoder(dir: &Path) {
    if cfg!(test) && std::env::var_os("CAP_PARAKEET_SPLIT_IN_TESTS").is_none() {
        return;
    }
    if let Err(error) =
        crate::parakeet_split::ensure_split(dir, crate::meetings::health::free_bytes)
    {
        tracing::warn!(%error, "Parakeet encoder kept as downloaded");
    }
}

/// Splits the encoder at low priority once the download is in place, so the
/// first meeting's load no longer does it: on a slow disk that took over a
/// minute, with no captions until it was done. A meeting that starts
/// meanwhile waits for it, as it waited for its own split before. A meeting
/// already running leaves it to the next load, as before. True when the
/// split started.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn split_after_download(dir: PathBuf) -> bool {
    if LIVE_MEETINGS.load(Ordering::Acquire) > 0 {
        return false;
    }
    std::thread::Builder::new()
        .name("cap-parakeet-split".into())
        .spawn(move || {
            lower_thread_priority();
            split_parakeet_encoder(&dir);
        })
        .inspect_err(|error| tracing::warn!(%error, "could not start the Parakeet encoder split"))
        .is_ok()
}

/// A Parakeet model installed before splits ran after downloads (for editor
/// captions, or by an older Cap) still holds its weights in the encoder, so
/// the first meeting split it inside its load: a minute and a half with no
/// captions on a slow Windows disk. Meetings starting up split it at low
/// priority instead, under the same per-folder lock a meeting's load waits
/// on. A meeting already running leaves it to the next load, as before. True
/// when a split started.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
pub fn split_installed_in_background() -> bool {
    split_installed_dir_in_background(model_path("best"))
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn split_installed_dir_in_background(dir: PathBuf) -> bool {
    crate::parakeet_split::needs_split(&dir) && split_after_download(dir)
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub fn split_installed_in_background() -> bool {
    false
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn decode_parakeet(
    parakeet: &mut ParakeetTDT,
    samples: &[f32],
    range: Range<usize>,
    padding: usize,
    subwords: bool,
) -> Result<Vec<CaptionWord>, String> {
    let rate = WHISPER_SAMPLE_RATE as usize;
    let mode = if subwords {
        TimestampMode::Tokens
    } else {
        TimestampMode::Words
    };
    let mut audio = Vec::with_capacity(range.len() + 2 * padding);
    audio.resize(padding, 0.0);
    audio.extend_from_slice(&samples[range.clone()]);
    audio.resize(audio.len() + padding, 0.0);
    let offset = (range.start as f32 - padding as f32) / rate as f32;
    let result = parakeet
        .transcribe_samples(audio, WHISPER_SAMPLE_RATE, 1, Some(mode))
        .map_err(|e| format!("Parakeet transcription failed: {e}"))?;
    let timed = result.tokens.into_iter().map(|token| CaptionWord {
        text: token.text,
        start: token.start + offset,
        end: token.end + offset,
    });
    Ok(if subwords {
        verbatim::words_from_subword_tokens(timed)
    } else {
        timed.collect()
    })
}

/// `process_with_parakeet` (`captions.rs:1202-1302`).
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn process_with_parakeet(
    samples: &[f32],
    model_dir: &str,
    options: &VerbatimOptions,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    let model_arc = cached_parakeet(model_dir)?;
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let mut parakeet = model_arc
        .lock()
        .map_err(|e| format!("Failed to lock Parakeet model: {e}"))?;
    let mut words = Vec::new();
    for range in parakeet_chunk_ranges(samples, WHISPER_SAMPLE_RATE as usize) {
        words.extend(decode_parakeet(
            &mut parakeet,
            samples,
            range,
            0,
            options.parakeet_subword_words,
        )?);
    }
    tracing::debug!("Parakeet produced {} words", words.len());
    Ok(vec![words])
}

/// When the first decode hears nothing at all, which the int8 model does on
/// some recordings that start after a pause, the re-decoding that normally
/// waits for the refinement runs now: otherwise there is no transcript to
/// refine.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn recover_empty_first_pass(
    samples: &[f32],
    model_dir: &str,
    options: &VerbatimOptions,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    let stop = AtomicBool::new(false);
    let mut words = Vec::new();
    let spans = unheard_speech_spans(samples, &words, &stop);
    if spans.is_empty() {
        return Ok(vec![words]);
    }
    let model = cached_parakeet(model_dir)?;
    let mut parakeet = model
        .lock()
        .map_err(|e| format!("Failed to lock Parakeet model: {e}"))?;
    recover_unheard_spans(
        samples,
        &mut words,
        &mut parakeet,
        &spans,
        options.parakeet_subword_words,
        &stop,
    );
    Ok(vec![words])
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn recover_empty_first_pass(
    _samples: &[f32],
    _model_dir: &str,
    _options: &VerbatimOptions,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    Ok(Vec::new())
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
struct UnheardSpan {
    span: (f64, f64),
    range: Range<usize>,
    voiced: f64,
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn unheard_speech_spans(
    samples: &[f32],
    words: &[CaptionWord],
    stop: &AtomicBool,
) -> Vec<UnheardSpan> {
    let rate = WHISPER_SAMPLE_RATE as usize;
    let loudness = verbatim::Loudness::new(samples, WHISPER_SAMPLE_RATE);
    let mut spans = Vec::new();
    for span in verbatim::uncovered_speech(words, &loudness) {
        if stop.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let first = ((span.0 * rate as f64) as usize).min(samples.len());
        let last = ((span.1 * rate as f64) as usize).min(samples.len());
        if last <= first {
            continue;
        }
        let Some(voiced) = verbatim::span_voicing(samples, WHISPER_SAMPLE_RATE, span) else {
            continue;
        };
        spans.push(UnheardSpan {
            span,
            range: first..last,
            voiced,
        });
    }
    spans
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn recover_unheard_spans_with(
    samples: &[f32],
    words: &mut Vec<CaptionWord>,
    spans: &[UnheardSpan],
    stop: &AtomicBool,
    mut decode_chunk: impl FnMut(Range<usize>) -> Result<Vec<CaptionWord>, String>,
) {
    let rate = WHISPER_SAMPLE_RATE as usize;
    let before = words.len();
    for unheard in spans {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let mut found = Vec::new();
        for part in parakeet_chunk_ranges(&samples[unheard.range.clone()], rate) {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            match decode_chunk(unheard.range.start + part.start..unheard.range.start + part.end) {
                Ok(part_words) => found.extend(part_words),
                Err(error) => tracing::warn!("Re-decoding unheard speech failed: {error}"),
            }
        }
        verbatim::insert_recovered(words, found, unheard.span, unheard.voiced);
    }
    tracing::info!(
        "Recovered {} words from unheard speech",
        words.len().saturating_sub(before)
    );
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn recover_unheard_spans(
    samples: &[f32],
    words: &mut Vec<CaptionWord>,
    parakeet: &mut ParakeetTDT,
    spans: &[UnheardSpan],
    subwords: bool,
    stop: &AtomicBool,
) {
    let rate = WHISPER_SAMPLE_RATE as usize;
    recover_unheard_spans_with(samples, words, spans, stop, |range| {
        decode_parakeet(parakeet, samples, range, rate / 2, subwords)
    });
}

/// The int8 Parakeet model can stop emitting after a pause and lose the rest
/// of a chunk. Sound no word covers is decoded again on its own, in bounded
/// chunks; a failed span keeps the words already heard.
#[cfg(all(test, not(all(target_os = "macos", target_arch = "x86_64"))))]
fn recover_unheard_speech(
    samples: &[f32],
    words: &mut Vec<CaptionWord>,
    parakeet: &mut ParakeetTDT,
    subwords: bool,
    stop: &AtomicBool,
) {
    let spans = unheard_speech_spans(samples, words, stop);
    if spans.is_empty() {
        return;
    }
    recover_unheard_spans(samples, words, parakeet, &spans, subwords, stop);
}

#[cfg(test)]
fn caption_segments_from_tokens(
    tokens: impl IntoIterator<Item = CaptionWord>,
) -> Vec<CaptionSegment> {
    caption_segments_from_groups(vec![tokens.into_iter().collect()], "auto")
}

/// Each group (a Whisper segment, or everything Parakeet heard) is
/// normalized and chunked on its own, so a caption never spans two groups.
fn caption_segments_from_groups(
    groups: Vec<Vec<CaptionWord>>,
    language: &str,
) -> Vec<CaptionSegment> {
    let single = groups.len() == 1;
    let groups: Vec<Vec<CaptionWord>> = groups
        .into_iter()
        .map(|group| {
            normalize_caption_words(
                group
                    .into_iter()
                    .filter(|token| !token.text.trim().is_empty())
                    .collect(),
            )
        })
        .collect();
    let english = transcript_is_english(language, groups.iter().flatten());
    let mut segments = Vec::new();
    for (group_index, words) in groups.into_iter().enumerate() {
        let chunks = if english {
            caption_word_chunks_skipping_fillers(&words)
        } else {
            caption_word_chunks(&words)
        };
        for (chunk_idx, chunk) in chunks.into_iter().enumerate() {
            segments.push(CaptionSegment {
                id: if single {
                    format!("segment-{chunk_idx}")
                } else {
                    format!("segment-{group_index}-{chunk_idx}")
                },
                start: chunk.first().map_or(0.0, |word| word.start),
                end: chunk.last().map_or(0.0, |word| word.end),
                text: caption_text_from_words(chunk),
                words: chunk.to_vec(),
                recording_clip: None,
            });
        }
    }
    segments
}

#[cfg(test)]
fn finish_words(
    groups: Vec<Vec<CaptionWord>>,
    samples: &[f32],
    options: &VerbatimOptions,
    aligner: Option<&mut dyn align::Emissions>,
) -> Vec<Vec<CaptionWord>> {
    finish_words_tuned(
        groups,
        samples,
        options,
        aligner,
        &TUNING,
        &AtomicBool::new(false),
    )
}

#[derive(Debug, Clone, Copy)]
struct Tuning {
    snap: verbatim::SnapSettings,
}

const TUNING: Tuning = Tuning {
    snap: verbatim::SNAP,
};

fn finish_words_tuned(
    groups: Vec<Vec<CaptionWord>>,
    samples: &[f32],
    options: &VerbatimOptions,
    aligner: Option<&mut dyn align::Emissions>,
    tuning: &Tuning,
    stop: &AtomicBool,
) -> Vec<Vec<CaptionWord>> {
    let groups: Vec<Vec<CaptionWord>> = groups
        .into_iter()
        .map(|group| {
            normalize_caption_words(
                group
                    .into_iter()
                    .filter(|token| !token.text.trim().is_empty())
                    .collect(),
            )
        })
        .filter(|group| !group.is_empty())
        .collect();
    let groups: Vec<Vec<CaptionWord>> = if options.split_stutters {
        groups.into_iter().map(verbatim::split_stutters).collect()
    } else {
        groups
    };
    let lengths: Vec<usize> = groups.iter().map(Vec::len).collect();
    let mut words: Vec<CaptionWord> = groups.into_iter().flatten().collect();
    if let Some(acoustic) = aligner.filter(|_| options.align_words)
        && let Err(error) = align::align(&mut words, samples, WHISPER_SAMPLE_RATE, acoustic, stop)
        && error != align::STOPPED
    {
        tracing::warn!("Word alignment failed, keeping engine timings: {error}");
    }
    if options.snap_to_pauses {
        let loudness = verbatim::Loudness::with_thresholds(
            samples,
            WHISPER_SAMPLE_RATE,
            tuning.snap.above_floor_db,
            tuning.snap.below_peak_db,
        );
        verbatim::snap_to_pauses(&mut words, &loudness, tuning.snap);
    }
    if options.snap_to_pauses || options.align_words {
        align::keep_order(&mut words);
    }
    let mut words = words.into_iter();
    lengths
        .into_iter()
        .map(|length| words.by_ref().take(length).collect())
        .collect()
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn process_with_parakeet(
    _samples: &[f32],
    _model_dir: &str,
    _options: &VerbatimOptions,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    Err(PARAKEET_UNSUPPORTED_MESSAGE.to_string())
}

// ---------------------------------------------------------------------------
// Transcribe entry point
// ---------------------------------------------------------------------------

#[cfg(test)]
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TranscriptionAudioOffset {
    concatenated_start: f64,
    source_start: f64,
    length: f64,
}

fn restore_source_timestamps(
    segments: Vec<CaptionSegment>,
    offsets: &[TranscriptionAudioOffset],
) -> Vec<CaptionSegment> {
    let map_times = |start: f32, end: f32| {
        let start = f64::from(start);
        let index = offsets
            .partition_point(|offset| offset.concatenated_start <= start)
            .checked_sub(1)?;
        let offset = &offsets[index];
        let local_start = start - offset.concatenated_start;
        if local_start >= offset.length {
            return None;
        }
        let local_end =
            (f64::from(end) - offset.concatenated_start).clamp(local_start, offset.length);
        Some((
            (offset.source_start + local_start) as f32,
            (offset.source_start + local_end) as f32,
        ))
    };
    segments
        .into_iter()
        .filter_map(|mut segment| {
            let word_count = segment.words.len();
            segment.words = segment
                .words
                .into_iter()
                .filter_map(|mut word| {
                    (word.start, word.end) = map_times(word.start, word.end)?;
                    Some(word)
                })
                .collect();
            if word_count != segment.words.len() {
                segment.text = caption_text_from_words(&segment.words);
            }
            (segment.start, segment.end) = match (segment.words.first(), segment.words.last()) {
                (Some(first), Some(last)) => (first.start, last.end),
                _ if word_count == 0 => map_times(segment.start, segment.end)?,
                _ => return None,
            };
            Some(segment)
        })
        .enumerate()
        .map(|(index, mut segment)| {
            segment.id = format!("segment-{index}");
            segment
        })
        .collect()
}

/// `transcribe_audio` (`captions.rs:1315-1439`), minus the Tauri command
/// plumbing. Blocking -- run it on the tokio blocking pool.
pub fn transcribe_blocking(
    project_path: &Path,
    model: &str,
    language: &str,
    timeline: Option<&TimelineConfiguration>,
    recording_durations: &[f64],
) -> Result<Transcript, String> {
    let mut model = transcription_model(model, language, model_available)?;
    let model_file = model_path(model);
    if !project_path.exists() {
        return Err(format!(
            "Video file not found at path: {}",
            project_path.display()
        ));
    }
    if !model_available(model) {
        return Err(format!(
            "Model file not found at path: {}",
            model_file.display()
        ));
    }

    let _guard = lock_transcription_worker_slot();
    let result = transcribe_project_first_pass(
        project_path,
        &mut model,
        &model_file,
        language,
        timeline,
        recording_durations,
    );
    if model == NANO_MODEL {
        if LIVE_MEETINGS.load(Ordering::Acquire) == 0 {
            nano::release();
        }
    } else if is_parakeet_model(model) {
        schedule_parakeet_release();
    } else {
        release_whisper_context_after_transcription();
    }
    Ok(Transcript {
        segments: result?,
        refinement: RefinementRequest::new(
            model,
            language,
            &cap_project::transcription_source_ranges(timeline, recording_durations),
        ),
    })
}

fn transcribe_project_first_pass(
    project_path: &Path,
    model: &mut &str,
    model_file: &Path,
    language: &str,
    timeline: Option<&TimelineConfiguration>,
    recording_durations: &[f64],
) -> Result<Vec<CaptionSegment>, String> {
    let ranges = cap_project::transcription_source_ranges(timeline, recording_durations);
    let audio = extract_transcription_samples(
        project_path,
        &ranges,
        recording_durations,
        &AtomicBool::new(false),
    )?;
    let options = VerbatimOptions::default().first_pass();
    let groups = decode_first_pass(
        model,
        model_file,
        language,
        &audio.samples,
        &options,
        None,
        None,
    )?;
    let mut groups = finish_words_tuned(
        groups,
        &audio.samples,
        &options,
        None,
        &TUNING,
        &AtomicBool::new(false),
    );
    spell_caption_groups(&caption_corrector(), &mut groups);
    let segments = restore_source_timestamps(
        caption_segments_from_groups(groups, language),
        &audio.offsets,
    );
    if segments.is_empty() {
        return Err(NO_SPEECH.to_string());
    }
    store_recent_transcription_audio(project_path, &ranges, recording_durations, audio);
    Ok(segments)
}

/// The words the user added to the dictionary. Cap's own entries are for
/// Notes transcripts only, so with none added captions are exactly what the
/// engine heard.
pub(crate) fn caption_corrector() -> cap_meetings::dictionary::Corrector {
    caption_corrector_in(&crate::meetings::persist::meetings_dir())
}

/// `caption_corrector` with the meetings settings read from `dir`.
fn caption_corrector_in(dir: &Path) -> cap_meetings::dictionary::Corrector {
    cap_meetings::dictionary::Corrector::new(&crate::meetings::persist::caption_entries(dir))
}

/// Spell caption words with the dictionary. Words keep their own times
/// unless a fix changes how many there are; an empty dictionary does
/// nothing at all.
pub(crate) fn spell_caption_groups(
    corrector: &cap_meetings::dictionary::Corrector,
    groups: &mut [Vec<CaptionWord>],
) {
    if corrector.is_empty() {
        return;
    }
    let ms = |w: &CaptionWord| {
        (
            (f64::from(w.start.max(0.0)) * 1000.0).round() as u64,
            (f64::from(w.end.max(0.0)) * 1000.0).round() as u64,
        )
    };
    for group in groups {
        corrector.apply_timed(
            group,
            |w| w.text.as_str(),
            |w, text, start, end| {
                let (same_start, same_end) = ms(w);
                CaptionWord {
                    text,
                    start: if start == same_start {
                        w.start
                    } else {
                        start as f32 / 1000.0
                    },
                    end: if end == same_end {
                        w.end
                    } else {
                        end as f32 / 1000.0
                    },
                }
            },
            ms,
        );
    }
}

fn decode_first_pass(
    model: &mut &str,
    file: &Path,
    language: &str,
    samples: &[f32],
    options: &VerbatimOptions,
    live_hints: Option<&[String]>,
    retry: Option<MeetingRetry>,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    let fallback_file;
    let path = if *model == NANO_MODEL {
        match nano::process(samples, language, retry) {
            Ok(groups) => return Ok(groups),
            Err(error) => {
                let parakeet = supports_parakeet()
                    && !error.starts_with(cap_nano_metal::UNSUPPORTED_TIMING_LANGUAGE);
                let Some(fallback) = nano_fallback(language, parakeet, model_available) else {
                    return Err(error);
                };
                tracing::warn!(%error, fallback, "Cohere Nano failed, retrying the same audio locally");
                if live_hints.is_none() && LIVE_MEETINGS.load(Ordering::Acquire) == 0 {
                    nano::release();
                }
                *model = fallback;
                fallback_file = model_path(fallback);
                &fallback_file
            }
        }
    } else {
        file
    };
    if is_parakeet_model(model) {
        if live_hints.is_some() {
            keep_parakeet_loaded();
        }
        let dir = path.to_string_lossy();
        let groups = process_with_parakeet(samples, &dir, options)?;
        if live_hints.is_none() && groups.iter().all(Vec::is_empty) {
            return recover_empty_first_pass(samples, &dir, options);
        }
        return Ok(groups);
    }
    let hints = live_hints.map_or_else(
        || std::borrow::Cow::Owned(transcription_hints()),
        std::borrow::Cow::Borrowed,
    );
    let context = get_whisper_context(&path.to_string_lossy())?;
    process_with_whisper(samples, context, language, &hints, options)
}

pub(crate) fn transcribe_samples_blocking(
    model: &str,
    language: &str,
    samples: &[f32],
    hints: &[String],
) -> Result<Vec<CaptionWord>, String> {
    transcribe_meeting_samples(model, language, samples, hints, None)
}

#[derive(Clone, Copy)]
pub(crate) struct MeetingRetry {
    pub language: &'static str,
    pub system: bool,
}

pub(crate) fn review_meeting_audio(samples: &[f32], language: &str) -> Option<Vec<CaptionWord>> {
    let _guard = TRANSCRIPTION_LOCK.try_lock().ok()?;
    nano::review(samples, language)
}

pub(crate) fn transcribe_meeting_samples(
    model: &str,
    language: &str,
    samples: &[f32],
    hints: &[String],
    retry: Option<MeetingRetry>,
) -> Result<Vec<CaptionWord>, String> {
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let mut model = transcription_model(model, language, model_available)?;
    if !model_available(model) {
        return Err(format!("The {model} transcription model is not downloaded"));
    }
    let model_file = model_path(model);
    let options = VerbatimOptions {
        whisper_filler_prompt: false,
        ..VerbatimOptions::default()
    }
    .first_pass();

    let _guard = lock_transcription_worker_slot();
    let groups = decode_first_pass(
        &mut model,
        &model_file,
        language,
        samples,
        &options,
        Some(hints),
        retry,
    )?;
    Ok(finish_words_tuned(
        groups,
        samples,
        &options,
        None,
        &TUNING,
        &AtomicBool::new(false),
    )
    .into_iter()
    .flatten()
    .collect())
}

pub(crate) fn preload_live_model(model: &str, language: &str) {
    let Ok(resolved) = transcription_model(model, language, model_available) else {
        return;
    };
    if !model_available(resolved) {
        return;
    }
    let _guard = lock_transcription_worker_slot();
    let started = std::time::Instant::now();
    let result = if resolved == NANO_MODEL {
        nano::preload().or_else(|error| {
            let Some(fallback) = nano_fallback(language, supports_parakeet(), model_available)
                .filter(|m| is_parakeet_model(m))
            else {
                return Err(error);
            };
            tracing::warn!(%error, fallback, "Cohere Nano failed to preload");
            keep_parakeet_loaded();
            preload_parakeet(&model_path(fallback).to_string_lossy())
        })
    } else if is_parakeet_model(resolved) {
        keep_parakeet_loaded();
        preload_parakeet(&model_path(resolved).to_string_lossy())
    } else {
        return;
    };
    match result {
        Ok(()) => tracing::info!(
            ms = started.elapsed().as_millis() as u64,
            "Local transcription model ready for the meeting"
        ),
        Err(error) => {
            tracing::warn!(%error, "could not load transcription model before the meeting")
        }
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn preload_parakeet(model_dir: &str) -> Result<(), String> {
    cached_parakeet(model_dir).map(|_| ())
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn preload_parakeet(_model_dir: &str) -> Result<(), String> {
    Ok(())
}

pub(crate) fn release_live_models() {
    {
        let _guard = lock_transcription_worker_slot();
        clear_recent_transcription_audio();
        release_whisper_context_after_transcription();
        release_parakeet_now();
        nano::release();
    }
    return_freed_memory();
}

/// Meeting engines running now: the last one to drain lets the live model go
/// before its after-Stop speaker pass starts.
static LIVE_MEETINGS: AtomicUsize = AtomicUsize::new(0);

/// One running meeting engine, counted until it drains or goes away.
pub(crate) struct LiveMeeting {
    counted: bool,
}

impl LiveMeeting {
    pub(crate) fn start() -> Self {
        LIVE_MEETINGS.fetch_add(1, Ordering::AcqRel);
        Self { counted: true }
    }

    /// This meeting no longer needs the live model; true when it was the
    /// last one running.
    pub(crate) fn finish(&mut self) -> bool {
        std::mem::replace(&mut self.counted, false)
            && LIVE_MEETINGS.fetch_sub(1, Ordering::AcqRel) == 1
    }
}

impl Drop for LiveMeeting {
    fn drop(&mut self) {
        if self.counted {
            LIVE_MEETINGS.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// `release_live_models` without waiting: nothing happens while another
/// transcription holds the slot (the release after the drain still runs).
pub(crate) fn release_live_models_if_idle() -> bool {
    let guard = match TRANSCRIPTION_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return false,
    };
    release_whisper_context_after_transcription();
    release_parakeet_now();
    nano::release();
    clear_recent_transcription_audio();
    drop(guard);
    return_freed_memory();
    true
}

/// Hands memory the allocator still holds after a model is dropped back to
/// the system. On Linux glibc keeps freed memory in its per-thread arenas (a
/// few hundred MB once the meeting models are gone) until it is trimmed.
pub(crate) fn return_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only walks the allocator's own free lists.
    unsafe {
        libc::malloc_trim(0);
    }
}

// A live meeting transcribes a segment every few seconds; scheduling the idle
// release per call parked one sleeping thread per segment for a minute. The
// meeting instead cancels any pending release while it runs and schedules a
// single one from `release_live_models` when it ends.
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn keep_parakeet_loaded() {
    PARAKEET_LAST_USE.fetch_add(1, Ordering::AcqRel);
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn keep_parakeet_loaded() {}

/// The first pass's captions, shown at once, and what refines them.
pub struct Transcript {
    pub segments: Vec<CaptionSegment>,
    pub refinement: RefinementRequest,
}

struct PreparedTranscriptionAudio {
    samples: Vec<f32>,
    offsets: Vec<TranscriptionAudioOffset>,
    audio_stamps: Option<Vec<(PathBuf, FileStamp)>>,
}

struct NormalizedProjectAudio {
    samples_48k: Vec<f32>,
    offsets: Vec<TranscriptionAudioOffset>,
    audio_stamps: Option<Vec<(PathBuf, FileStamp)>>,
}

#[derive(Clone, PartialEq, Eq)]
struct RecentAudioKey {
    project_path: PathBuf,
    ranges: Vec<(u64, u64)>,
    recording_durations: Vec<u64>,
}

impl RecentAudioKey {
    fn new(project_path: &Path, ranges: &[Range<f64>], recording_durations: &[f64]) -> Self {
        let bits = |value: f64| {
            if value == 0.0 {
                0.0_f64.to_bits()
            } else {
                value.to_bits()
            }
        };
        Self {
            project_path: project_path.to_path_buf(),
            ranges: ranges
                .iter()
                .map(|range| (bits(range.start), bits(range.end)))
                .collect(),
            recording_durations: recording_durations.iter().copied().map(bits).collect(),
        }
    }
}

struct RecentTranscriptionAudio {
    key: RecentAudioKey,
    audio: PreparedTranscriptionAudio,
}

const RECENT_AUDIO_IDLE_RELEASE: Duration = Duration::from_secs(30);
const RECENT_AUDIO_MAX_SAMPLES: usize = 4 * 3600 * WHISPER_SAMPLE_RATE as usize;

static RECENT_TRANSCRIPTION_AUDIO: LazyLock<Mutex<Option<RecentTranscriptionAudio>>> =
    LazyLock::new(|| Mutex::new(None));
static RECENT_AUDIO_GENERATION: AtomicU64 = AtomicU64::new(0);

fn clear_recent_transcription_audio() {
    RECENT_AUDIO_GENERATION.fetch_add(1, Ordering::AcqRel);
    let evicted = RECENT_TRANSCRIPTION_AUDIO
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    drop(evicted);
}

fn clear_recent_transcription_audio_for(project_path: &Path) {
    let evicted = {
        let mut guard = RECENT_TRANSCRIPTION_AUDIO
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard
            .as_ref()
            .is_some_and(|cached| cached.key.project_path == project_path)
        {
            RECENT_AUDIO_GENERATION.fetch_add(1, Ordering::AcqRel);
            guard.take()
        } else {
            None
        }
    };
    drop(evicted);
}

fn schedule_recent_audio_release(
    delay: Duration,
) -> std::io::Result<std::thread::JoinHandle<bool>> {
    let generation = RECENT_AUDIO_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::Builder::new()
        .name("transcription-audio-release".into())
        .spawn(move || {
            std::thread::sleep(delay);
            let evicted = {
                let mut guard = RECENT_TRANSCRIPTION_AUDIO
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if RECENT_AUDIO_GENERATION.load(Ordering::Acquire) != generation {
                    return false;
                }
                guard.take()
            };
            let was_cached = evicted.is_some();
            drop(evicted);
            if was_cached {
                return_freed_memory();
            }
            was_cached
        })
}

fn store_recent_transcription_audio(
    project_path: &Path,
    ranges: &[Range<f64>],
    recording_durations: &[f64],
    audio: PreparedTranscriptionAudio,
) {
    if audio.samples.len() > RECENT_AUDIO_MAX_SAMPLES || audio.audio_stamps.is_none() {
        clear_recent_transcription_audio_for(project_path);
        return;
    }
    let key = RecentAudioKey::new(project_path, ranges, recording_durations);
    let replaced = {
        let mut guard = RECENT_TRANSCRIPTION_AUDIO
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.replace(RecentTranscriptionAudio { key, audio })
    };
    drop(replaced);
    if let Err(error) = schedule_recent_audio_release(RECENT_AUDIO_IDLE_RELEASE) {
        tracing::warn!("Failed to schedule transcription audio release: {error}");
    }
}

fn take_recent_transcription_audio(
    project_path: &Path,
    ranges: &[Range<f64>],
    recording_durations: &[f64],
) -> Option<PreparedTranscriptionAudio> {
    let key = RecentAudioKey::new(project_path, ranges, recording_durations);
    let candidate = {
        let mut guard = RECENT_TRANSCRIPTION_AUDIO
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.as_ref().is_some_and(|cached| cached.key == key) {
            RECENT_AUDIO_GENERATION.fetch_add(1, Ordering::AcqRel);
            guard.take()
        } else {
            None
        }
    }?;
    let stamps = candidate.audio.audio_stamps.as_ref()?;
    let unchanged = stamps
        .iter()
        .all(|(path, expected)| FileStamp::read_regular(path) == Some(*expected));
    unchanged.then_some(candidate.audio)
}

fn extract_normalized_48k_audio(
    project_path: &Path,
    ranges: &[Range<f64>],
    recording_durations: &[f64],
    stop: &AtomicBool,
    collect_stamps: bool,
) -> Result<NormalizedProjectAudio, String> {
    ffmpeg::init().map_err(|e| format!("Failed to initialise ffmpeg: {e}"))?;
    let meta = RecordingMeta::load_for_project(project_path)
        .map_err(|e| format!("Failed to read recording metadata: {e}"))?;
    let Some(studio) = meta.studio_meta() else {
        return Err("Only studio recordings can be transcribed".to_string());
    };
    studio.ensure_ordinary_media_access(&meta.project_path)?;
    let mut samples = Vec::new();
    let mut offsets = Vec::new();
    let mut audio_stamps = collect_stamps.then(Vec::new);
    for range in ranges.iter().cloned() {
        if stop.load(Ordering::Relaxed) {
            return Err("Audio extraction stopped".to_string());
        }
        let start = samples.len();
        if !extract_project_audio(
            &meta,
            studio,
            recording_durations,
            range.clone(),
            &mut samples,
            collect_stamps.then_some(&mut audio_stamps),
        )? {
            continue;
        }
        offsets.push(TranscriptionAudioOffset {
            concatenated_start: start as f64 / f64::from(DECODE_SAMPLE_RATE),
            source_start: range.start,
            length: (samples.len() - start) as f64 / f64::from(DECODE_SAMPLE_RATE),
        });
    }
    if offsets.is_empty() {
        return Err("No audio sources found in the selected timeline".to_string());
    }
    let gain = normalize_audio_for_transcription(&mut samples);
    if (gain - 1.0).abs() > 0.01 {
        tracing::info!("Applied transcription audio gain: {gain:.2}x");
    }
    Ok(NormalizedProjectAudio {
        samples_48k: samples,
        offsets,
        audio_stamps,
    })
}

fn extract_transcription_samples(
    project_path: &Path,
    ranges: &[Range<f64>],
    recording_durations: &[f64],
    stop: &AtomicBool,
) -> Result<PreparedTranscriptionAudio, String> {
    let extracted =
        extract_normalized_48k_audio(project_path, ranges, recording_durations, stop, true)?;
    let samples = resample_48k_to_16k_mono(&extracted.samples_48k)?;
    Ok(PreparedTranscriptionAudio {
        samples,
        offsets: extracted.offsets,
        audio_stamps: extracted.audio_stamps,
    })
}

fn take_or_extract_transcription_samples(
    project_path: &Path,
    ranges: &[Range<f64>],
    recording_durations: &[f64],
    stop: &AtomicBool,
) -> Result<PreparedTranscriptionAudio, String> {
    if let Some(audio) = take_recent_transcription_audio(project_path, ranges, recording_durations)
    {
        tracing::debug!("Reusing in-memory 16 kHz transcription audio for refinement");
        return Ok(audio);
    }
    extract_transcription_samples(project_path, ranges, recording_durations, stop)
}

/// Extracts `ranges` of the project's audio, as one 16 kHz mono WAV, and runs
/// `engine` on it with where each range landed.
#[cfg(test)]
fn with_transcription_audio<T>(
    project_path: &Path,
    ranges: &[Range<f64>],
    recording_durations: &[f64],
    stop: &AtomicBool,
    engine: impl FnOnce(&Path, &[TranscriptionAudioOffset]) -> Result<T, String>,
) -> Result<T, String> {
    let extracted =
        extract_normalized_48k_audio(project_path, ranges, recording_durations, stop, false)?;
    let temp_dir = std::env::temp_dir().join(format!(
        "cap-gpui-transcription-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&temp_dir)
        .map_err(|e| format!("Failed to create temporary directory: {e}"))?;
    let audio_path = temp_dir.join("audio.wav");

    let result = (|| {
        write_wav_16k_mono(&extracted.samples_48k, &audio_path)?;
        drop(extracted.samples_48k);
        engine(&audio_path, &extracted.offsets)
    })();

    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

pub const NO_SPEECH: &str = "No speech detected in the audio";

/// [`with_transcription_audio`] over the timeline's ranges, with `engine`'s
/// segments moved back to source time.
#[cfg(test)]
fn transcribe_project_with(
    project_path: &Path,
    timeline: Option<&TimelineConfiguration>,
    recording_durations: &[f64],
    engine: impl FnOnce(&Path) -> Result<Vec<CaptionSegment>, String>,
) -> Result<Vec<CaptionSegment>, String> {
    let ranges = cap_project::transcription_source_ranges(timeline, recording_durations);
    let segments = with_transcription_audio(
        project_path,
        &ranges,
        recording_durations,
        &AtomicBool::new(false),
        |path, offsets| Ok(restore_source_timestamps(engine(path)?, offsets)),
    )?;
    if segments.is_empty() {
        return Err(NO_SPEECH.to_string());
    }
    Ok(segments)
}

// ---------------------------------------------------------------------------
// Caption words & chunking
// ---------------------------------------------------------------------------

use cap_project::caption_words::{
    MAX_CAPTION_WORD_DURATION, caption_text_from_words, caption_word_chunks,
    caption_word_chunks_skipping_fillers, normalize_caption_words,
};

// ---------------------------------------------------------------------------
// Track derivation -- deriveCaptionTrackSegments, in Rust
// ---------------------------------------------------------------------------

pub fn source_caption_id(track_id: &str) -> &str {
    cap_project::source_caption_id(track_id)
}

struct SourceToEditedMapping {
    source_start: f64,
    source_end: f64,
    edited_start: f64,
    timescale: f64,
}

/// `buildSourceToEditedMappings` (`captions.ts:98-128`), with the recording
/// offsets built from `editorInstance.recordings.segments[].display.duration`
/// -- here the pre-flight's `clip_display_durations`.
fn build_source_to_edited_mappings(
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<SourceToEditedMapping> {
    let mut recording_offsets = Vec::with_capacity(recording_durations.len());
    let mut cumulative = 0.0;
    for duration in recording_durations {
        recording_offsets.push(cumulative);
        cumulative += duration;
    }

    let edited_offsets = clip_timeline_offsets(timeline);

    timeline
        .segments
        .iter()
        .zip(edited_offsets)
        .map(|(segment, edited_start)| {
            let recording_offset = recording_offsets
                .get(segment.recording_clip as usize)
                .copied()
                .unwrap_or(0.0);
            SourceToEditedMapping {
                source_start: recording_offset + segment.start,
                source_end: recording_offset + segment.end,
                edited_start,
                timescale: segment.timescale,
            }
        })
        .collect()
}

pub fn derive_caption_track_segments(
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<CaptionTrackSegment> {
    cap_project::derive_caption_track_segments(source_segments, timeline, recording_durations)
}

/// `heldTimeBefore` (`timeline-holds.ts:45-50`): how much hold-extended
/// output time has passed before `time`.
fn held_time_before(holds: &[(f64, f64)], time: f64) -> f64 {
    holds
        .iter()
        .map(|(start, end)| (time.min(*end) - start).max(0.))
        .sum()
}

/// `mapEditedTimeToSource` (`captions.ts:428-467`) in its `"outgoing"`
/// preference -- the mode the caption override panel uses. The `"incoming"`
/// arm serves only the legacy non-source-timed inversion, which this build
/// never produces.
///
/// `recording_clip` is the clip a caption is tied to
/// (`CaptionSegment::recording_clip`): where its clip overlaps another, as in
/// a crossfade, the time maps through that clip, the only one it shows in.
/// A clip trimmed past its media end (a held tail) counts toward
/// `source_range` only up to that end: past it the source clock is the next
/// clip's, as in caption projection.
/// Returns the source time and the recording clip it was mapped through.
pub fn map_edited_time_to_source(
    edited_time: f64,
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    source_range: Option<(f64, f64)>,
    recording_clip: Option<u32>,
) -> Option<(f64, u32)> {
    map_edited_time_to_piece(
        edited_time,
        timeline,
        recording_durations,
        source_range,
        recording_clip,
    )
    .map(|(time, piece)| (time, timeline.segments[piece].recording_clip))
}

/// Where recording clip `clip`'s media ends on the shared source clock, when
/// another clip follows it there (past it the clock is that clip's).
fn media_end_before_next_clip(clip: u32, recording_durations: &[f64]) -> Option<f64> {
    let clip = clip as usize;
    (clip + 1 < recording_durations.len()).then(|| recording_durations[..=clip].iter().sum::<f64>())
}

/// [`map_edited_time_to_source`], returning the index of the timeline
/// segment the time was mapped through instead of its recording clip.
fn map_edited_time_to_piece(
    edited_time: f64,
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    source_range: Option<(f64, f64)>,
    recording_clip: Option<u32>,
) -> Option<(f64, usize)> {
    let edited_time = edited_time - held_time_before(&timeline.hold_windows(), edited_time);
    let media_end = |clip: u32| media_end_before_next_clip(clip, recording_durations);
    // Best first: a piece of the tied clip overlapping `source_range`, any
    // piece of the tied clip (a clip can be cut into pieces that overlap in
    // a crossfade), any piece overlapping `source_range`, then any piece.
    let mut best: Option<(u8, (f64, usize))> = None;
    for (piece, (mapping, segment)) in
        build_source_to_edited_mappings(timeline, recording_durations)
            .into_iter()
            .zip(&timeline.segments)
            .enumerate()
    {
        let edited_end =
            mapping.edited_start + (mapping.source_end - mapping.source_start) / mapping.timescale;
        if edited_time >= mapping.edited_start && edited_time <= edited_end {
            let hit = (
                mapping.source_start + (edited_time - mapping.edited_start) * mapping.timescale,
                piece,
            );
            let tied = recording_clip == Some(segment.recording_clip);
            // A tied caption lives in its clip's held tail; any other reaches
            // a clip only up to its media end.
            let reach_end = match media_end(segment.recording_clip) {
                Some(end) if !tied => mapping.source_end.min(end),
                _ => mapping.source_end,
            };
            let overlaps = source_range.is_some_and(|(range_start, range_end)| {
                range_start < reach_end && range_end > mapping.source_start
            });
            let rank = match (tied, overlaps) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            };
            if best.is_none_or(|(best_rank, _)| rank < best_rank) {
                best = Some((rank, hit));
            }
        }
    }
    best.map(|(_, hit)| hit)
}

/// `syncCaptionWordsWithText` (`captions.ts:593-632`): keep word timings when
/// only spellings changed, otherwise spread the tokens evenly.
pub fn sync_caption_words_with_text(
    text: &str,
    existing: &[CaptionWord],
    start: f64,
    end: f64,
) -> Vec<CaptionWord> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    if existing.len() == tokens.len() {
        return existing
            .iter()
            .zip(&tokens)
            .map(|(word, token)| CaptionWord {
                text: (*token).to_string(),
                start: word.start,
                end: word.end,
            })
            .collect();
    }
    let duration = (end - start).max(0.);
    let step = duration / tokens.len() as f64;
    tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let word_start = start + step * index as f64;
            let word_end = if index == tokens.len() - 1 {
                end
            } else {
                start + step * (index + 1) as f64
            };
            CaptionWord {
                text: (*token).to_string(),
                start: word_start as f32,
                end: word_end as f32,
            }
        })
        .collect()
}

/// `effective_to_output` / `effective_to_output_end` in caption projection:
/// where gapless time `effective` lands in output time once fullscreen text
/// holds are put back, as a range's start (`at_end` false) or its end.
fn effective_to_output(holds: &[(f64, f64)], effective: f64, at_end: bool) -> f64 {
    let mut output = effective;
    for (start, end) in holds {
        if output > *start || (!at_end && output == *start) {
            output += end - start;
        } else {
            break;
        }
    }
    output
}

/// Shortest output length, in seconds, a tied caption is clamped to; less
/// and the edit leaves its timing where it was.
pub const MIN_TIED_CAPTION_SECS: f64 = 1e-3;

fn f32_at_or_after(time: f64) -> f32 {
    let rounded = time as f32;
    if f64::from(rounded) < time {
        rounded.next_up()
    } else {
        rounded
    }
}

fn f32_at_or_before(time: f64) -> f32 {
    let rounded = time as f32;
    if f64::from(rounded) > time {
        rounded.next_down()
    } else {
        rounded
    }
}

/// The timeline piece caption track item `item_id` is drawn through, and
/// that piece's output range, when `caption` is tied to a clip. Projection
/// draws a tied caption through each piece of its clip its text or words
/// overlap, in timeline order, and names the n-th item `<id>::edl<n>` (no
/// suffix when there is one), so the id says which piece it is. A tied caption
/// reads only its own clip, so it stays inside this piece: a resize or move
/// stops at its edges instead of reaching another clip.
fn tied_caption_piece(
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    caption: &CaptionSegment,
    item_id: &str,
) -> Option<((f64, f64), usize)> {
    let clip = caption.recording_clip?;
    let nth = item_id
        .rsplit_once("::edl")
        .and_then(|(_, index)| index.parse::<usize>().ok())
        .unwrap_or(0);
    let mappings = build_source_to_edited_mappings(timeline, recording_durations);
    let (piece, mapping) = mappings
        .iter()
        .enumerate()
        .filter(|(piece, mapping)| {
            let overlaps = |start: f64, end: f64| {
                start.max(mapping.source_start) < end.min(mapping.source_end)
            };
            timeline.segments[*piece].recording_clip == clip
                && if caption.words.is_empty() {
                    overlaps(f64::from(caption.start), f64::from(caption.end))
                } else {
                    caption.words.iter().any(|word| {
                        let end = word.end.min(word.start + MAX_CAPTION_WORD_DURATION);
                        overlaps(f64::from(word.start), f64::from(end))
                    })
                }
        })
        .nth(nth)?;
    let holds = timeline.hold_windows();
    let edited_end =
        mapping.edited_start + (mapping.source_end - mapping.source_start) / mapping.timescale;
    Some((
        (
            effective_to_output(&holds, mapping.edited_start, false),
            effective_to_output(&holds, edited_end, true),
        ),
        piece,
    ))
}

/// The output range caption track item `index` may be dragged within: the
/// piece of its clip it is drawn through, when its caption is tied to a clip.
/// `None` for an untied caption, which may go anywhere.
pub fn tied_caption_window(
    project: &ProjectConfiguration,
    index: usize,
    recording_durations: &[f64],
) -> Option<(f64, f64)> {
    let timeline = project.timeline.as_ref()?;
    let item = timeline.caption_segments.get(index)?;
    let source_id = source_caption_id(&item.id);
    let caption = project
        .captions
        .as_ref()?
        .segments
        .iter()
        .find(|segment| segment.id == source_id)?;
    tied_caption_piece(timeline, recording_durations, caption, &item.id).map(|(window, _)| window)
}

/// `updateSelectedCaption`'s source write-through (`CaptionsTab.tsx:257-315`):
/// after a track segment's start/end/text was edited in output time, route
/// the timing and content back onto the source-time caption master so the
/// edit survives future clip changes. Style overrides stay on the track and
/// are carried across by source id when re-derived.
pub fn write_caption_edit_to_source(
    project: &mut ProjectConfiguration,
    index: usize,
    recording_durations: &[f64],
) {
    let Some(timeline) = project.timeline.as_ref() else {
        return;
    };
    let Some(track_segment) = timeline.caption_segments.get(index) else {
        return;
    };
    let track_id = track_segment.id.clone();
    let source_id = source_caption_id(&track_id).to_string();
    let (track_start, track_end, track_text) = (
        track_segment.start,
        track_segment.end,
        track_segment.text.clone(),
    );

    let Some(captions) = project.captions.as_mut() else {
        return;
    };
    let timeline = project
        .timeline
        .as_ref()
        .expect("timeline presence was just checked");
    let Some(source) = captions
        .segments
        .iter_mut()
        .find(|segment| segment.id == source_id)
    else {
        return;
    };

    if source.recording_clip.is_some() {
        // A tied caption stays on the piece of its clip this item is drawn
        // through and keeps its tie, so neither it nor its words ever show
        // over another clip. The editor stops a drag at the piece's edges;
        // anything past them is clamped.
        if let Some(((window_start, window_end), piece)) =
            tied_caption_piece(timeline, recording_durations, source, &track_id)
        {
            let (start, end) = (
                track_start.clamp(window_start, window_end),
                track_end.clamp(window_start, window_end),
            );
            let holds = timeline.hold_windows();
            let mapping = &build_source_to_edited_mappings(timeline, recording_durations)[piece];
            let to_source = |time: f64| {
                let effective = time - held_time_before(&holds, time);
                mapping.source_start + (effective - mapping.edited_start) * mapping.timescale
            };
            // Rounded to f32 inward, so it never crosses the piece's edge
            // and peeks out over the piece beyond.
            let (start, end) = (
                f32_at_or_after(to_source(start)),
                f32_at_or_before(to_source(end)),
            );
            // Clamped to nothing (dragged wholly past its piece), it stays.
            if f64::from(end - start) / mapping.timescale > MIN_TIED_CAPTION_SECS {
                (source.start, source.end) = (start, end);
            }
        }
    } else {
        let source_range = Some((f64::from(source.start), f64::from(source.end)));
        let map = |time| {
            map_edited_time_to_piece(time, timeline, recording_durations, source_range, None)
        };
        let (start, end) = (map(track_start), map(track_end));
        let clip_of = |piece: usize| timeline.segments[piece].recording_clip;
        // Moved across clips so its end maps onto an earlier source clock
        // (out of a held tail, or onto a clip placed before this one), it
        // would be saved reversed; it ends where its start's piece does.
        let end = match (start, end) {
            (Some((start, start_piece)), Some((end, end_piece)))
                if clip_of(start_piece) != clip_of(end_piece) && end <= start =>
            {
                build_source_to_edited_mappings(timeline, recording_durations)
                    .get(start_piece)
                    .map(|mapping| (mapping.source_end, start_piece))
            }
            _ => end,
        };
        if let Some((start, _)) = start {
            source.start = start as f32;
        }
        if let Some((end, piece)) = end {
            source.end = end as f32;
            // Over a clip's held tail (past its media end) the source clock
            // already belongs to the next clip, so the caption is tied to the
            // clip its end was mapped through.
            source.recording_clip = cap_project::held_tail_clip(
                clip_of(piece),
                f64::from(source.end),
                recording_durations,
            );
        }
    }
    source.text = track_text;
    if !is_manual_caption(source) {
        source.words = sync_caption_words_with_text(
            &source.text,
            &source.words,
            f64::from(source.start),
            f64::from(source.end),
        );
    }
}

/// [`write_caption_edit_to_source`] for an edit of a caption's text. On one
/// piece of a caption a cut split (`<id>::edl<n>`), only that piece's words
/// are rewritten, so the caption keeps its timing and the words its other
/// pieces show.
///
/// `base` is the source caption when the field edit began, so deleting a word
/// and typing it back leaves every word where it was.
pub fn write_caption_text_edit_to_source(
    project: &mut ProjectConfiguration,
    index: usize,
    recording_durations: &[f64],
    base: Option<&CaptionSegment>,
) {
    if !write_caption_piece_text(project, index, recording_durations, base) {
        if let Some(base) = base {
            take_base_timings(project, index, recording_durations, base);
        }
        write_caption_edit_to_source(project, index, recording_durations);
    }
}

/// Only while every word of `base` shows: a word a trim hides would lend its
/// time to a visible one.
fn take_base_timings(
    project: &mut ProjectConfiguration,
    index: usize,
    recording_durations: &[f64],
    base: &CaptionSegment,
) {
    let Some(timeline) = project.timeline.as_ref() else {
        return;
    };
    let Some(item) = timeline.caption_segments.get(index) else {
        return;
    };
    let all_shown =
        derive_caption_track_segments(std::slice::from_ref(base), timeline, recording_durations)
            .iter()
            .any(|shown| shown.id == base.id && shown.words.len() == base.words.len());
    if item.id != base.id
        || base.words.is_empty()
        || !all_shown
        || item.text.split_whitespace().count() != base.words.len()
    {
        return;
    }
    if let Some(source) = project.captions.as_mut().and_then(|captions| {
        captions
            .segments
            .iter_mut()
            .find(|segment| segment.id == base.id)
    }) {
        source.words.clone_from(&base.words);
    }
}

/// The split piece half of [`write_caption_text_edit_to_source`]: `false`
/// when the item is not one piece of a split caption drawn where the current
/// projection puts it.
fn write_caption_piece_text(
    project: &mut ProjectConfiguration,
    index: usize,
    recording_durations: &[f64],
    base: Option<&CaptionSegment>,
) -> bool {
    let (Some(timeline), Some(captions)) = (project.timeline.as_ref(), project.captions.as_mut())
    else {
        return false;
    };
    let Some(item) = timeline.caption_segments.get(index) else {
        return false;
    };
    let Some(nth) = item
        .id
        .rsplit_once("::edl")
        .and_then(|(_, nth)| nth.parse::<usize>().ok())
    else {
        return false;
    };
    let source_id = source_caption_id(&item.id);
    let Some(source) = captions
        .segments
        .iter_mut()
        .find(|segment| segment.id == source_id)
    else {
        return false;
    };
    let Some(piece) = cap_project::caption_pieces(source, timeline, recording_durations)
        .into_iter()
        .nth(nth)
    else {
        return false;
    };
    let Some(drawn) =
        derive_caption_track_segments(std::slice::from_ref(source), timeline, recording_durations)
            .into_iter()
            .find(|segment| {
                segment.id == item.id && segment.start == item.start && segment.end == item.end
            })
    else {
        return false;
    };
    let kept_text = if source.words.is_empty() {
        source.text = item.text.clone();
        None
    } else if item.text.split_whitespace().next().is_none() {
        // Cleared, the piece keeps its words, and shows them again, so the
        // editor, a save and an export agree.
        Some(drawn.text)
    } else {
        let base_words: Option<Vec<CaptionWord>> =
            base.filter(|base| base.id == source_id).and_then(|base| {
                let piece = cap_project::caption_pieces(base, timeline, recording_durations)
                    .into_iter()
                    .nth(nth)?;
                Some(
                    piece
                        .words
                        .iter()
                        .filter_map(|word| base.words.get(*word).cloned())
                        .collect(),
                )
            });
        replace_caption_piece_words(source, &piece, &item.text, base_words.as_deref());
        None
    };
    if let Some(text) = kept_text
        && let Some(item) = project
            .timeline
            .as_mut()
            .and_then(|timeline| timeline.caption_segments.get_mut(index))
    {
        item.text = text;
    }
    true
}

/// Puts `text` in place of the words `piece` shows. A new word count spreads
/// the words inside the piece, so every typed word shows where it was typed.
/// The caller never passes text with no words, so the piece never drops out
/// of the track mid-edit and moves the edit onto the next caption.
fn replace_caption_piece_words(
    source: &mut CaptionSegment,
    piece: &cap_project::CaptionPiece,
    text: &str,
    base_words: Option<&[CaptionWord]>,
) {
    let tokens = text.split_whitespace().count();
    if tokens == 0 {
        return;
    }
    let span = |words: &[CaptionWord]| {
        let (start, end) =
            words
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(start, end), word| {
                    (
                        start.min(f64::from(word.start)),
                        end.max(f64::from(
                            word.end.min(word.start + MAX_CAPTION_WORD_DURATION),
                        )),
                    )
                });
        let (start, end) = (
            f64::from(f32_at_or_after(start.max(piece.source_start))),
            f64::from(f32_at_or_before(end.min(piece.source_end))),
        );
        (!words.is_empty() && start < end).then_some((start, end))
    };
    let current: Vec<CaptionWord> = piece
        .words
        .iter()
        .filter_map(|index| source.words.get(*index).cloned())
        .collect();
    let in_piece = |word: &CaptionWord| {
        f64::from(word.start) < piece.source_end && f64::from(word.end) > piece.source_start
    };
    let from_base = base_words
        .filter(|words| words.len() == tokens && words.iter().all(in_piece))
        .and_then(|words| span(words).map(|range| (words.to_vec(), range)));
    let Some((old, (start, end))) =
        from_base.or_else(|| span(&current).map(|range| (current, range)))
    else {
        return;
    };
    let mut replacement = Some(sync_caption_words_with_text(text, &old, start, end));
    let words = std::mem::take(&mut source.words);
    for (index, word) in words.into_iter().enumerate() {
        if piece.words.binary_search(&index).is_err() {
            source.words.push(word);
        } else if let Some(replacement) = replacement.take() {
            source.words.extend(replacement);
        }
    }
    source.text = caption_text_from_words(&source.words);
}

/// A caption typed in by hand rather than transcribed: no word timings, and
/// the `caption-` id both this app and the 0.6.0 editor give one.
pub fn is_manual_caption(segment: &CaptionSegment) -> bool {
    segment.words.is_empty() && segment.id.starts_with(MANUAL_CAPTION_PREFIX)
}

pub const MANUAL_CAPTION_PREFIX: &str = "caption-";

/// `applyCaptionResultToProject` (`captions.ts:469-527`): set the captions
/// block (enabled, preserving existing style settings), mark it source-timed,
/// and re-derive the rendered track through the current edit list.
pub fn apply_caption_result(
    project: &mut ProjectConfiguration,
    segments: Vec<CaptionSegment>,
    language: &str,
    recording_durations: &[f64],
    recording_duration: f64,
) {
    let english =
        transcript_is_english(language, segments.iter().flat_map(|segment| &segment.words));
    let settings = CaptionSettings {
        enabled: true,
        filler_language: english.then(|| "en".to_string()),
        ..project
            .captions
            .as_ref()
            .map(|captions| captions.settings.clone())
            .unwrap_or_default()
    };

    if project.timeline.is_none() {
        project.timeline = Some(TimelineConfiguration {
            segments: vec![TimelineSegment {
                recording_clip: 0,
                timescale: 1.0,
                start: 0.0,
                end: recording_duration,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            }],
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            camera3d_segments: Vec::new(),
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
        });
    }
    let timeline = project
        .timeline
        .as_mut()
        .expect("timeline was just created");

    let mut segments = segments;
    if let Some(previous) = project
        .captions
        .as_ref()
        .filter(|captions| captions.source_timed)
    {
        segments.extend(
            previous
                .segments
                .iter()
                .filter(|segment| is_manual_caption(segment))
                .cloned(),
        );
        segments.sort_by(|a, b| a.start.total_cmp(&b.start));
    }

    timeline.caption_segments =
        derive_caption_track_segments(&segments, timeline, recording_durations);

    project.captions = Some(CaptionsData {
        segments,
        settings,
        source_timed: true,
    });
}

/// `getCaptionGenerationErrorMessage` (`captions.ts:634-662`).
pub fn caption_generation_error_message(message: &str) -> String {
    if message.contains("No audio stream found") {
        return tr::transcription::error::no_audio().to_string();
    }
    if message.contains("Model file not found") {
        return tr::transcription::error::model_missing().to_string();
    }
    if message.contains("Failed to load Whisper model")
        || message.contains("Failed to load Cohere Nano")
    {
        return tr::transcription::error::model_load().to_string();
    }
    if message.contains(PARAKEET_UNSUPPORTED_LANGUAGE)
        || message.contains(NANO_UNSUPPORTED_LANGUAGE)
        || message.contains(cap_nano_metal::UNSUPPORTED_TIMING_LANGUAGE)
    {
        return tr::transcription::error::unsupported_language().to_string();
    }
    if message.contains("Parakeet transcription is not available on Intel macOS") {
        return tr::transcription::error::intel_mac().to_string();
    }
    message.to_string()
}

#[cfg(test)]
mod download_tests;
#[cfg(test)]
mod eval;
#[cfg(test)]
mod fetch_tests;
#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
mod verify_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn heard_word(text: &str, start: f32, end: f32) -> CaptionWord {
        CaptionWord {
            text: text.into(),
            start,
            end,
        }
    }

    /// Measurement, not a check: `Y_EVAL_LIST` names 16 kHz mono wavs; each is
    /// transcribed in 30 s pieces with the meeting path's Parakeet call, then
    /// spelled with Cap's built-in entry and with `Y_EVAL_DICT` (one entry
    /// per line, `spelling|form|form`). Every change and the corrector's time
    /// per line go to `Y_EVAL_OUT` as JSON lines.
    #[test]
    #[ignore]
    fn dictionary_changes_on_eval_audio() {
        use cap_meetings::dictionary::{Corrector, Entry, builtins};
        use std::io::Write;
        let list = std::env::var("Y_EVAL_LIST").expect("Y_EVAL_LIST");
        let out = std::env::var("Y_EVAL_OUT").expect("Y_EVAL_OUT");
        let entries: Vec<Entry> = std::fs::read_to_string(std::env::var("Y_EVAL_DICT").unwrap())
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let mut parts = l.split('|');
                let spelling = parts.next().unwrap().trim();
                let forms: Vec<&str> = parts.map(str::trim).collect();
                Entry::new(spelling).with_sounds_like(&forms)
            })
            .collect();
        let dictionaries = [
            ("empty", Corrector::new(&[])),
            ("builtin", Corrector::new(&builtins())),
            ("realistic", Corrector::new(&entries)),
        ];
        let mut out = std::fs::File::create(out).unwrap();
        for path in std::fs::read_to_string(list)
            .unwrap()
            .lines()
            .filter(|l| !l.is_empty())
        {
            let samples = read_wav_16k_mono(Path::new(path)).unwrap();
            let mut words_total = 0usize;
            let mut lines = 0usize;
            let mut spent = [std::time::Duration::ZERO; 3];
            for piece in samples.chunks(16_000 * 30) {
                let words = transcribe_samples_blocking("best", "en", piece, &[]).unwrap();
                let words: Vec<String> = words
                    .iter()
                    .map(|w| w.text.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                words_total += words.len();
                lines += 1;
                for (k, (name, corrector)) in dictionaries.iter().enumerate() {
                    let mut fixed = words.clone();
                    let started = std::time::Instant::now();
                    corrector.apply_strings(&mut fixed);
                    spent[k] += started.elapsed();
                    if fixed != words {
                        for fix in corrector.fixes(&words) {
                            let before = words[fix.start..fix.start + fix.len].join(" ");
                            let context = words[fix.start.saturating_sub(4)
                                ..(fix.start + fix.len + 4).min(words.len())]
                                .join(" ");
                            writeln!(
                                out,
                                "{}",
                                serde_json::json!({"file": path, "dict": name, "before": before, "after": fix.words.join(" "), "context": context})
                            )
                            .unwrap();
                        }
                    }
                }
            }
            writeln!(
                out,
                "{}",
                serde_json::json!({
                    "file": path, "words": words_total, "pieces": lines,
                    "us_per_piece": spent.iter().map(|d| d.as_micros() as f64 / lines.max(1) as f64).collect::<Vec<_>>(),
                })
            )
            .unwrap();
        }
    }

    #[test]
    fn caption_words_follow_the_dictionary_and_keep_their_times() {
        let corrector =
            cap_meetings::dictionary::Corrector::new(&cap_meetings::dictionary::builtins());
        let heard = vec![
            heard_word("Kap", 0.123, 0.456),
            heard_word("records", 0.5, 0.9),
            heard_word("my", 1.0, 1.1),
            heard_word("cap.", 1.2, 1.4),
        ];
        let flat = |words: &[CaptionWord]| -> Vec<(String, u32, u32)> {
            words
                .iter()
                .map(|w| (w.text.clone(), w.start.to_bits(), w.end.to_bits()))
                .collect()
        };
        let mut groups = vec![heard.clone()];
        spell_caption_groups(&corrector, &mut groups);
        let mut expected = flat(&heard);
        expected[0].0 = "Cap".into();
        assert_eq!(flat(&groups[0]), expected);

        let mut untouched = vec![heard.clone()];
        spell_caption_groups(
            &cap_meetings::dictionary::Corrector::new(&[]),
            &mut untouched,
        );
        assert_eq!(flat(&untouched[0]), flat(&heard));
    }

    #[test]
    fn studio_captions_use_only_words_the_user_added() {
        use cap_meetings::dictionary::{Corrector, Entry};
        use cap_meetings::settings::MeetingSettings;

        let heard = vec![
            heard_word("Kapp", 0.1, 0.4),
            heard_word("and", 0.5, 0.6),
            heard_word("Capp", 0.7, 1.0),
            heard_word("tried", 1.1, 1.3),
            heard_word("Kap", 1.4, 1.6),
            heard_word("on", 1.7, 1.8),
            heard_word("Cubernetes.", 1.9, 2.4),
        ];
        let spelled = |corrector: &Corrector| -> Vec<String> {
            let mut groups = vec![heard.clone()];
            spell_caption_groups(corrector, &mut groups);
            groups[0].iter().map(|w| w.text.clone()).collect()
        };
        let as_heard: Vec<String> = heard.iter().map(|w| w.text.clone()).collect();

        // Notes transcripts keep Cap's own entry.
        let notes = spelled(&Corrector::new(
            MeetingSettings::default().transcription.entries(),
        ));
        assert_eq!(&notes[..5], ["Cap", "and", "Cap", "tried", "Cap"]);

        // Studio captions: no meetings settings at all, then a saved
        // dictionary holding only Cap's own entries, change nothing.
        let dir = tempfile::tempdir().unwrap();
        let _store = CaptionStore::at(dir.path().join("store"));
        assert_eq!(spelled(&caption_corrector_in(dir.path())), as_heard);
        let settings_file = dir.path().join(crate::meetings::persist::SETTINGS_FILE);
        std::fs::write(
            &settings_file,
            serde_json::to_string(&MeetingSettings::default()).unwrap(),
        )
        .unwrap();
        assert_eq!(spelled(&caption_corrector_in(dir.path())), as_heard);

        // A word the user added still spells captions; Cap's forms stay out.
        let mut settings = MeetingSettings::default();
        let mut entries = settings.transcription.entries().to_vec();
        entries.push(Entry::new("Kubernetes"));
        settings.transcription.dictionary = Some(entries);
        std::fs::write(&settings_file, serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            spelled(&caption_corrector_in(dir.path())),
            ["Kapp", "and", "Capp", "tried", "Kap", "on", "Kubernetes."]
        );
    }

    /// Points this thread's settings store at `path` until dropped, so a
    /// test never reads caption words another test saved.
    struct CaptionStore;

    impl CaptionStore {
        fn at(path: PathBuf) -> Self {
            store::set_test_tauri_store_path(Some(path));
            Self
        }
    }

    impl Drop for CaptionStore {
        fn drop(&mut self) {
            store::set_test_tauri_store_path(None);
        }
    }

    #[test]
    fn caption_words_saved_before_the_dictionary_spell_captions() {
        let heard = vec![
            heard_word("Welcome", 0.1, 0.4),
            heard_word("to", 0.5, 0.6),
            heard_word("Peacewise", 0.7, 1.2),
            heard_word("and", 1.3, 1.4),
            heard_word("Cubernetes.", 1.5, 2.0),
        ];
        let spelled = |dir: &Path| -> Vec<String> {
            let mut groups = vec![heard.clone()];
            spell_caption_groups(&caption_corrector_in(dir), &mut groups);
            groups[0].iter().map(|w| w.text.clone()).collect()
        };
        let dir = tempfile::tempdir().unwrap();
        let _store = CaptionStore::at(dir.path().join("store"));

        // Cap's example list was never anyone's choice.
        std::fs::write(
            dir.path().join("store"),
            r#"{ "general_settings": { "transcriptionHints": ["Cap", "TypeScript", "My Brand Name", "mywebsite.com"] } }"#,
        )
        .unwrap();
        assert_eq!(
            spelled(dir.path()),
            ["Welcome", "to", "Peacewise", "and", "Cubernetes."]
        );

        let dir = tempfile::tempdir().unwrap();
        store::set_test_tauri_store_path(Some(dir.path().join("store")));
        std::fs::write(
            dir.path().join("store"),
            r#"{ "general_settings": { "transcriptionHints": ["PeaceWise", "Kubernetes"] } }"#,
        )
        .unwrap();
        assert_eq!(
            spelled(dir.path()),
            ["Welcome", "to", "PeaceWise", "and", "Kubernetes."]
        );

        // Once the dictionary is saved it is the only list, as the
        // Dictionary page shows it.
        let mut settings = cap_meetings::settings::MeetingSettings::default();
        let mut entries = settings.transcription.entries().to_vec();
        entries.push(cap_meetings::dictionary::Entry::new("Kubernetes"));
        settings.transcription.dictionary = Some(entries);
        std::fs::write(
            dir.path().join(crate::meetings::persist::SETTINGS_FILE),
            serde_json::to_string(&settings).unwrap(),
        )
        .unwrap();
        assert_eq!(
            spelled(dir.path()),
            ["Welcome", "to", "Peacewise", "and", "Kubernetes."]
        );
    }

    fn dylib(commands: &[(u32, Vec<u32>)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [
            0xfeed_facf,
            0x0100_000c,
            0,
            6,
            commands.len() as u32,
            0,
            0,
            0,
        ] {
            bytes.extend_from_slice(&u32::to_le_bytes(word));
        }
        for (cmd, body) in commands {
            bytes.extend_from_slice(&cmd.to_le_bytes());
            bytes.extend_from_slice(&((8 + 4 * body.len()) as u32).to_le_bytes());
            for word in body {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn the_onnx_runtime_dylib_names_the_macos_it_needs() {
        // LC_UUID first, then LC_BUILD_VERSION: platform macOS, minos 14.0, sdk 26.2.
        let ort_1_30 = dylib(&[
            (0x1b, vec![0; 4]),
            (0x32, vec![1, 0x000e_0000, 0x001a_0200, 0]),
        ]);
        assert_eq!(macos_needed_by_dylib(&ort_1_30), Ok(Some((14, 0, 0))));
        let older = dylib(&[(0x24, vec![0x000a_0f00, 0x000e_0000])]);
        assert_eq!(macos_needed_by_dylib(&older), Ok(Some((10, 15, 0))));
        assert_eq!(
            macos_needed_by_dylib(&dylib(&[(0x1b, vec![0; 4])])),
            Ok(None)
        );
        assert_eq!(
            macos_needed_by_dylib(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2]),
            Ok(None)
        );
        assert_eq!(macos_needed_by_dylib(b""), Err(()));
        assert_eq!(macos_needed_by_dylib(b"not a library at all"), Err(()));
    }

    #[test]
    fn macos_versions_compare_as_numbers() {
        assert_eq!(parse_macos_version("13.6.1"), Some((13, 6, 1)));
        assert_eq!(parse_macos_version("14.0"), Some((14, 0, 0)));
        assert_eq!(parse_macos_version("26"), Some((26, 0, 0)));
        assert_eq!(parse_macos_version("x"), None);
        assert!(parse_macos_version("13.6.1") < Some((14, 0, 0)));
        assert!(parse_macos_version("14.2") >= Some((14, 0, 0)));
        assert!(parse_macos_version("26.1") >= Some((14, 0, 0)));
    }

    #[test]
    fn nano_falls_back_only_to_installed_models_that_can_write_the_language() {
        assert_eq!(nano_fallback("en", true, |_| true), Some("best"));
        assert_eq!(nano_fallback("uk", true, |m| m != "best"), Some("best-max"));
        assert_eq!(nano_fallback("en", false, |_| true), Some("medium"));
        assert_eq!(nano_fallback("ko", true, |m| m != "medium"), Some("small"));
        assert_eq!(nano_fallback("ja", true, is_parakeet_model), None);
        assert_eq!(nano_fallback("auto", false, is_parakeet_model), None);
        assert_eq!(nano_fallback("auto", true, |_| false), None);
        assert_eq!(
            transcription_model(NANO_MODEL, "zh", |m| m == "small"),
            Ok("small")
        );
        assert!(!model_supports_language("unknown", "auto"));
    }

    #[test]
    fn parakeet_keeps_the_languages_it_can_write() {
        for language in ["auto", "en", "de", "ru", "uk", "pl"] {
            assert_eq!(transcription_model("best", language, |_| true), Ok("best"));
            assert_eq!(
                transcription_model("best-max", language, |_| true),
                Ok("best-max")
            );
        }
    }

    #[test]
    fn other_languages_move_to_a_downloaded_whisper_model() {
        for language in ["zh", "ja", "ko", "ar", "hi", "tr", "he", "fa"] {
            assert_eq!(
                transcription_model("best", language, |_| true),
                Ok("medium")
            );
            assert_eq!(
                transcription_model("best-max", language, |model| model == "small"),
                Ok("small")
            );
            assert_eq!(
                transcription_model("best", language, |model| model != "medium"),
                Ok("small")
            );
            let error = transcription_model("best", language, |_| false).unwrap_err();
            assert_eq!(
                caption_generation_error_message(&error),
                tr::transcription::error::unsupported_language()
            );
        }
        assert_eq!(transcription_model("small", "zh", |_| false), Ok("small"));
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn parakeet_chunks_cut_in_the_quiet_gap_and_cover_every_sample() {
        let rate = 16_000;
        let mut samples: Vec<f32> = (0..rate * 150).map(|i| (i as f32 * 0.05).sin()).collect();
        samples[rate * 57..rate * 57 + rate / 2].fill(0.0);

        let ranges = parakeet_chunk_ranges(&samples, rate);

        assert_eq!(ranges.len(), 3);
        assert!((rate * 57..rate * 57 + rate / 2).contains(&ranges[0].end));
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges.last().unwrap().end, samples.len());
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        assert!(
            ranges
                .iter()
                .all(|r| r.len() <= rate * PARAKEET_CHUNK_SECONDS)
        );
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn parakeet_keeps_a_one_minute_recording_in_one_chunk() {
        let samples = vec![0.5; 16_000 * PARAKEET_CHUNK_SECONDS];

        assert_eq!(
            parakeet_chunk_ranges(&samples, 16_000),
            vec![0..samples.len()]
        );
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    #[ignore = "needs CAP_PARAKEET_BENCH_MODEL and CAP_PARAKEET_BENCH_WAV"]
    fn benchmark_parakeet_transcription() {
        let model = std::env::var("CAP_PARAKEET_BENCH_MODEL").expect("CAP_PARAKEET_BENCH_MODEL");
        let wav =
            PathBuf::from(std::env::var("CAP_PARAKEET_BENCH_WAV").expect("CAP_PARAKEET_BENCH_WAV"));
        let samples = read_wav_16k_mono(&wav).expect("16 kHz mono WAV");
        let started = std::time::Instant::now();
        let options = VerbatimOptions::default();
        let result = process_with_parakeet(&samples, &model, &options)
            .map(|groups| finish_words(groups, &samples, &options, None));
        let seconds = started.elapsed().as_secs_f64();
        match result {
            Ok(groups) => {
                let words: Vec<&CaptionWord> = groups.iter().flatten().collect();
                println!("parakeet_seconds={seconds:.2} words={}", words.len());
                if let Ok(path) = std::env::var("CAP_PARAKEET_BENCH_WORDS") {
                    let dump: String = words
                        .iter()
                        .map(|w| format!("{}\t{:.2}\t{:.2}\n", w.text, w.start, w.end))
                        .collect();
                    std::fs::write(path, dump).expect("write words");
                }
            }
            Err(error) => panic!("parakeet_seconds={seconds:.2} error={error}"),
        }
    }

    fn word(text: &str, index: usize) -> CaptionWord {
        CaptionWord {
            text: text.to_string(),
            start: index as f32,
            end: index as f32 + 0.5,
        }
    }

    fn timeline(json: serde_json::Value) -> TimelineConfiguration {
        serde_json::from_value(json).expect("fixture parses")
    }

    fn caption(id: &str, start: f32, end: f32, words: &[(&str, f32, f32)]) -> CaptionSegment {
        let words: Vec<CaptionWord> = words
            .iter()
            .map(|(text, start, end)| CaptionWord {
                text: (*text).to_string(),
                start: *start,
                end: *end,
            })
            .collect();
        CaptionSegment {
            id: id.to_string(),
            start,
            end,
            text: caption_text_from_words(&words),
            words,
            recording_clip: None,
        }
    }

    #[test]
    fn caption_text_edits_redistribute_timings_when_word_count_changes() {
        let existing = caption(
            "caption",
            1.0,
            4.0,
            &[("hello", 1.0, 1.5), ("world", 1.5, 4.0)],
        );

        for text in ["hello", "hello new world"] {
            let words = sync_caption_words_with_text(text, &existing.words, 1.0, 4.0);
            assert_eq!(caption_text_from_words(&words), text);
            assert_eq!(words.first().unwrap().start, 1.0);
            assert_eq!(words.last().unwrap().end, 4.0);
            assert!(words.iter().all(|word| word.start < word.end));
            assert!(words.windows(2).all(|pair| pair[0].end <= pair[1].start));
        }
    }

    #[test]
    fn caption_spelling_edits_preserve_timings_and_empty_text_clears_words() {
        let existing = caption(
            "caption",
            1.0,
            4.0,
            &[("hello", 1.0, 1.5), ("world", 2.0, 4.0)],
        );
        let words = sync_caption_words_with_text("Hello world!", &existing.words, 1.0, 4.0);
        assert_eq!(caption_text_from_words(&words), "Hello world!");
        for (word, original) in words.iter().zip(&existing.words) {
            assert_eq!((word.start, word.end), (original.start, original.end));
        }
        assert!(sync_caption_words_with_text(" \n\t", &existing.words, 1.0, 4.0).is_empty());
    }

    #[test]
    fn caption_text_edits_survive_source_write_and_reload() {
        for text in ["hello new world", "hello"] {
            let mut project = ProjectConfiguration {
                timeline: Some(timeline(serde_json::json!({
                    "segments": [
                        { "recordingSegment": 1, "timescale": 2.0, "start": 1.0, "end": 6.0 }
                    ],
                    "zoomSegments": [],
                    "textSegments": [
                        { "start": 0.5, "end": 1.5, "layout": "fullscreen" }
                    ]
                }))),
                captions: Some(CaptionsData {
                    segments: vec![caption(
                        "caption",
                        11.0,
                        13.0,
                        &[("hello", 11.0, 11.5), ("world", 11.5, 13.0)],
                    )],
                    source_timed: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let durations = [10.0, 10.0];
            cap_project::synchronize_captions(&mut project, &durations);
            project.timeline.as_mut().unwrap().caption_segments[0].text = text.into();

            write_caption_edit_to_source(&mut project, 0, &durations);
            cap_project::synchronize_captions(&mut project, &durations);
            let dir = tempfile::tempdir().unwrap();
            project.write(dir.path()).unwrap();
            let mut loaded = ProjectConfiguration::load(dir.path()).unwrap();
            cap_project::synchronize_captions(&mut loaded, &durations);

            let source = &loaded.captions.as_ref().unwrap().segments[0];
            assert_eq!(source.text, text);
            assert_eq!(source.words.first().unwrap().start, 11.0);
            assert_eq!(source.words.last().unwrap().end, 13.0);
            assert!(
                source
                    .words
                    .windows(2)
                    .all(|pair| pair[0].end <= pair[1].start)
            );
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!(track.text, text);
            assert_eq!((track.start, track.end), (0.0, 2.0));
            assert_eq!(track.words.len(), text.split_whitespace().count());
            assert!(
                track
                    .words
                    .windows(2)
                    .all(|pair| pair[0].end <= pair[1].start)
            );
        }
    }

    #[test]
    fn text_edits_on_one_piece_of_a_split_caption_keep_the_other_pieces() {
        let split_project = |caption: CaptionSegment| ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 1.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 3.0 }
                ],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: vec![caption],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let durations = [4.0];
        let edit = |project: &mut ProjectConfiguration, index: usize, text: &str| {
            project.timeline.as_mut().unwrap().caption_segments[index].text = text.into();
            write_caption_text_edit_to_source(project, index, &durations, None);
            cap_project::synchronize_captions(project, &durations);
        };
        let track = |project: &ProjectConfiguration| {
            project
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .iter()
                .map(|segment| {
                    (
                        segment.id.clone(),
                        segment.text.clone(),
                        segment.start,
                        segment.end,
                    )
                })
                .collect::<Vec<_>>()
        };

        for text in ["Hello there", "Hello over there", "Hi", "  "] {
            let mut project = split_project(caption(
                "caption",
                0.4,
                2.3,
                &[
                    ("hello", 0.4, 0.6),
                    ("there", 0.7, 0.9),
                    ("world", 2.1, 2.3),
                ],
            ));
            cap_project::synchronize_captions(&mut project, &durations);
            let before = track(&project);
            assert_eq!(before.len(), 2);

            edit(&mut project, 0, text);
            let after = track(&project);
            assert_eq!(after.len(), 2, "{text:?}");
            let expected = if text.trim().is_empty() {
                "hello there"
            } else {
                text
            };
            assert_eq!(after[0].1, expected);
            assert_eq!(after[1], before[1], "{text:?}");
            let source = &project.captions.as_ref().unwrap().segments[0];
            assert_eq!((source.start, source.end), (0.4, 2.3));
            assert!(source.words.iter().all(|word| word.start < word.end));
            assert!(
                source
                    .words
                    .windows(2)
                    .all(|pair| pair[0].end <= pair[1].start)
            );

            edit(&mut project, 1, "World!");
            let after = track(&project);
            assert_eq!(after[0].1, expected);
            assert_eq!(after[1].1, "World!");
            assert_eq!((after[1].2, after[1].3), (before[1].2, before[1].3));
        }

        // Cleared, then the old text typed back before the track is derived
        // again (the editor derives only when the source changed).
        let mut project = split_project(caption(
            "caption",
            0.4,
            2.3,
            &[
                ("hello", 0.4, 0.6),
                ("there", 0.7, 0.9),
                ("world", 2.1, 2.3),
            ],
        ));
        cap_project::synchronize_captions(&mut project, &durations);
        let before = track(&project);
        project.timeline.as_mut().unwrap().caption_segments[0].text = String::new();
        write_caption_text_edit_to_source(&mut project, 0, &durations, None);
        assert_eq!(track(&project), before);
        edit(&mut project, 0, "hello there");
        assert_eq!(track(&project), before);

        let mut project = split_project(CaptionSegment {
            id: "caption-1".into(),
            start: 0.4,
            end: 2.3,
            text: "note".into(),
            words: Vec::new(),
            recording_clip: None,
        });
        cap_project::synchronize_captions(&mut project, &durations);
        let before = track(&project);
        assert_eq!(before.len(), 2);
        edit(&mut project, 0, "a longer note");
        let after = track(&project);
        assert_eq!(after.len(), 2);
        for (after, before) in after.iter().zip(&before) {
            assert_eq!(after.1, "a longer note");
            assert_eq!(
                (&after.0, after.2, after.3),
                (&before.0, before.2, before.3)
            );
        }
    }

    #[test]
    fn retyping_a_caption_word_keeps_the_timings_the_edit_began_with() {
        let project_with =
            |segments: serde_json::Value, caption: CaptionSegment| ProjectConfiguration {
                timeline: Some(timeline(serde_json::json!({
                    "segments": segments,
                    "zoomSegments": []
                }))),
                captions: Some(CaptionsData {
                    segments: vec![caption],
                    source_timed: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
        let durations = [4.0];
        let timings = |project: &ProjectConfiguration| {
            project.captions.as_ref().unwrap().segments[0]
                .words
                .iter()
                .map(|word| (word.text.clone(), word.start, word.end))
                .collect::<Vec<_>>()
        };
        let retype = |project: &mut ProjectConfiguration, index: usize, steps: &[&str]| {
            let base = project.captions.as_ref().unwrap().segments[0].clone();
            for text in steps {
                project.timeline.as_mut().unwrap().caption_segments[index].text = (*text).into();
                write_caption_text_edit_to_source(project, index, &durations, Some(&base));
                cap_project::synchronize_captions(project, &durations);
            }
        };

        let mut project = project_with(
            serde_json::json!([
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 4.0 }
            ]),
            caption(
                "caption",
                0.2,
                2.0,
                &[("hello", 0.2, 0.4), ("world", 0.9, 1.1), ("foo", 1.5, 2.0)],
            ),
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let before = timings(&project);
        retype(
            &mut project,
            0,
            &[
                "hello world fo",
                "hello  foo",
                "hello w foo",
                "hello world foo",
            ],
        );
        assert_eq!(timings(&project), before);

        let mut project = project_with(
            serde_json::json!([
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 1.0 },
                { "recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 3.0 }
            ]),
            caption(
                "caption",
                0.2,
                2.3,
                &[
                    ("hello", 0.2, 0.3),
                    ("there", 0.7, 0.9),
                    ("world", 2.1, 2.3),
                ],
            ),
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let before = timings(&project);
        retype(&mut project, 0, &["hello", "hello t", "hello there"]);
        assert_eq!(timings(&project), before);

        // A trim hides the first word: the edit must not hand its hidden time
        // to a word the user can see.
        let mut project = project_with(
            serde_json::json!([
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.5, "end": 4.0 }
            ]),
            caption(
                "caption",
                0.1,
                2.0,
                &[
                    ("intro", 0.1, 0.3),
                    ("hello", 0.9, 1.1),
                    ("world", 1.5, 2.0),
                ],
            ),
        );
        cap_project::synchronize_captions(&mut project, &durations);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0].text,
            "hello world"
        );
        retype(&mut project, 0, &["hello", "hello there world"]);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0].text,
            "hello there world"
        );
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn idle_release_drops_cached_value_after_delay() {
        static SLOT: Mutex<()> = Mutex::new(());
        static CACHE: Mutex<Option<u32>> = Mutex::new(Some(7));
        static LAST_USE: AtomicU64 = AtomicU64::new(0);

        let handle = schedule_idle_release(&SLOT, &CACHE, &LAST_USE, Duration::from_millis(10))
            .expect("spawns");

        assert!(handle.join().expect("joins"));
        assert!(CACHE.lock().unwrap().is_none());
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn idle_release_is_cancelled_by_a_newer_run() {
        static SLOT: Mutex<()> = Mutex::new(());
        static CACHE: Mutex<Option<u32>> = Mutex::new(Some(7));
        static LAST_USE: AtomicU64 = AtomicU64::new(0);

        let slot = SLOT.lock().unwrap();
        let older =
            schedule_idle_release(&SLOT, &CACHE, &LAST_USE, Duration::ZERO).expect("spawns");
        LAST_USE.fetch_add(1, Ordering::AcqRel);
        drop(slot);

        assert!(!older.join().expect("joins"));
        assert_eq!(*CACHE.lock().unwrap(), Some(7));
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn idle_release_waits_for_a_run_in_flight() {
        static SLOT: Mutex<()> = Mutex::new(());
        static CACHE: Mutex<Option<u32>> = Mutex::new(Some(7));
        static LAST_USE: AtomicU64 = AtomicU64::new(0);

        let run = SLOT.lock().unwrap();
        let handle =
            schedule_idle_release(&SLOT, &CACHE, &LAST_USE, Duration::ZERO).expect("spawns");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!handle.is_finished());
        assert_eq!(*CACHE.lock().unwrap(), Some(7));
        drop(run);

        assert!(handle.join().expect("joins"));
        assert!(CACHE.lock().unwrap().is_none());
    }

    // -- captions.rs's own unit tests, carried over --------------------------

    #[test]
    fn normalize_caption_words_attaches_punctuation() {
        let words = normalize_caption_words(vec![
            word("test", 0),
            word(",", 1),
            word("test", 2),
            word(".", 3),
        ]);

        assert_eq!(caption_text_from_words(&words), "test, test.");
        assert_eq!(words.len(), 2);
    }

    #[test]
    fn normalize_caption_words_clamps_inflated_trailing_word() {
        let words = normalize_caption_words(vec![CaptionWord {
            text: "seconds.".to_string(),
            start: 53.92,
            end: 70.16,
        }]);

        assert_eq!(words.len(), 1);
        assert!((words[0].end - (53.92 + MAX_CAPTION_WORD_DURATION)).abs() < 1e-4);
    }

    #[test]
    fn caption_word_chunks_do_not_end_on_short_connector_when_more_words_follow() {
        for connector in ["I", "à", "à,", "a\u{300}", "日"] {
            let words = [
                "This", "is", "where", "we", "record", connector, "want", "clean", "captions",
            ]
            .iter()
            .enumerate()
            .map(|(index, text)| word(text, index))
            .collect::<Vec<_>>();

            let chunks = caption_word_chunks(&words);

            assert_eq!(
                caption_text_from_words(chunks[0]),
                format!("This is where we record {connector} want")
            );
            assert_eq!(caption_text_from_words(chunks[1]), "clean captions");
        }
    }

    #[test]
    fn caption_word_chunks_merge_short_tail_starting_with_connector() {
        for connector in ["I", "à", "à,", "a\u{300}", "日"] {
            let words = [
                "These", "captions", "should", "stay", "grouped", "together", connector, "Paris",
            ]
            .iter()
            .enumerate()
            .map(|(index, text)| word(text, index))
            .collect::<Vec<_>>();

            let chunks = caption_word_chunks(&words);

            assert_eq!(chunks.len(), 1, "connector {connector}");
            assert_eq!(
                caption_text_from_words(chunks[0]),
                format!("These captions should stay grouped together {connector} Paris")
            );
        }
    }

    // -- Model paths ----------------------------------------------------------

    #[test]
    fn whisper_uses_its_own_default_counting_only_the_cores_it_may_use() {
        // whisper.cpp's default is min(4, cores): unchanged wherever every
        // core is available, fewer threads only where fewer cores are.
        assert_eq!(whisper_threads(Some(1)), 1);
        assert_eq!(whisper_threads(Some(2)), 2);
        assert_eq!(whisper_threads(Some(3)), 3);
        assert_eq!(whisper_threads(Some(4)), 4);
        assert_eq!(whisper_threads(Some(16)), 4);
        assert_eq!(whisper_threads(None), 4);
    }

    #[test]
    fn model_paths_match_the_tauri_layout() {
        let base = models_dir();
        if let Some(dir) = store::app_data_override() {
            assert_eq!(base, dir.join("transcription_models"));
        } else {
            assert!(base.ends_with("so.cap.desktop/transcription_models"));
        }
        assert_eq!(model_path(NANO_MODEL), base.join("cohere-nano-metal-v1"));
        assert_eq!(model_path("best"), base.join("parakeet-best"));
        assert_eq!(model_path("best-max"), base.join("parakeet-best-max"));
        assert_eq!(model_path("small"), base.join("small.bin"));
        assert_eq!(model_path("medium"), base.join("medium.bin"));
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn recommended_parakeet_needs_the_float_activation_encoder() {
        let root = tempfile::tempdir().unwrap();
        let install = |dir: &str, files: &[&str]| {
            let dir = root.path().join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            for file in files {
                std::fs::write(dir.join(file), b"x").unwrap();
            }
            dir
        };

        let dynamic_int8 = install(
            "old/parakeet-best",
            &[
                "encoder-model.int8.onnx",
                "decoder_joint-model.int8.onnx",
                "vocab.txt",
            ],
        );
        assert!(!parakeet_model_installed(&dynamic_int8));

        let recommended = install(
            "new/parakeet-best",
            &[
                "encoder-model.onnx",
                "decoder_joint-model.int8.onnx",
                "vocab.txt",
            ],
        );
        assert!(parakeet_model_installed(&recommended));
        let encoder_urls = PARAKEET_TDT_INT8_MODEL_FILES
            .iter()
            .find(|(file, _)| *file == "encoder-model.onnx")
            .map(|(_, urls)| *urls)
            .unwrap();
        assert!(
            encoder_urls
                .iter()
                .all(|url| parakeet_known_part_size(url).is_some() && !url.contains(".int8."))
        );

        let full = install(
            "full/parakeet-best-max",
            &[
                "encoder-model.onnx",
                "encoder-model.onnx.data",
                "decoder_joint-model.onnx",
                "vocab.txt",
            ],
        );
        assert!(parakeet_model_installed(&full));
        std::fs::remove_file(full.join("encoder-model.onnx.data")).unwrap();
        assert!(!parakeet_model_installed(&full));
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn an_installed_model_is_split_in_the_background_only_when_it_needs_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            !split_installed_dir_in_background(dir.path().to_path_buf()),
            "no model, nothing to split"
        );
        std::fs::write(
            dir.path().join(crate::parakeet_split::ENCODER),
            b"a split graph",
        )
        .unwrap();
        assert!(
            !split_installed_dir_in_background(dir.path().to_path_buf()),
            "a small graph is already split"
        );
        let _meeting = LiveMeeting::start();
        let big = std::fs::File::create(dir.path().join(crate::parakeet_split::ENCODER)).unwrap();
        big.set_len(256 * 1024 * 1024).unwrap();
        assert!(crate::parakeet_split::needs_split(dir.path()));
        assert!(
            !split_installed_dir_in_background(dir.path().to_path_buf()),
            "never during a meeting"
        );
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn a_download_never_starts_the_encoder_split_during_a_meeting() {
        let _meeting = LiveMeeting::start();
        assert!(!split_after_download(PathBuf::from("unused")));
    }

    #[test]
    fn only_the_model_being_downloaded_counts_as_downloading() {
        let mut state = Hub::default();
        assert!(!state.downloading("medium"));
        state.download = Some(ModelDownload {
            model: "medium".to_string(),
            state: DownloadState::Downloading,
            progress: 40.0,
            message: "Downloading".to_string(),
        });
        assert!(state.downloading("medium"));
        assert!(!state.downloading("small"));
        state.download.as_mut().unwrap().state = DownloadState::Completed;
        assert!(!state.downloading("medium"));
    }

    #[test]
    fn downloads_generation_and_deletion_block_application_handoffs() {
        let mut state = Hub::default();
        assert!(!state.work_in_flight());

        state.download = Some(ModelDownload {
            model: "small".to_string(),
            state: DownloadState::Downloading,
            progress: 25.0,
            message: "Downloading".to_string(),
        });
        assert!(state.work_in_flight());

        state.download.as_mut().unwrap().state = DownloadState::Completed;
        assert!(!state.work_in_flight());

        state.generating.insert(PathBuf::from("/tmp/recording.cap"));
        assert!(state.work_in_flight());
        state.generating.clear();

        state.deleting = Some("small".to_string());
        assert!(state.work_in_flight());
    }

    #[test]
    fn source_caption_id_strips_the_edl_suffix() {
        assert_eq!(source_caption_id("segment-0-1"), "segment-0-1");
        assert_eq!(source_caption_id("segment-0-1::edl3"), "segment-0-1");
    }

    // -- captions.ts's derivation vitest cases, carried over ------------------

    #[test]
    fn derive_splits_caption_words_across_retained_timeline_ranges() {
        let timeline = timeline(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 1.0 },
                { "recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 3.0 }
            ],
            "zoomSegments": []
        }));
        let source = vec![caption(
            "caption",
            0.4,
            2.3,
            &[("hello", 0.4, 0.6), ("world", 2.1, 2.3)],
        )];

        let track = derive_caption_track_segments(&source, &timeline, &[4.0]);

        assert_eq!(track.len(), 2);
        assert_eq!(track[0].id, "caption::edl0");
        assert_eq!(track[0].text, "hello");
        assert!((track[0].start - 0.4).abs() < 1e-6);
        assert!((track[0].end - 0.6).abs() < 1e-6);
        assert_eq!(track[1].id, "caption::edl1");
        assert_eq!(track[1].text, "world");
        assert!((track[1].start - 1.1).abs() < 1e-6);
        assert!((track[1].end - 1.3).abs() < 1e-6);
    }

    #[test]
    fn derive_clamps_an_inflated_trailing_word_across_cuts() {
        let timeline = timeline(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 1.5 },
                { "recordingSegment": 0, "timescale": 1.0, "start": 10.0, "end": 12.0 }
            ],
            "zoomSegments": []
        }));
        let source = vec![caption(
            "caption",
            0.4,
            16.4,
            &[("a", 0.4, 0.5), ("few", 0.5, 0.8), ("seconds.", 0.8, 16.4)],
        )];

        let track = derive_caption_track_segments(&source, &timeline, &[20.0]);

        assert_eq!(track.len(), 1);
        assert_eq!(track[0].id, "caption");
        assert_eq!(track[0].text, "a few seconds.");
        assert_eq!(track[0].words[2].text, "seconds.");
        assert!((track[0].words[2].end - 1.5).abs() < 1e-4);
    }

    #[test]
    fn derive_projects_captions_into_hold_extended_output_time() {
        let timeline = timeline(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }
            ],
            "zoomSegments": [],
            "textSegments": [
                { "start": 2.0, "end": 5.0, "layout": "fullscreen" }
            ]
        }));

        let after = derive_caption_track_segments(
            &[caption("caption", 4.0, 5.0, &[("later", 4.0, 5.0)])],
            &timeline,
            &[10.0],
        );
        assert_eq!(after.len(), 1);
        assert!((after[0].start - 7.0).abs() < 1e-6);
        assert!((after[0].end - 8.0).abs() < 1e-6);

        let before = derive_caption_track_segments(
            &[caption("caption", 1.0, 2.0, &[("before", 1.0, 2.0)])],
            &timeline,
            &[10.0],
        );
        assert!((before[0].start - 1.0).abs() < 1e-6);
        assert!((before[0].end - 2.0).abs() < 1e-6);

        let across = derive_caption_track_segments(
            &[caption(
                "caption",
                1.0,
                3.0,
                &[("across", 1.0, 2.0), ("it", 2.0, 3.0)],
            )],
            &timeline,
            &[10.0],
        );
        assert_eq!(across.len(), 1);
        assert!((across[0].start - 1.0).abs() < 1e-6);
        assert!((across[0].end - 6.0).abs() < 1e-6);
        assert!((across[0].words[0].end - 2.0).abs() < 1e-4);
        assert!((across[0].words[1].start - 5.0).abs() < 1e-4);
    }

    #[test]
    fn derive_follows_clip_reordering_and_carries_overrides_by_source_id() {
        let mut timeline = timeline(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 5.0, "end": 8.0 },
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 3.0 }
            ],
            "zoomSegments": []
        }));
        let source = vec![
            caption("capA", 1.0, 2.0, &[("a", 1.0, 2.0)]),
            caption("capB", 6.0, 7.0, &[("b", 6.0, 7.0)]),
        ];

        let track = derive_caption_track_segments(&source, &timeline, &[10.0]);
        assert_eq!(
            track.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["capB", "capA"]
        );
        assert!((track[0].start - 1.0).abs() < 1e-6);
        assert!((track[1].start - 4.0).abs() < 1e-6);

        timeline.caption_segments = track;
        timeline.caption_segments[1].font_size_override = Some(42);

        let rederived = derive_caption_track_segments(&source, &timeline, &[10.0]);
        assert_eq!(
            rederived
                .iter()
                .find(|s| s.id == "capA")
                .and_then(|s| s.font_size_override),
            Some(42)
        );
    }

    #[test]
    fn derive_drops_captions_whose_content_was_cut_out() {
        let timeline = timeline(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 3.0 }
            ],
            "zoomSegments": []
        }));
        let source = vec![
            caption("capA", 1.0, 2.0, &[("a", 1.0, 2.0)]),
            caption("capB", 6.0, 7.0, &[("b", 6.0, 7.0)]),
        ];

        let track = derive_caption_track_segments(&source, &timeline, &[10.0]);
        assert_eq!(
            track.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["capA"]
        );
    }

    // -- applyCaptionResultToProject ------------------------------------------

    #[test]
    fn a_new_transcript_keeps_captions_typed_in_by_hand() {
        let mut project = ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [{ "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: vec![
                    caption("segment-0", 1.0, 2.0, &[("old", 1.0, 2.0)]),
                    caption("caption-1-a", 5.0, 7.0, &[]),
                    caption("segment-legacy", 8.0, 9.0, &[]),
                ],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        project.captions.as_mut().unwrap().segments[1].text = "Chapter two".into();
        project.captions.as_mut().unwrap().segments[2].text = "legacy".into();

        apply_caption_result(
            &mut project,
            vec![
                caption("segment-0", 0.5, 1.5, &[("hello", 0.5, 1.5)]),
                caption("segment-1", 6.0, 6.5, &[("world", 6.0, 6.5)]),
            ],
            "en",
            &[10.0],
            10.0,
        );

        let ids: Vec<&str> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        assert_eq!(ids, ["segment-0", "caption-1-a", "segment-1"]);
        let track: Vec<&str> = project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect();
        assert_eq!(track, ["hello", "Chapter two", "world"]);
    }

    #[test]
    fn editing_a_caption_typed_in_by_hand_keeps_it_out_of_the_transcript() {
        let mut project = ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [{ "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: vec![caption("caption-1-a", 5.0, 7.0, &[])],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let durations = [10.0];
        cap_project::synchronize_captions(&mut project, &durations);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        track.text = "Step one: open settings".into();
        track.end = 8.0;

        write_caption_edit_to_source(&mut project, 0, &durations);

        let source = &project.captions.as_ref().unwrap().segments[0];
        assert_eq!(source.text, "Step one: open settings");
        assert_eq!((source.start, source.end), (5.0, 8.0));
        assert!(source.words.is_empty());
        assert!(
            crate::transcript::model::flatten_words(project.captions.as_ref().unwrap()).is_empty()
        );
    }

    // A migrated late-audio clip trimmed to 4..14 of its 10 s media (a held
    // tail from 10 s), then another 10 s clip. A caption dragged onto the held
    // tail is tied to its clip so it stays there instead of showing on the
    // next clip; dragged back over the media it stays tied, on its clip.
    #[test]
    fn a_caption_moved_onto_a_held_tail_stays_on_its_clip() {
        let mut project = ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 14.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: vec![caption("caption-1-a", 6.0, 7.0, &[])],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let durations = [10.0, 10.0];
        let track = |project: &mut ProjectConfiguration| {
            cap_project::synchronize_captions(project, &durations);
            project
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .iter()
                .map(|segment| (segment.start, segment.end))
                .collect::<Vec<_>>()
        };
        assert_eq!(track(&mut project), [(2.0, 3.0)]);
        let moved = |project: &mut ProjectConfiguration, start: f64, end: f64| {
            let item = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (item.start, item.end) = (start, end);
            write_caption_edit_to_source(project, 0, &durations);
            project.captions.as_ref().unwrap().segments[0].recording_clip
        };
        assert_eq!(moved(&mut project, 8.0, 9.0), Some(0));
        assert_eq!(track(&mut project), [(8.0, 9.0)]);
        assert_eq!(moved(&mut project, 1.0, 2.0), Some(0));
        assert_eq!(track(&mut project), [(1.0, 2.0)]);
    }

    // Greptile's crossfade case: clips 4..14 (a held tail from 10 s) and
    // 0..10 of two 10 s recordings, with a 1 s crossfade. A caption tied to
    // the first clip and one of the second clip both show at 9.2..9.8, inside
    // the fade. Retyping either keeps it on its own clip and moment.
    #[test]
    fn retyping_a_caption_inside_a_crossfade_keeps_its_clip() {
        let mut tied = caption("caption-tail", 13.2, 13.8, &[]);
        tied.recording_clip = Some(0);
        tied.text = "typed".into();
        let mut project = ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 14.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 1.0 }],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: vec![tied, caption("next", 10.2, 10.8, &[("next", 10.2, 10.8)])],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let durations = [10.0, 10.0];
        let track = |project: &mut ProjectConfiguration| {
            cap_project::synchronize_captions(project, &durations);
            project
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .iter()
                .map(|segment| {
                    let near = |time: f64| (time * 1000.0).round() / 1000.0;
                    (segment.text.clone(), near(segment.start), near(segment.end))
                })
                .collect::<Vec<_>>()
        };
        let mut before = track(&mut project);
        before.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            before,
            [
                ("next".to_string(), 9.2, 9.8),
                ("typed".to_string(), 9.2, 9.8)
            ]
        );
        let retype = |project: &mut ProjectConfiguration, id: &str, text: &str| {
            let timeline = project.timeline.as_mut().unwrap();
            let index = timeline
                .caption_segments
                .iter()
                .position(|item| source_caption_id(&item.id) == id)
                .unwrap();
            timeline.caption_segments[index].text = text.to_string();
            write_caption_edit_to_source(project, index, &durations);
            let source = project
                .captions
                .as_ref()
                .unwrap()
                .segments
                .iter()
                .find(|segment| segment.id == id)
                .unwrap();
            let near = |time: f32| (f64::from(time) * 1000.0).round() / 1000.0;
            (near(source.start), near(source.end), source.recording_clip)
        };
        assert_eq!(
            retype(&mut project, "caption-tail", "tail"),
            (13.2, 13.8, Some(0))
        );
        assert_eq!(retype(&mut project, "next", "after"), (10.2, 10.8, None));
        let mut after = track(&mut project);
        after.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            after,
            [
                ("after".to_string(), 9.2, 9.8),
                ("tail".to_string(), 9.2, 9.8)
            ]
        );
    }

    // Resizes caption track item `index` to `start..end` and returns what the
    // caption track then draws, as (text, start, end) to 0.001 s.
    fn resize_caption(
        project: &mut ProjectConfiguration,
        index: usize,
        start: f64,
        end: f64,
        durations: &[f64],
    ) -> Vec<(String, f64, f64)> {
        let item = &mut project.timeline.as_mut().unwrap().caption_segments[index];
        (item.start, item.end) = (start, end);
        write_caption_edit_to_source(project, index, durations);
        cap_project::synchronize_captions(project, durations);
        let near = |time: f64| (time * 1000.0).round() / 1000.0;
        project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .map(|segment| (segment.text.clone(), near(segment.start), near(segment.end)))
            .collect()
    }

    fn held_tail_project(
        timeline_json: serde_json::Value,
        captions: Vec<CaptionSegment>,
    ) -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(timeline(timeline_json)),
            captions: Some(CaptionsData {
                segments: captions,
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    // A typed caption tied to its clip stops at the edge of that clip's piece
    // when resized past it, from either side and across held tails. Each row:
    // timeline, the tied caption's clip and source range, the resize, then
    // where it is drawn and saved.
    #[test]
    fn a_tied_caption_resized_past_its_clip_stops_at_the_edge() {
        let held = |clip: u32, start: f64, end: f64| serde_json::json!({ "recordingSegment": clip, "timescale": 1.0, "start": start, "end": end });
        let cases = [
            // Into the next clip: two 10 s recordings at 4..14 and 0..10.
            (
                vec![held(0, 4.0, 14.0), held(1, 0.0, 10.0)],
                0,
                (12.0, 13.0),
                (8.0, 11.0),
                (8.0, 10.0),
                (12.0, 14.0),
            ),
            // Back into the clip before, from a middle clip's held tail.
            (
                vec![held(0, 0.0, 10.0), held(1, 4.0, 14.0), held(2, 0.0, 10.0)],
                1,
                (22.0, 23.0),
                (9.0, 19.0),
                (10.0, 19.0),
                (14.0, 23.0),
            ),
            // Across another clip's held tail.
            (
                vec![held(0, 4.0, 14.0), held(1, 4.0, 14.0), held(2, 0.0, 10.0)],
                0,
                (12.0, 13.0),
                (8.0, 21.0),
                (8.0, 10.0),
                (12.0, 14.0),
            ),
            // Back across another clip's held tail.
            (
                vec![held(0, 0.0, 10.0), held(1, 4.0, 14.0), held(2, 4.0, 14.0)],
                2,
                (32.0, 33.0),
                (9.0, 29.0),
                (20.0, 29.0),
                (24.0, 33.0),
            ),
        ];
        let durations = [10.0, 10.0, 10.0];
        for (segments, clip, (start, end), (drag_start, drag_end), shown, saved) in cases {
            let durations = &durations[..segments.len().max(2)];
            let mut tied = caption("caption-tail", start, end, &[]);
            tied.recording_clip = Some(clip);
            tied.text = "typed".into();
            let mut project = held_tail_project(
                serde_json::json!({ "segments": segments, "zoomSegments": [] }),
                vec![tied],
            );
            cap_project::synchronize_captions(&mut project, durations);
            let track = resize_caption(&mut project, 0, drag_start, drag_end, durations);
            assert_eq!(track, [("typed".to_string(), shown.0, shown.1)], "{clip}");
            let sources: Vec<_> = project
                .captions
                .as_ref()
                .unwrap()
                .segments
                .iter()
                .map(|segment| (segment.start, segment.end, segment.recording_clip))
                .collect();
            assert_eq!(sources, [(saved.0, saved.1, Some(clip))], "{clip}");
        }
    }

    // A transcribed caption draws only its words, so one tied to a held tail
    // stays on its clip and words when its end is dragged into the next clip,
    // as an untied one shows nothing new past its last word.
    #[test]
    fn a_tied_transcribed_caption_resized_into_the_next_clip_keeps_its_words() {
        let durations = [10.0, 10.0];
        let mut tied = caption("tail", 12.0, 13.0, &[("held", 12.2, 12.8)]);
        tied.recording_clip = Some(0);
        let mut project = held_tail_project(
            serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 14.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": []
            }),
            vec![tied],
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let track = resize_caption(&mut project, 0, 8.0, 11.0, &durations);
        assert_eq!(track, [("held".to_string(), 8.2, 8.8)]);
        let source = &project.captions.as_ref().unwrap().segments;
        assert_eq!(source.len(), 1);
        assert_eq!(source[0].recording_clip, Some(0));
    }

    // Untied captions resize across clips exactly as before: one source
    // caption on the shared clock, drawn once per clip it covers. Expected
    // values are main's output for the same edits.
    #[test]
    fn an_untied_caption_resized_across_clips_is_unchanged() {
        let durations = [10.0, 10.0];
        let mut project = held_tail_project(
            serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 8.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": []
            }),
            vec![
                caption("caption-typed", 6.0, 7.0, &[]),
                caption("spoken", 13.0, 14.0, &[("spoken", 13.0, 14.0)]),
            ],
        );
        project.captions.as_mut().unwrap().segments[0].text = "typed".into();
        cap_project::synchronize_captions(&mut project, &durations);
        assert_eq!(
            resize_caption(&mut project, 0, 4.0, 7.0, &durations),
            [
                ("typed".to_string(), 4.0, 6.0),
                ("typed".to_string(), 6.0, 7.0),
                ("spoken".to_string(), 9.0, 10.0)
            ]
        );
        assert_eq!(
            resize_caption(&mut project, 2, 5.0, 10.0, &durations),
            [
                ("typed".to_string(), 4.0, 6.0),
                ("typed".to_string(), 6.0, 7.0),
                ("spoken".to_string(), 9.0, 10.0)
            ]
        );
        let sources = serde_json::to_value(&project.captions.as_ref().unwrap().segments).unwrap();
        assert_eq!(
            sources,
            serde_json::json!([
                { "id": "caption-typed", "start": 6.0, "end": 11.0, "text": "typed", "words": [] },
                { "id": "spoken", "start": 7.0, "end": 14.0, "text": "spoken",
                  "words": [{ "text": "spoken", "start": 13.0, "end": 14.0 }] }
            ])
        );
    }

    // capy-ai's case: recordings trimmed to 4..14 (a held tail from 10 s),
    // 0..10 and 0..10. An untied caption dragged to 9.5..10.5 starts in the
    // first clip's held tail (source 13.5) and ends on the second clip's
    // clock (source 10.5). It is not saved reversed: it ends where the held
    // tail does, tied to its clip. One tied to the third clip never leaves
    // it, so a drag onto other clips leaves it where it was.
    #[test]
    fn a_caption_dragged_out_of_a_held_tail_is_not_saved_reversed() {
        for (tie, start, end, saved, shown) in [
            (None, 8.0, 9.0, (13.5, 14.0, Some(0)), (9.5, 10.0)),
            (Some(2), 25.0, 26.0, (25.0, 26.0, Some(2)), (25.0, 26.0)),
        ] {
            let mut moved = caption("caption-moved", start, end, &[]);
            moved.recording_clip = tie;
            moved.text = "typed".into();
            let mut project = ProjectConfiguration {
                timeline: Some(timeline(serde_json::json!({
                    "segments": [
                        { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 14.0 },
                        { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                        { "recordingSegment": 2, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                    ],
                    "zoomSegments": []
                }))),
                captions: Some(CaptionsData {
                    segments: vec![moved],
                    source_timed: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let durations = [10.0, 10.0, 10.0];
            let track = |project: &mut ProjectConfiguration| {
                cap_project::synchronize_captions(project, &durations);
                project
                    .timeline
                    .as_ref()
                    .unwrap()
                    .caption_segments
                    .iter()
                    .map(|segment| (segment.start, segment.end))
                    .collect::<Vec<_>>()
            };
            assert_eq!(track(&mut project).len(), 1, "{tie:?}");
            let item = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (item.start, item.end) = (9.5, 10.5);
            write_caption_edit_to_source(&mut project, 0, &durations);
            let saved_now = |project: &ProjectConfiguration| -> Vec<(f32, f32, Option<u32>)> {
                project
                    .captions
                    .as_ref()
                    .unwrap()
                    .segments
                    .iter()
                    .map(|segment| (segment.start, segment.end, segment.recording_clip))
                    .collect()
            };
            assert_eq!(saved_now(&project), [saved], "{tie:?}");
            assert_eq!(track(&mut project), [shown], "{tie:?}");
        }
    }

    // Greptile's case: two 10 s recordings, recording 0 trimmed to 4..14 (a
    // held tail from 10 s), then recording 1 twice at 0..10. A typed caption
    // tied to recording 0, extended from output 8..9 to 8..22, stops where
    // its clip ends instead of replaying over both copies of recording 1.
    #[test]
    fn a_tied_caption_resized_over_a_repeated_clip_stays_inside_the_drag() {
        let durations = [10.0, 10.0];
        let mut tied = caption("caption-tail", 12.0, 13.0, &[]);
        tied.recording_clip = Some(0);
        tied.text = "typed".into();
        let mut project = held_tail_project(
            serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 14.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": []
            }),
            vec![tied],
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let track = resize_caption(&mut project, 0, 8.0, 22.0, &durations);
        assert_eq!(track, [("typed".to_string(), 8.0, 10.0)]);
        let sources: Vec<_> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| (segment.start, segment.end, segment.recording_clip))
            .collect();
        assert_eq!(sources, [(12.0, 14.0, Some(0))]);
    }

    // capy-ai's case: one 10 s recording split at 3.7 s, which f32 cannot
    // hold exactly. A typed caption tied to it at 1..3, dragged to end at 6,
    // stops at the split: one caption, never two blocks with the same text.
    #[test]
    fn a_tied_caption_resized_across_its_own_split_stops_at_the_split() {
        let durations = [10.0];
        let mut tied = caption("caption-split", 1.0, 3.0, &[]);
        tied.recording_clip = Some(0);
        tied.text = "typed".into();
        let mut project = held_tail_project(
            serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 3.7 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 3.7, "end": 10.0 }
                ],
                "zoomSegments": []
            }),
            vec![tied],
        );
        cap_project::synchronize_captions(&mut project, &durations);
        assert_eq!(
            tied_caption_window(&project, 0, &durations),
            Some((0.0, 3.7))
        );
        let track = resize_caption(&mut project, 0, 1.0, 6.0, &durations);
        assert_eq!(track, [("typed".to_string(), 1.0, 3.7)]);
        let sources: Vec<_> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| {
                (
                    segment.id.as_str(),
                    segment.start,
                    segment.end,
                    segment.recording_clip,
                )
            })
            .collect();
        assert_eq!(
            sources,
            [("caption-split", 1.0, 3.7_f32.next_down(), Some(0))]
        );
    }

    // Greptile's case: two 10 s recordings, the first held to 14 s and split
    // at its media end into 4..10 and 10..14, then the second at 0..10. A
    // transcribed caption tied to the first with a word at source 9..11 shows
    // at output 5..6 and 6..7. Dragging the first item's end to 6.5 stops at
    // the split, and the word stays on the first recording's held tail
    // instead of moving to 10..11 on the next recording.
    #[test]
    fn a_tied_transcribed_caption_resized_across_its_split_keeps_its_words_on_its_clip() {
        let durations = [10.0, 10.0];
        let mut tied = caption("spoken", 9.0, 11.0, &[("held", 9.0, 11.0)]);
        tied.recording_clip = Some(0);
        let mut project = held_tail_project(
            serde_json::json!({
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 10.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 10.0, "end": 14.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": []
            }),
            vec![tied],
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let shown = [
            ("held".to_string(), 5.0, 6.0),
            ("held".to_string(), 6.0, 7.0),
        ];
        let near = |time: f64| (time * 1000.0).round() / 1000.0;
        let track: Vec<_> = project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .map(|segment| (segment.text.clone(), near(segment.start), near(segment.end)))
            .collect();
        assert_eq!(track, shown);
        assert_eq!(resize_caption(&mut project, 0, 5.0, 6.5, &durations), shown);
        let source = &project.captions.as_ref().unwrap().segments;
        assert_eq!(source.len(), 1);
        assert_eq!(
            (source[0].start, source[0].end, source[0].recording_clip),
            (9.0, 10.0, Some(0))
        );
    }

    /// splitmix64, as `cap_verify::fixture::Rng`.
    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn unit(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
        }

        fn between(&mut self, low: f64, high: f64) -> f64 {
            low + (high - low) * self.unit()
        }

        fn below(&mut self, count: usize) -> usize {
            (self.next_u64() % count as u64) as usize
        }

        fn chance(&mut self, probability: f64) -> bool {
            self.unit() < probability
        }
    }

    /// One timeline piece as the property oracle sees it: its recording, its
    /// range on the shared source clock and where it sits in output time.
    struct OraclePiece {
        recording: usize,
        source_start: f64,
        source_end: f64,
        output_start: f64,
        output_end: f64,
        timescale: f64,
    }

    impl OraclePiece {
        fn source_at(&self, output: f64) -> f64 {
            self.source_start + (output - self.output_start) * self.timescale
        }
    }

    fn oracle_pieces(timeline: &TimelineConfiguration, durations: &[f64]) -> Vec<OraclePiece> {
        let mut output = 0.0;
        timeline
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                output -= timeline
                    .effective_transition(index)
                    .map_or(0.0, |transition| transition.duration);
                let recording = segment.recording_clip as usize;
                let offset: f64 = durations[..recording].iter().sum();
                let piece = OraclePiece {
                    recording,
                    source_start: offset + segment.start,
                    source_end: offset + segment.end,
                    output_start: output,
                    output_end: output + segment.duration(),
                    timescale: segment.timescale,
                };
                output = piece.output_end;
                piece
            })
            .collect()
    }

    #[derive(Clone, Copy, Debug)]
    enum CaptionDrag {
        Start,
        End,
        Move,
    }

    struct DragCase {
        durations: Vec<f64>,
        project: ProjectConfiguration,
        id: String,
        tie: u32,
        typed: bool,
        index: usize,
        /// The item's place before the drag and where the pointer took it.
        before: (f64, f64),
        dragged: (f64, f64),
        /// A timeline drag (clamped as it goes), or times written straight
        /// through, as typed-in times are.
        drag: Option<CaptionDrag>,
    }

    /// A random timeline of one to four recordings (random trims, held tails
    /// past the media end, clips split at the playhead, repeated and
    /// reordered pieces, crossfades, other speeds) with a caption tied to one
    /// of its pieces, and a random drag of one of the places it shows.
    fn random_drag_case(rng: &mut Rng) -> Option<DragCase> {
        // Times on a 1/8 s grid (exact in f32), on a 0.1 s grid (as a
        // playhead split at 3.7 s is, not exact in f32), or anywhere.
        let grid = rng.below(3);
        let snap = |time: f64| match grid {
            0 => (time * 8.0).round() / 8.0,
            1 => (time * 10.0).round() / 10.0,
            _ => time,
        };
        let recordings = 1 + rng.below(4);
        let durations: Vec<f64> = (0..recordings)
            .map(|_| snap(rng.between(2.0, 12.0)))
            .collect();
        let mut segments: Vec<(usize, f64, f64, f64)> = Vec::new();
        for _ in 0..1 + rng.below(5) {
            if !segments.is_empty() && rng.chance(0.25) {
                let copy = segments[rng.below(segments.len())];
                segments.push(copy);
                continue;
            }
            let recording = rng.below(recordings);
            let duration = durations[recording];
            let start = snap(rng.between(0.0, duration - 1.0));
            let end = if rng.chance(0.4) {
                snap(duration + rng.between(0.5, 6.0))
            } else {
                snap(rng.between(start + 0.5, duration))
            };
            if end <= start {
                return None;
            }
            let timescale = if rng.chance(0.15) {
                [0.5, 2.0][rng.below(2)]
            } else {
                1.0
            };
            segments.push((recording, start, end, timescale));
        }
        if rng.chance(0.5) {
            segments.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        }
        // A clip split in two at the playhead.
        if rng.chance(0.4) {
            let index = rng.below(segments.len());
            let (recording, start, end, timescale) = segments[index];
            let split = snap(rng.between(start + 0.1, end - 0.1));
            if start < split && split < end {
                segments[index].2 = split;
                segments.insert(index + 1, (recording, split, end, timescale));
            }
        }
        let mut transitions = Vec::new();
        for index in 1..segments.len() {
            if rng.chance(0.25) {
                transitions.push(serde_json::json!({
                    "segmentIndex": index,
                    "type": "cross-fade",
                    "duration": snap(rng.between(0.25, 1.5))
                }));
            }
        }

        let (recording, piece_start, piece_end, _) = segments[rng.below(segments.len())];
        let offset: f64 = durations[..recording].iter().sum();
        let start = snap(rng.between(piece_start, piece_end - 0.25));
        let end = snap((start + rng.between(0.2, 2.0)).min(piece_end));
        if end <= start {
            return None;
        }
        let (start, end) = ((offset + start) as f32, (offset + end) as f32);
        let typed = rng.chance(0.7);
        let mut tied = if typed {
            let mut segment = caption("caption-tied", start, end, &[]);
            segment.text = "typed".into();
            segment
        } else {
            let count = 1 + rng.below(3);
            let step = (end - start) / count as f32;
            let words: Vec<_> = (0..count)
                .map(|index| {
                    let word_start = start + step * index as f32;
                    ("spoken", word_start + step * 0.1, word_start + step * 0.9)
                })
                .collect();
            caption("spoken", start, end, &words)
        };
        tied.recording_clip = Some(recording as u32);
        let id = tied.id.clone();

        let mut project = held_tail_project(
            serde_json::json!({
                "segments": segments
                    .iter()
                    .map(|(recording, start, end, timescale)| serde_json::json!({
                        "recordingSegment": recording,
                        "timescale": timescale,
                        "start": start,
                        "end": end
                    }))
                    .collect::<Vec<_>>(),
                "transitions": transitions,
                "zoomSegments": []
            }),
            vec![tied],
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let timeline = project.timeline.as_ref()?;
        let shown: Vec<usize> = timeline
            .caption_segments
            .iter()
            .enumerate()
            // Long enough to grab: f32 rounding can leave a sliver where a
            // caption's end peeks past a piece's edge.
            .filter(|(_, item)| source_caption_id(&item.id) == id && item.end - item.start > 0.01)
            .map(|(index, _)| index)
            .collect();
        if shown.is_empty() {
            return None;
        }
        let index = shown[rng.below(shown.len())];
        let item = &timeline.caption_segments[index];
        let before = (item.start, item.end);
        let total = timeline.duration();
        let (drag, dragged) = match rng.below(4) {
            0 => (
                CaptionDrag::Start,
                (snap(rng.between(0.0, before.1 - 0.05)), before.1),
            ),
            1 => (
                CaptionDrag::End,
                (before.0, snap(rng.between(before.0 + 0.05, total))),
            ),
            2 => {
                let shift = snap(rng.between(-before.0, total - before.1));
                (CaptionDrag::Move, (before.0 + shift, before.1 + shift))
            }
            _ => {
                let start = snap(rng.between(0.0, total - 0.1));
                (
                    CaptionDrag::Move,
                    (start, snap(rng.between(start + 0.05, total))),
                )
            }
        };
        if dragged.0 >= dragged.1 {
            return None;
        }
        Some(DragCase {
            durations,
            project,
            id,
            tie: recording as u32,
            typed,
            index,
            before,
            dragged,
            drag: rng.chance(0.75).then_some(drag),
        })
    }

    /// Where the timeline drag leaves the item: its bounds narrowed to the
    /// tied caption's clip piece, as `EditorWindow` arms them, otherwise free.
    fn dragged_item(case: &DragCase, project: &ProjectConfiguration) -> (f64, f64) {
        let (Some(drag), Some(window)) = (
            case.drag,
            tied_caption_window(project, case.index, &case.durations),
        ) else {
            return case.dragged;
        };
        let free = crate::editor_edits::DragBounds {
            min: -1e9,
            max: 1e9,
        };
        let (before, dragged) = (case.before, case.dragged);
        match drag {
            CaptionDrag::Start => (
                crate::editor_edits::window_trim_start_bounds(window, free).clamp(dragged.0),
                before.1,
            ),
            CaptionDrag::End => (
                before.0,
                crate::editor_edits::window_trim_end_bounds(window, free).clamp(dragged.1),
            ),
            CaptionDrag::Move => {
                let shift = crate::editor_edits::window_move_bounds(window, before, free)
                    .clamp(dragged.0 - before.0);
                (before.0 + shift, before.1 + shift)
            }
        }
    }

    /// Drags the case's caption and checks the result against an oracle
    /// built from the timeline alone:
    /// 1. it stays one caption, tied to its clip, never saved reversed or
    ///    empty;
    /// 2. it is saved at the drag clamped to the piece of its clip the item
    ///    was drawn through (found by where that piece shows the caption);
    ///    clamped to nothing, it stays where it was;
    /// 3. it shows only over its own recording, there where the clamped
    ///    drag is, and elsewhere only where its own footage repeats;
    /// 4. every word keeps showing over the recording it did.
    fn check_tied_drag(case: &DragCase) -> Result<(), String> {
        const TOLERANCE: f64 = 2e-3;
        let durations = &case.durations[..];
        let mut project = case.project.clone();
        let timeline = project.timeline.clone().unwrap();
        let pieces = oracle_pieces(&timeline, durations);
        let source = project.captions.as_ref().unwrap().segments[0].clone();
        let own: Vec<&OraclePiece> = pieces
            .iter()
            .filter(|piece| piece.recording == case.tie as usize)
            .collect();
        // The piece the dragged item is drawn through: the one of its clip
        // that shows the saved caption (its text range, or its words) right
        // where the item was.
        let near = |a: f64, b: f64| (a - b).abs() <= TOLERANCE;
        let spans: Vec<(f64, f64)> = if source.words.is_empty() {
            vec![(f64::from(source.start), f64::from(source.end))]
        } else {
            source
                .words
                .iter()
                .map(|word| {
                    let end = word.end.min(word.start + MAX_CAPTION_WORD_DURATION);
                    (f64::from(word.start), f64::from(end))
                })
                .collect()
        };
        let (before, dragged) = (case.before, case.dragged);
        // Two pieces can draw it at the same place (repeated footage meeting
        // in a crossfade); either one is the item's.
        let drawn: Vec<&OraclePiece> = own
            .iter()
            .copied()
            .filter(|piece| {
                let output =
                    |time: f64| piece.output_start + (time - piece.source_start) / piece.timescale;
                let shown: Vec<(f64, f64)> = spans
                    .iter()
                    .map(|&(start, end)| (start.max(piece.source_start), end.min(piece.source_end)))
                    .filter(|(start, end)| start < end)
                    .collect();
                match (shown.first(), shown.last()) {
                    (Some(first), Some(last)) => {
                        near(output(first.0), before.0) && near(output(last.1), before.1)
                    }
                    _ => false,
                }
            })
            .collect();
        let clamp_to =
            |piece: &OraclePiece, time: f64| time.clamp(piece.output_start, piece.output_end);
        let expect = |piece: &OraclePiece| {
            Some(match case.drag {
                Some(CaptionDrag::Start) => (clamp_to(piece, dragged.0), before.1),
                Some(CaptionDrag::End) => (before.0, clamp_to(piece, dragged.1)),
                Some(CaptionDrag::Move) => {
                    let shift = (dragged.0 - before.0)
                        .max(piece.output_start - before.0)
                        .min(piece.output_end - before.1);
                    (before.0 + shift, before.1 + shift)
                }
                None => (clamp_to(piece, dragged.0), clamp_to(piece, dragged.1)),
            })
            .filter(|(start, end)| end - start > MIN_TIED_CAPTION_SECS + 1e-6)
        };

        let item = dragged_item(case, &project);
        let edited = &mut project.timeline.as_mut().unwrap().caption_segments[case.index];
        (edited.start, edited.end) = item;
        write_caption_edit_to_source(&mut project, case.index, durations);
        cap_project::synchronize_captions(&mut project, durations);

        let part_prefix = format!("{}-", case.id);
        let saved: Vec<&CaptionSegment> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .filter(|segment| segment.id == case.id || segment.id.starts_with(&part_prefix))
            .collect();
        let [caption] = saved[..] else {
            return Err(format!("1: saved as {} captions", saved.len()));
        };
        if caption.recording_clip != Some(case.tie) {
            return Err(format!(
                "1: tie {:?}, was {}",
                caption.recording_clip, case.tie
            ));
        }
        if caption.start >= caption.end || caption.start.is_nan() || caption.end.is_nan() {
            return Err(format!("1: saved reversed {caption:?}"));
        }

        let (saved_start, saved_end) = (f64::from(caption.start), f64::from(caption.end));
        let unchanged = (caption.start, caption.end) == (source.start, source.end);
        let matches = |piece: &OraclePiece| match expect(piece) {
            Some((start, end)) => {
                near(saved_start, piece.source_at(start)) && near(saved_end, piece.source_at(end))
            }
            None => unchanged,
        };
        let expected = match drawn.iter().copied().find(|piece| matches(piece)) {
            Some(piece) => expect(piece),
            None if drawn.is_empty() && unchanged => None,
            None => {
                let wanted: Vec<_> = drawn.iter().map(|piece| expect(piece)).collect();
                return Err(format!(
                    "2: saved {saved_start:.4}..{saved_end:.4}, drag clamped to {wanted:?}"
                ));
            }
        };

        let shown: Vec<(f64, f64)> = project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .filter(|item| source_caption_id(&item.id) == case.id)
            .map(|item| (item.start, item.end))
            .collect();
        for &(start, end) in &shown {
            let on_own = own.iter().any(|piece| {
                piece.output_start - TOLERANCE <= start && end <= piece.output_end + TOLERANCE
            });
            if !on_own {
                return Err(format!(
                    "3: shown at {start:.4}..{end:.4} off its recording"
                ));
            }
        }
        if case.typed
            && let Some((start, end)) = expected
            && !shown
                .iter()
                .any(|&(shown_start, shown_end)| near(shown_start, start) && near(shown_end, end))
        {
            return Err(format!(
                "3: not shown at the clamped drag {start:.4}..{end:.4}: {shown:?}"
            ));
        }

        let word_recordings = |word: &CaptionWord, tie: Option<u32>| {
            let (start, end) = (f64::from(word.start), f64::from(word.end));
            pieces
                .iter()
                .filter(|piece| {
                    let reach_end = match tie {
                        Some(tie) if tie as usize == piece.recording => piece.source_end,
                        Some(_) => return false,
                        None if piece.recording + 1 < durations.len() => {
                            let media_end: f64 = durations[..=piece.recording].iter().sum();
                            piece.source_end.min(media_end)
                        }
                        None => piece.source_end,
                    };
                    start.max(piece.source_start) < end.min(reach_end) - 1e-6
                })
                .map(|piece| piece.recording)
                .collect::<std::collections::BTreeSet<_>>()
        };
        for word in &caption.words {
            let Some(before) = source.words.iter().find(|before| {
                (before.text.as_str(), before.start, before.end)
                    == (word.text.as_str(), word.start, word.end)
            }) else {
                continue;
            };
            let (was, now) = (
                word_recordings(before, source.recording_clip),
                word_recordings(word, caption.recording_clip),
            );
            if !was.is_empty() && was != now {
                return Err(format!("4: word {word:?} moved from {was:?} to {now:?}"));
            }
        }
        Ok(())
    }

    // Seeded random timelines, every tied caption drag checked against the
    // oracle above. Failures print with the seed that reproduces them;
    // CAP_TIED_DRAG_SEED dumps one case, CAP_TIED_DRAG_CASES and
    // CAP_TIED_DRAG_BASE (hex) run more.
    #[test]
    fn tied_caption_drags_stay_on_their_clip_piece() {
        let hex = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|value| u64::from_str_radix(value.trim_start_matches("0x"), 16).unwrap())
        };
        let cases = hex("CAP_TIED_DRAG_CASES").map_or(20_000, |cases| cases as usize);
        let mut rng = Rng(hex("CAP_TIED_DRAG_BASE").unwrap_or(0x4308));
        let (mut checked, mut failures) = (0, Vec::new());
        while checked < cases {
            let seed = rng.next_u64();
            let Some(case) = random_drag_case(&mut Rng(seed)) else {
                continue;
            };
            checked += 1;
            if let Err(failure) = check_tied_drag(&case) {
                failures.push(format!("seed {seed:#x}: {failure}"));
            }
        }
        let mut kinds = std::collections::BTreeMap::<String, usize>::new();
        for failure in &failures {
            let kind = failure.split(": ").nth(1).unwrap_or_default();
            *kinds.entry(kind.to_string()).or_default() += 1;
        }
        println!(
            "tied drag property: {checked} cases, {} failures {kinds:?}",
            failures.len()
        );
        if let Some(seed) = hex("CAP_TIED_DRAG_SEED") {
            let case = random_drag_case(&mut Rng(seed)).unwrap();
            let timeline = case.project.timeline.as_ref().unwrap();
            println!(
                "durations {:?}\nsegments {}\ntransitions {}\ncaptions {}\nitem {} {:?} drag {:?} to {:?}\n{:?}",
                case.durations,
                serde_json::to_string(&timeline.segments).unwrap(),
                serde_json::to_string(&timeline.transitions).unwrap(),
                serde_json::to_string(&case.project.captions.as_ref().unwrap().segments).unwrap(),
                case.index,
                case.before,
                case.drag,
                case.dragged,
                check_tied_drag(&case)
            );
        }
        assert!(
            failures.is_empty(),
            "{} of {checked} cases fail:\n{}",
            failures.len(),
            kinds
                .keys()
                .flat_map(|kind| failures
                    .iter()
                    .filter(|f| f.contains(kind.as_str()))
                    .take(3))
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn retyping_a_cleared_transcribed_caption_brings_its_words_back() {
        let mut project = ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [{ "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: vec![caption(
                    "segment-0",
                    1.0,
                    3.0,
                    &[("hello", 1.0, 2.0), ("world", 2.0, 3.0)],
                )],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let durations = [10.0];
        cap_project::synchronize_captions(&mut project, &durations);

        project.timeline.as_mut().unwrap().caption_segments[0].text = String::new();
        write_caption_edit_to_source(&mut project, 0, &durations);
        assert!(
            project.captions.as_ref().unwrap().segments[0]
                .words
                .is_empty()
        );

        project.timeline.as_mut().unwrap().caption_segments[0].text = "fresh take".into();
        write_caption_edit_to_source(&mut project, 0, &durations);

        let words: Vec<String> =
            crate::transcript::model::flatten_words(project.captions.as_ref().unwrap())
                .into_iter()
                .map(|word| word.text)
                .collect();
        assert_eq!(words, ["fresh", "take"]);
    }

    #[test]
    fn apply_caption_result_enables_captions_and_derives_the_track() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": []
            }
        }))
        .unwrap();
        project.captions = Some(CaptionsData {
            segments: Vec::new(),
            settings: CaptionSettings {
                enabled: false,
                size: 72,
                ..CaptionSettings::default()
            },
            source_timed: false,
        });

        apply_caption_result(
            &mut project,
            vec![caption("segment-0-0", 1.0, 2.0, &[("hello", 1.0, 2.0)])],
            "auto",
            &[10.0],
            10.0,
        );

        let captions = project.captions.as_ref().unwrap();
        assert!(captions.settings.enabled);
        // Existing style settings survive the regenerate.
        assert_eq!(captions.settings.size, 72);
        assert!(captions.source_timed);
        assert_eq!(captions.segments.len(), 1);

        let track = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(track.len(), 1);
        assert_eq!(track[0].id, "segment-0-0");
        assert_eq!(track[0].text, "hello");
    }

    fn cut_project() -> ProjectConfiguration {
        let mut project = ProjectConfiguration::default();
        apply_caption_result(
            &mut project,
            vec![caption(
                "segment-0",
                1.0,
                3.0,
                &[("so", 1.0, 1.4), ("um", 1.4, 2.0), ("yes", 2.0, 3.0)],
            )],
            "en",
            &[10.0],
            10.0,
        );
        let timeline = project.timeline.as_mut().unwrap();
        let mut tail = timeline.segments[0].clone();
        timeline.segments[0].end = 1.4;
        tail.start = 2.0;
        timeline.segments.push(tail);
        project
    }

    #[test]
    fn a_refinement_landing_after_a_cut_keeps_the_cut_and_uses_the_refined_times() {
        let mut project = cut_project();
        let clips_before = project.timeline.as_ref().unwrap().segments.clone();
        let input = project.captions.as_ref().unwrap().segments.clone();
        let refined_segments = vec![caption(
            "segment-0",
            1.05,
            2.6,
            &[("so", 1.05, 1.3), ("um", 1.5, 1.8), ("yes", 2.1, 2.6)],
        )];
        let refined = RefinedCaptions::new(&input, refined_segments.clone());

        assert!(apply_refined_captions(&mut project, &refined, &[10.0]));

        let timeline = project.timeline.as_ref().unwrap();
        assert_eq!(timeline.segments.len(), clips_before.len());
        for (after, before) in timeline.segments.iter().zip(&clips_before) {
            assert_eq!((after.start, after.end), (before.start, before.end));
        }
        let captions = &project.captions.as_ref().unwrap().segments;
        assert_eq!(captions[0].words[0].start, 1.05);
        assert_eq!(captions[0].words[2].end, 2.6);
        let mut expected = timeline.clone();
        expected.caption_segments =
            derive_caption_track_segments(&refined_segments, timeline, &[10.0]);
        let derived = |segments: &[cap_project::CaptionTrackSegment]| -> Vec<(String, f32, f32)> {
            segments
                .iter()
                .flat_map(|segment| &segment.words)
                .map(|word| (word.text.clone(), word.start, word.end))
                .collect()
        };
        assert_eq!(
            derived(&timeline.caption_segments),
            derived(&expected.caption_segments)
        );
        assert!(
            timeline
                .caption_segments
                .iter()
                .flat_map(|segment| &segment.words)
                .all(|word| word.text != "um"),
            "the cut word stays cut"
        );
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    #[test]
    fn update_note_shows_only_for_the_old_recommended_download() {
        let root = tempfile::tempdir().unwrap();
        let install = |dir: &str, files: &[&str]| {
            let dir = root.path().join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            for file in files {
                std::fs::write(dir.join(file), b"x").unwrap();
            }
            dir
        };
        let old = install(
            "old/parakeet-best",
            &[
                "encoder-model.int8.onnx",
                "decoder_joint-model.int8.onnx",
                "vocab.txt",
            ],
        );
        let current = install(
            "current/parakeet-best",
            &[
                "encoder-model.onnx",
                "decoder_joint-model.int8.onnx",
                "vocab.txt",
            ],
        );

        assert!(parakeet_model_outdated(&old));
        assert!(!parakeet_model_outdated(&current));
        assert!(!parakeet_model_outdated(
            &root.path().join("fresh/parakeet-best")
        ));
        assert!(!parakeet_model_outdated(&install(
            "empty/parakeet-best",
            &[]
        )));
    }

    #[test]
    fn hearing_no_speech_is_an_empty_state_not_an_error() {
        let path = PathBuf::from("/tmp/cap-no-speech-state-test.cap");
        assert!(begin_generation(&path));
        finish_generation_without_speech(&path);
        let snapshot = ui_snapshot(&path);
        assert!(snapshot.no_speech && !snapshot.generating);
        assert_eq!(snapshot.generation_error, None);

        assert!(begin_generation(&path));
        assert!(!ui_snapshot(&path).no_speech);
        finish_generation(&path, Some("boom".to_string()));
        let snapshot = ui_snapshot(&path);
        assert!(!snapshot.no_speech);
        assert_eq!(snapshot.generation_error.as_deref(), Some("boom"));
        finish_generation(&path, None);
    }

    #[test]
    fn re_transcribing_or_closing_stops_a_running_refinement() {
        let path = PathBuf::from("/tmp/cap-refinement-cancel-test.cap");
        let stop = begin_refinement(&path).expect("free slot");
        assert!(
            begin_refinement(&path).is_none(),
            "one refinement per project"
        );
        assert!(ui_snapshot(&path).refining);
        assert!(begin_generation(&path));
        assert!(stop.load(Ordering::Relaxed));
        assert!(!ui_snapshot(&path).refining);
        finish_generation(&path, None);

        let stop = begin_refinement(&path).expect("free again");
        cancel_refinement(&path);
        assert!(stop.load(Ordering::Relaxed));
        let next = begin_refinement(&path).expect("free after cancel");
        finish_refinement(&path, &stop);
        assert!(
            ui_snapshot(&path).refining,
            "a stale finish leaves the new run alone"
        );
        finish_refinement(&path, &next);
        assert!(!ui_snapshot(&path).refining);
    }

    #[test]
    fn a_refinement_request_persists_until_it_is_cleared() {
        let project = tempfile::tempdir().unwrap();
        assert!(refinement_request(project.path()).is_none());
        let request = RefinementRequest::new("best", "en", &[0.0..12.5, 20.0..30.0]);
        save_refinement_request(project.path(), &request).unwrap();
        assert_eq!(refinement_request(project.path()), Some(request));
        clear_refinement_request(project.path());
        assert!(refinement_request(project.path()).is_none());
        clear_refinement_request(project.path());
    }

    #[test]
    fn a_refinement_keeps_caption_edits_made_while_it_ran() {
        let mut project = cut_project();
        let input = project.captions.as_ref().unwrap().segments.clone();
        project.captions.as_mut().unwrap().segments[0].words[2].text = "yeah".to_string();
        let refined = RefinedCaptions::new(
            &input,
            vec![caption(
                "segment-0",
                0.6,
                2.6,
                &[
                    ("uh", 0.6, 0.9),
                    ("so", 1.05, 1.3),
                    ("um", 1.5, 1.8),
                    ("yes", 2.1, 2.6),
                ],
            )],
        );

        assert!(apply_refined_captions(&mut project, &refined, &[10.0]));

        let words = &project.captions.as_ref().unwrap().segments[0].words;
        let words: Vec<(&str, f32, f32)> = words
            .iter()
            .map(|word| (word.text.as_str(), word.start, word.end))
            .collect();
        assert_eq!(
            words,
            vec![("so", 1.05, 1.3), ("um", 1.5, 1.8), ("yeah", 2.1, 2.6)]
        );
    }

    #[test]
    fn a_refinement_moves_caption_words_corrected_into_one() {
        let input = vec![caption(
            "segment-0",
            1.0,
            2.3,
            &[("so", 1.0, 1.4), ("it", 2.0, 2.1), ("'s", 2.1, 2.3)],
        )];
        let mut project = ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!({
                "segments": [{ "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": []
            }))),
            captions: Some(CaptionsData {
                segments: input.clone(),
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let words = &mut project.captions.as_mut().unwrap().segments[0].words;
        words.truncate(1);
        words.push(CaptionWord {
            text: "its".into(),
            start: 2.0,
            end: 2.3,
        });
        let refined = RefinedCaptions::new(
            &input,
            vec![caption(
                "segment-0",
                1.05,
                2.25,
                &[("so", 1.05, 1.3), ("it", 2.05, 2.15), ("'s", 2.15, 2.25)],
            )],
        );

        assert!(apply_refined_captions(&mut project, &refined, &[10.0]));

        let words: Vec<(&str, f32, f32)> = project.captions.as_ref().unwrap().segments[0]
            .words
            .iter()
            .map(|word| (word.text.as_str(), word.start, word.end))
            .collect();
        assert_eq!(words, [("so", 1.05, 1.3), ("its", 2.05, 2.25)]);
    }

    #[test]
    fn a_refinement_leaves_a_word_retimed_by_hand_where_it_was_put() {
        let mut project = cut_project();
        let input = project.captions.as_ref().unwrap().segments.clone();
        let word = &mut project.captions.as_mut().unwrap().segments[0].words[2];
        (word.text, word.start, word.end) = ("yeah".to_string(), 2.2, 2.9);
        let refined = RefinedCaptions::new(
            &input,
            vec![caption(
                "segment-0",
                0.6,
                2.6,
                &[("so", 1.05, 1.3), ("um", 1.5, 1.8), ("yes", 2.1, 2.6)],
            )],
        );

        assert!(apply_refined_captions(&mut project, &refined, &[10.0]));

        let last = project.captions.as_ref().unwrap().segments[0]
            .words
            .last()
            .map(|word| (word.text.clone(), word.start, word.end));
        assert_eq!(last, Some(("yeah".to_string(), 2.2, 2.9)));
    }

    #[test]
    fn fillers_count_as_english_only_when_the_language_allows_it() {
        let words = [
            ("Er", 0.0, 0.3),
            ("ist", 0.3, 0.5),
            ("in", 0.5, 0.7),
            ("Berlin", 0.7, 1.2),
        ];
        let filler_language = |language: &str| {
            let mut project = ProjectConfiguration::default();
            apply_caption_result(
                &mut project,
                vec![caption("segment-0-0", 0.0, 1.2, &words)],
                language,
                &[10.0],
                10.0,
            );
            project.captions.unwrap().settings.filler_language
        };

        assert_eq!(filler_language("de"), None);
        assert_eq!(filler_language("en"), Some("en".to_string()));
    }

    #[test]
    fn apply_caption_result_synthesises_a_timeline_when_missing() {
        let mut project = ProjectConfiguration::default();

        apply_caption_result(
            &mut project,
            vec![caption("segment-0-0", 1.0, 2.0, &[("hello", 1.0, 2.0)])],
            "auto",
            &[10.0],
            10.0,
        );

        let timeline = project.timeline.as_ref().unwrap();
        assert_eq!(timeline.segments.len(), 1);
        assert!((timeline.segments[0].end - 10.0).abs() < 1e-6);
        assert_eq!(timeline.caption_segments.len(), 1);
    }

    #[test]
    fn generation_error_messages_match_the_web_mapping() {
        assert_eq!(
            caption_generation_error_message("No audio stream found in x"),
            "No audio found in the video file"
        );
        assert_eq!(
            caption_generation_error_message("Model file not found at path: /x"),
            "Caption model not found. Please download it first"
        );
        assert_eq!(caption_generation_error_message("boom"), "boom");
    }

    #[test]
    fn hardware_sha256_matches_sha2_across_sizes_and_corruption() {
        use sha2::Digest as _;

        let dir = tempfile::tempdir().unwrap();
        let ref_hex = |data: &[u8]| -> String {
            let digest: [u8; 32] = sha2::Sha256::digest(data).into();
            sha256::to_hex(&digest)
        };

        let sizes = [
            0usize,
            1,
            63,
            64,
            65,
            4095,
            4096,
            65_537,
            sha256::FILE_BUFFER_BYTES - 1,
            sha256::FILE_BUFFER_BYTES,
            sha256::FILE_BUFFER_BYTES + 1,
            2 * sha256::FILE_BUFFER_BYTES + 1_048_581,
        ];
        for size in sizes {
            let mut data = vec![0u8; size];
            let mut state = (size as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A;
            for chunk in data.chunks_mut(8) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let bytes = state.to_le_bytes();
                chunk.copy_from_slice(&bytes[..chunk.len()]);
            }
            let expected = ref_hex(&data);
            let path = dir.path().join(format!("sample-{size}.bin"));
            std::fs::write(&path, &data).unwrap();

            assert_eq!(
                sha256::file_hex(&path).unwrap(),
                expected,
                "file_hex mismatch for {size} bytes"
            );

            let mut streaming = sha256::Hasher::new();
            let mut offset = 0usize;
            for step in [7usize, 64, 4093, 65_536, 1_000_003] {
                if offset >= data.len() {
                    break;
                }
                let end = (offset + step).min(data.len());
                streaming.update(&data[offset..end]);
                offset = end;
            }
            if offset < data.len() {
                streaming.update(&data[offset..]);
            }
            assert_eq!(
                streaming.finalize_hex(),
                expected,
                "streaming mismatch for {size} bytes"
            );

            if !data.is_empty() {
                let mut corrupted = data;
                let mid = corrupted.len() / 2;
                corrupted[mid] ^= 0x01;
                std::fs::write(&path, &corrupted).unwrap();
                assert_ne!(
                    sha256::file_hex(&path).unwrap(),
                    expected,
                    "corrupted {size}-byte file must not match original digest"
                );
            }
        }

        let stop = AtomicBool::new(true);
        let mut cursor = std::io::Cursor::new(vec![42u8; 64 * 1024]);
        let mut hasher = sha256::Hasher::new();
        let err = hasher
            .update_reader_cancellable(&mut cursor, 4096, Some(&stop))
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    }

    #[test]
    fn in_memory_resample_matches_wav_disk_round_trip_bit_for_bit() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();

        for count in [0usize, 1, 511, 1024, 1025, 48_000, 48_000 * 3 + 777] {
            let input: Vec<f32> = (0..count)
                .map(|i| {
                    let t = i as f32 / DECODE_SAMPLE_RATE as f32;
                    0.45 * (t * 440.0 * std::f32::consts::TAU).sin()
                        + 0.25 * (t * 1137.0 * std::f32::consts::TAU).cos()
                })
                .collect();

            let in_memory = resample_48k_to_16k_mono(&input).unwrap();
            let wav_path = dir.path().join(format!("roundtrip-{count}.wav"));
            write_wav_16k_mono(&input, &wav_path).unwrap();
            let from_disk = read_wav_16k_mono(&wav_path).unwrap();

            assert_eq!(
                in_memory.len(),
                from_disk.len(),
                "sample count mismatch for {count} input samples"
            );
            for (idx, (a, b)) in in_memory.iter().zip(&from_disk).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "bit mismatch at sample {idx} for {count} input samples: {a} vs {b}"
                );
            }
        }
    }

    #[test]
    fn recent_transcription_audio_handoff_reuses_consumes_and_invalidates_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("demo.cap");
        std::fs::create_dir_all(&project).unwrap();
        let audio_file = project.join("audio.ogg");
        std::fs::write(&audio_file, b"original-audio-bytes").unwrap();
        let stamp = FileStamp::read_regular(&audio_file).unwrap();
        let ranges = [0.0..5.0];
        let durations = [5.0];

        clear_recent_transcription_audio();
        store_recent_transcription_audio(
            &project,
            &ranges,
            &durations,
            PreparedTranscriptionAudio {
                samples: vec![0.25, -0.5, 0.75],
                offsets: vec![TranscriptionAudioOffset {
                    concatenated_start: 0.0,
                    source_start: 0.0,
                    length: 5.0,
                }],
                audio_stamps: Some(vec![(audio_file.clone(), stamp)]),
            },
        );
        let taken = take_recent_transcription_audio(&project, &ranges, &durations)
            .expect("matching recent audio should hit");
        assert_eq!(taken.samples, vec![0.25, -0.5, 0.75]);
        assert!(
            take_recent_transcription_audio(&project, &ranges, &durations).is_none(),
            "recent audio handoff is one-shot"
        );

        store_recent_transcription_audio(
            &project,
            &ranges,
            &durations,
            PreparedTranscriptionAudio {
                samples: vec![0.1],
                offsets: vec![],
                audio_stamps: Some(vec![(audio_file.clone(), stamp)]),
            },
        );
        std::fs::write(&audio_file, b"modified-audio-bytes-now").unwrap();
        assert!(
            take_recent_transcription_audio(&project, &ranges, &durations).is_none(),
            "modified audio file must invalidate recent handoff"
        );

        let updated_stamp = FileStamp::read_regular(&audio_file).unwrap();
        store_recent_transcription_audio(
            &project,
            &ranges,
            &durations,
            PreparedTranscriptionAudio {
                samples: vec![0.2],
                offsets: vec![],
                audio_stamps: Some(vec![(audio_file, updated_stamp)]),
            },
        );
        clear_recent_transcription_audio_for(&project);
        assert!(take_recent_transcription_audio(&project, &ranges, &durations).is_none());

        let updated_stamp = FileStamp::read_regular(&project.join("audio.ogg")).unwrap();
        {
            let mut guard = RECENT_TRANSCRIPTION_AUDIO
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = Some(RecentTranscriptionAudio {
                key: RecentAudioKey::new(&project, &ranges, &durations),
                audio: PreparedTranscriptionAudio {
                    samples: vec![0.3],
                    offsets: vec![],
                    audio_stamps: Some(vec![(project.join("audio.ogg"), updated_stamp)]),
                },
            });
        }
        let handle = schedule_recent_audio_release(Duration::from_millis(10)).expect("spawns");
        assert!(handle.join().expect("joins"));
        assert!(take_recent_transcription_audio(&project, &ranges, &durations).is_none());
    }

    #[test]
    fn extract_transcription_samples_matches_disk_wav_on_studio_fixture() {
        use cap_verify::{
            audio_code::AudioSource,
            fixture::{self, AudioTrackSpec, FixtureSpec, SegmentSpec, Timing, VideoTrackSpec},
        };

        let spec = FixtureSpec {
            name: "captions-pcm-parity".into(),
            segments: vec![SegmentSpec {
                display: VideoTrackSpec::new(320, 180, 30, Timing::Constant { duration: 2.0 }),
                camera: None,
                mic: Some(AudioTrackSpec {
                    source: AudioSource::Mic,
                    sample_rate: 48_000,
                    channels: 1,
                    duration: 2.0,
                    start_time: 0.0,
                }),
                system_audio: Some(AudioTrackSpec {
                    source: AudioSource::System,
                    sample_rate: 48_000,
                    channels: 2,
                    duration: 2.0,
                    start_time: 0.0,
                }),
            }],
        };
        let project = fixture::ensure_fixture(&spec, fixture::write_fixture).expect("fixture");
        let ranges = [0.25..1.75];
        let durations = [2.0];
        let stop = AtomicBool::new(false);

        let disk_samples =
            with_transcription_audio(&project, &ranges, &durations, &stop, |p, _| {
                read_wav_16k_mono(p)
            })
            .unwrap();
        let mem_audio =
            extract_transcription_samples(&project, &ranges, &durations, &stop).unwrap();

        assert_eq!(mem_audio.samples.len(), disk_samples.len());
        for (idx, (a, b)) in mem_audio.samples.iter().zip(&disk_samples).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "bit mismatch at sample {idx}");
        }
        assert!(
            mem_audio
                .audio_stamps
                .as_ref()
                .is_some_and(|stamps| !stamps.is_empty())
        );
    }
}
