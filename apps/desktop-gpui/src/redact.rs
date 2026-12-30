//! Auto redact's background work: fetching the text model once, then
//! analysing the recording on a thread of its own while the editor shows
//! what has been found so far. A recording has at most one scan: an editor
//! that opens while one runs (started when the recording stopped) watches it
//! instead of starting another.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use cap_project::{
    AutoRedactConfiguration,
    redaction::{REDACTIONS_FILE, Redactions, ScanMode, face_export_blocker},
};
use sha2::Digest;

use crate::i18n::tr;

#[cfg(target_os = "macos")]
pub(crate) mod live;

/// The model the analyser runs, by version, with each file's checksum.
pub const MODEL_VERSION: &str = "redact-v1.1";
const MODEL_BASE_URL: &str =
    "https://github.com/CapSoftware/transcription-models/releases/download/redact-v1.1";
const MODEL_FILES: &[(&str, &str)] = &[
    (
        "det.onnx",
        "ce4664924cc0977346c92a02483adc8aa46d0ca88cf4ee09b633e9a1a8b74017",
    ),
    (
        "rec.onnx",
        "301364fd2aef7dfdd378a6ab4726ac050d969f0caef46a2a27d0aabc62024b60",
    ),
    (
        "charset.txt",
        "0795eaab5495788af7cb3eedff39adf8c7eccb9a2d039a73f2cd7a9b50bde357",
    ),
    (
        "meta.json",
        "9271c7bc6c923e44fe56bf645b5fe9fea1322917428fcd576ef0d7431cd14e53",
    ),
    (
        "det.wgsl.json",
        "772ab15c0f748fb50bbf824d6aed18eb0f68f2258e31d2982be57a84e694bebf",
    ),
    (
        "det.wgsl.bin",
        "d69cd49f8b3510d12bc39e6ffdb35b3f1dec07b16934b52addeb7ca59b6382eb",
    ),
];

fn models_root() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("so.cap.desktop")
        .join("redact_models")
}

/// Where the model is, if it is on disk: `CAP_REDACT_MODEL_DIR`, a copy
/// bundled next to the app, or one fetched before.
pub fn installed_model_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CAP_REDACT_MODEL_DIR").map(PathBuf::from) {
        return dir.join("meta.json").exists().then_some(dir);
    }
    let bundled = std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        [
            dir.join("../Resources/redact-model"),
            dir.join("redact-model"),
            dir.join("../lib/cap/redact-model"),
        ]
        .into_iter()
        .find(|candidate| candidate.join("meta.json").exists())
    });
    bundled.or_else(|| {
        let dir = models_root().join(MODEL_VERSION);
        MODEL_FILES
            .iter()
            .all(|(name, _)| dir.join(name).exists())
            .then_some(dir)
    })
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// One model download at a time: scans for different recordings share the
/// staging and target folders.
static MODEL_DOWNLOAD: Mutex<()> = Mutex::new(());

/// Downloads the model into the app's data folder, checking every file,
/// and returns its folder. A scan that waited on another scan's download
/// uses that copy.
fn download_model(cancel: &AtomicBool) -> anyhow::Result<PathBuf> {
    let _download = MODEL_DOWNLOAD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(dir) = installed_model_dir() {
        return Ok(dir);
    }
    if cancel.load(Ordering::Relaxed) {
        anyhow::bail!("cancelled");
    }
    let root = models_root();
    let target = root.join(MODEL_VERSION);
    let staging = root.join(format!(".{MODEL_VERSION}-download"));
    std::fs::create_dir_all(&staging)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()?;
    for (name, sha) in MODEL_FILES {
        let path = staging.join(name);
        if path.exists() && sha256_file(&path)? == *sha {
            continue;
        }
        let url = format!("{MODEL_BASE_URL}/{name}");
        let bytes = runtime.block_on(async {
            let response = client.get(&url).send().await?.error_for_status()?;
            response.bytes().await
        })?;
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("cancelled");
        }
        let mut file = std::fs::File::create(&path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        let got = sha256_file(&path)?;
        if got != *sha {
            let _ = std::fs::remove_file(&path);
            anyhow::bail!("{name} did not match its checksum");
        }
    }
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    std::fs::rename(&staging, &target)?;
    Ok(target)
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobPhase {
    Preparing,
    Scanning,
    Done,
    TextUnavailable,
    Failed(String),
    Cancelled,
}

struct Shared {
    phase: JobPhase,
    progress: f32,
    /// Each display video's length, for the progress fraction; the editor
    /// supplies them when it attaches to a scan started without one.
    durations: Option<Vec<f64>>,
    snapshot: Option<Arc<Redactions>>,
    snapshot_generation: u64,
}

struct Scan {
    project: PathBuf,
    mode: ScanMode,
    shared: Mutex<Shared>,
    cancel: Arc<AtomicBool>,
    /// Started for a recording that just finished: it runs to the end even
    /// when no editor watches it.
    background: AtomicBool,
    watchers: AtomicUsize,
}

impl Scan {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

static SCANS: LazyLock<Mutex<HashMap<PathBuf, Weak<Scan>>>> = LazyLock::new(Default::default);

fn scan_key(project: &Path) -> PathBuf {
    std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf())
}

/// What the editor reads back on each poll.
pub struct JobUpdate {
    pub phase: JobPhase,
    pub progress: f32,
    pub snapshot: Option<Arc<Redactions>>,
}

pub struct RedactJob {
    scan: Arc<Scan>,
    seen_generation: u64,
}

impl RedactJob {
    pub fn attach_or_start(project: PathBuf, durations: Vec<f64>, mode: ScanMode) -> Self {
        let scan = scan_for(project, Some(durations), false, mode);
        scan.watchers.fetch_add(1, Ordering::AcqRel);
        Self {
            scan,
            seen_generation: 0,
        }
    }

    pub fn mode(&self) -> ScanMode {
        self.scan.mode
    }

    pub fn poll(&mut self) -> JobUpdate {
        let shared = self.scan.lock();
        let snapshot = (shared.snapshot_generation != self.seen_generation)
            .then(|| shared.snapshot.clone())
            .flatten();
        self.seen_generation = shared.snapshot_generation;
        JobUpdate {
            phase: shared.phase.clone(),
            progress: shared.progress,
            snapshot,
        }
    }

    /// Stops the scan, including one started when the recording stopped.
    pub fn cancel(&self) {
        self.scan.background.store(false, Ordering::Release);
        self.scan.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for RedactJob {
    fn drop(&mut self) {
        let last = self.scan.watchers.fetch_sub(1, Ordering::AcqRel) == 1;
        if last && !self.scan.background.load(Ordering::Acquire) {
            self.scan.cancel.store(true, Ordering::Relaxed);
        }
    }
}

pub fn start_background(project: PathBuf) {
    let Some(mode) = project_mode(&project, None) else {
        #[cfg(target_os = "macos")]
        live::discard(&project);
        return;
    };
    scan_for(project, None, true, mode);
}

/// Waits for the scan an export renders from, starting one if none runs, so
/// an export outside the editor never leaves a face visible that the scan
/// would hide.
pub async fn finish_scan(
    project: &Path,
    config: &AutoRedactConfiguration,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if face_export_blocker(project, config).is_none() {
        return Ok(());
    }
    let mode = ScanMode::for_categories(&config.categories);
    let scan = scan_for(project.to_path_buf(), None, true, mode);
    while matches!(scan.lock().phase, JobPhase::Preparing | JobPhase::Scanning) {
        if cancel.load(Ordering::Acquire) {
            return Err("Export cancelled".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    match face_export_blocker(project, config) {
        Some(_) => Err(tr::editor::redact::export_failed().into()),
        None => Ok(()),
    }
}

fn project_mode(
    project: &Path,
    presets: Option<&crate::presets::PresetsStore>,
) -> Option<ScanMode> {
    let config = std::fs::read(project.join("project-config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<cap_project::ProjectConfiguration>(&bytes).ok())
        .unwrap_or_else(cap_project::ProjectConfiguration::for_new_project);
    let config = presets
        .and_then(|store| store.apply_default(&config))
        .unwrap_or(config);
    let categories = &config.auto_redact.categories;
    (!categories.is_empty()).then(|| ScanMode::for_categories(categories))
}

#[cfg(test)]
fn is_scanning(project: &Path) -> bool {
    SCANS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&scan_key(project))
        .and_then(Weak::upgrade)
        .is_some_and(|scan| matches!(scan.lock().phase, JobPhase::Preparing | JobPhase::Scanning))
}

fn scan_for(
    project: PathBuf,
    durations: Option<Vec<f64>>,
    background: bool,
    mode: ScanMode,
) -> Arc<Scan> {
    let key = scan_key(&project);
    let mut scans = SCANS.lock().unwrap_or_else(PoisonError::into_inner);
    scans.retain(|_, scan| scan.strong_count() > 0);
    if let Some(scan) = scans.get(&key).and_then(Weak::upgrade)
        && scan.mode == mode
        && !scan.cancel.load(Ordering::Relaxed)
        && !matches!(scan.lock().phase, JobPhase::Failed(_) | JobPhase::Cancelled)
    {
        tracing::info!(background, "Auto redact joined the running scan");
        if background {
            scan.background.store(true, Ordering::Release);
        }
        if let Some(durations) = durations {
            let mut shared = scan.lock();
            if shared.durations.is_none() {
                shared.durations = Some(durations);
            }
        }
        return scan;
    }
    if let Some(older) = scans.get(&key).and_then(Weak::upgrade) {
        older.cancel.store(true, Ordering::Release);
    }
    let scan = Arc::new(Scan {
        project,
        mode,
        shared: Mutex::new(Shared {
            phase: JobPhase::Preparing,
            progress: 0.0,
            durations,
            snapshot: None,
            snapshot_generation: 0,
        }),
        cancel: Arc::new(AtomicBool::new(false)),
        background: AtomicBool::new(background),
        watchers: AtomicUsize::new(0),
    });
    scans.insert(key, Arc::downgrade(&scan));
    drop(scans);
    tracing::info!(background, "Auto redact scan started");
    let thread_scan = scan.clone();
    let spawned = std::thread::Builder::new()
        .name("cap-auto-redact".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            // Below the editor and the recorder, so playback and the next
            // recording keep their frames; the model's worker threads start
            // on this thread and inherit it on macOS and Linux.
            crate::transcription::refine::lower_thread_priority();
            let result = run(&thread_scan);
            let cancelled = thread_scan.cancel.load(Ordering::Relaxed);
            let mut shared = thread_scan.lock();
            shared.phase = match result {
                Ok(())
                    if thread_scan.mode == ScanMode::TextAndFaces
                        && shared
                            .snapshot
                            .as_ref()
                            .is_some_and(|r| r.mode == ScanMode::Faces) =>
                {
                    JobPhase::TextUnavailable
                }
                Ok(()) => JobPhase::Done,
                Err(_) if cancelled => JobPhase::Cancelled,
                Err(error) => {
                    tracing::warn!(%error, "Auto redact analysis failed");
                    JobPhase::Failed(format!("{error:#}"))
                }
            };
        });
    if let Err(error) = spawned {
        scan.lock().phase = JobPhase::Failed(error.to_string());
    }
    scan
}

/// The model of the last scan, kept loaded for two minutes so a scan right
/// after another (auto redact off and on again, the next recording) skips
/// loading it.
struct WarmModel {
    dir: PathBuf,
    model: cap_redact::OcrModel,
    generation: u64,
}

static WARM_MODEL: Mutex<Option<WarmModel>> = Mutex::new(None);
static WARM_GENERATION: AtomicU64 = AtomicU64::new(0);
const WARM_FOR: Duration = Duration::from_secs(120);

fn take_model(dir: &Path) -> anyhow::Result<cap_redact::OcrModel> {
    let warm = WARM_MODEL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    match warm {
        Some(warm) if warm.dir == dir => Ok(warm.model),
        _ => cap_redact::OcrModel::load(dir),
    }
}

fn keep_model(dir: PathBuf, model: cap_redact::OcrModel) {
    let generation = WARM_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    *WARM_MODEL.lock().unwrap_or_else(PoisonError::into_inner) = Some(WarmModel {
        dir,
        model,
        generation,
    });
    let spawned = std::thread::Builder::new()
        .name("cap-auto-redact-warm".into())
        .spawn(move || {
            std::thread::sleep(WARM_FOR);
            let mut warm = WARM_MODEL.lock().unwrap_or_else(PoisonError::into_inner);
            if warm
                .as_ref()
                .is_some_and(|warm| warm.generation == generation)
            {
                *warm = None;
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "Could not schedule the auto redact model release");
        WARM_MODEL
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

fn model_version(model_dir: Option<&Path>) -> String {
    model_dir
        .and_then(|dir| std::fs::read(dir.join("meta.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|meta| meta.get("version")?.as_str().map(str::to_string))
        .unwrap_or_else(|| MODEL_VERSION.to_string())
}

fn first_frame_fingerprint(path: &Path) -> anyhow::Result<String> {
    let mut frames = cap_redact::frames::FrameSource::open(path)?;
    let mut first = None;
    frames.for_each(|frames, frame| {
        first = Some(frames.gray(&frame.video)?);
        Ok(false)
    })?;
    let first = first.ok_or_else(|| anyhow::anyhow!("video has no frames"))?;
    Ok(cap_redact::frames::fingerprint(path, &first))
}

/// The saved scan when it already covers every segment as recorded now,
/// with this model, so opening the editor needs no model at all.
/// Whether a saved scan was made by this model and this scanner and covers
/// its segments: a scanner revision changes whenever scanning or classifying
/// changes, so a recording scanned by an older build is scanned again.
fn saved_scan_current(previous: &Redactions, model: &str, scanner: u32) -> bool {
    previous.model == model && previous.scanner == scanner && previous.is_complete()
}

fn reusable_scan(
    previous: Option<&Redactions>,
    sources: &[cap_redact::SegmentSource],
    model: &str,
) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    if !saved_scan_current(previous, model, cap_redact::SCAN_REVISION) || sources.is_empty() {
        return false;
    }
    sources.iter().all(|source| {
        previous.segment(source.index).is_some_and(|segment| {
            first_frame_fingerprint(&source.path)
                .is_ok_and(|fingerprint| fingerprint == segment.fingerprint)
        })
    })
}

fn publish(scan: &Scan, snapshot: Redactions, progress: f32) {
    let mut shared = scan.lock();
    shared.progress = progress;
    shared.snapshot = Some(Arc::new(snapshot));
    shared.snapshot_generation += 1;
}

/// A running scan's progress. While a head start is on show the scan's
/// partial results stay unseen: the head start covers the whole recording,
/// and a partial result would take masks away until the scan finished.
fn report(scan: &Scan, partial: &Redactions, progress: f32, head_start: bool) {
    if head_start {
        scan.lock().progress = progress;
    } else {
        publish(scan, partial.clone(), progress);
    }
}

fn run(scan: &Scan) -> anyhow::Result<()> {
    let project = scan.project.as_path();
    // A recording analysed while it was recorded has a head start, shown
    // until the scan of its files below replaces it.
    #[cfg(target_os = "macos")]
    let head_start = live::take(project);
    #[cfg(not(target_os = "macos"))]
    let head_start: Option<Redactions> = None;
    let cancel = &scan.cancel;
    let sources = cap_redact::segment_sources(project)?;
    let previous = Redactions::load(project);
    let installed = (scan.mode != ScanMode::Faces)
        .then(installed_model_dir)
        .flatten();
    let version = if previous
        .as_ref()
        .is_some_and(|saved| saved.mode == ScanMode::Faces)
    {
        String::new()
    } else {
        model_version(installed.as_deref())
    };
    let reusable = previous
        .as_ref()
        .filter(|saved| reusable_scan(Some(saved), &sources, &version));
    if let Some(saved) = reusable
        && saved.mode.covers(scan.mode)
    {
        tracing::info!(
            segments = sources.len(),
            "Auto redact reused the saved scan"
        );
        publish(scan, saved.clone(), 1.0);
        return Ok(());
    }
    let complement = reusable.filter(|_| scan.mode == ScanMode::TextAndFaces);
    let head_start = match complement.cloned().or(head_start) {
        Some(live) => {
            tracing::info!(
                regions = live.regions.len(),
                "Auto redact shows the live result until the scan finishes"
            );
            publish(scan, live, 0.0);
            true
        }
        None => false,
    };
    let load_text = || -> anyhow::Result<_> {
        let dir = match installed {
            Some(dir) => dir,
            None => download_model(cancel)?,
        };
        let text = take_model(&dir)?;
        Ok((dir, text))
    };
    let mode = match complement.map(|saved| saved.mode) {
        Some(ScanMode::Text) => ScanMode::Faces,
        Some(ScanMode::Faces) => ScanMode::Text,
        _ => scan.mode,
    };
    let (dir, text) = match mode {
        ScanMode::Faces => (None, None),
        _ => match load_text() {
            Ok((dir, text)) => (Some(dir), Some(text)),
            Err(error)
                if scan.mode == ScanMode::TextAndFaces && !cancel.load(Ordering::Acquire) =>
            {
                tracing::warn!(%error, "Text model unavailable, scanning faces only");
                if let Some(saved) = complement {
                    publish(scan, saved.clone(), 1.0);
                    return Ok(());
                }
                (None, None)
            }
            Err(error) => return Err(error),
        },
    };
    let mut model = cap_redact::Models::new(text, mode != ScanMode::Text)?;
    let mut stats = cap_redact::Stats::default();
    scan.lock().phase = JobPhase::Scanning;
    let mut analyzer = cap_redact::Analyzer::new(&mut model);
    analyzer.cancel = cancel.clone();
    let analyzed = analyzer.analyze(
        &sources,
        previous.as_ref(),
        |progress| {
            let fraction = scan.lock().durations.as_ref().map_or(0.0, |durations| {
                let before: f64 = durations.iter().take(progress.segment as usize).sum();
                let total: f64 = durations.iter().sum::<f64>().max(1e-3);
                ((before + progress.source_time) / total).clamp(0.0, 1.0) as f32
            });
            report(scan, progress.snapshot, fraction, head_start);
        },
        &mut stats,
    );
    drop(analyzer);
    if let (Some(dir), Some(text)) = (dir, model.into_text()) {
        keep_model(dir, text);
    }
    let mut result = analyzed?;
    if let Some(saved) = complement {
        result.mode = ScanMode::TextAndFaces;
        if saved.mode == ScanMode::Text {
            result.model.clone_from(&saved.model);
        }
        result.regions.extend_from_slice(&saved.regions);
        result.regions.sort_by(|a, b| {
            a.segment
                .cmp(&b.segment)
                .then_with(|| a.start.total_cmp(&b.start))
        });
    }
    let scans = SCANS.lock().unwrap_or_else(PoisonError::into_inner);
    anyhow::ensure!(!cancel.load(Ordering::Acquire), "cancelled");
    result
        .save(project)
        .map_err(|error| anyhow::anyhow!("save {}: {error}", REDACTIONS_FILE))?;
    drop(scans);
    tracing::info!(
        regions = result.regions.len(),
        frames = stats.frames,
        seconds = stats.total.as_secs_f64(),
        source_seconds = stats.source_seconds,
        "Auto redact analysis finished"
    );
    publish(scan, result, 1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_scan_uses_the_recording_preset_before_the_project_exists() {
        let dir = tempfile::tempdir().unwrap();
        let mut presets = crate::presets::PresetsStore::default();
        assert_eq!(
            project_mode(dir.path(), Some(&presets)),
            Some(ScanMode::Text)
        );
        let mut config = cap_project::ProjectConfiguration::for_new_project();
        config.auto_redact.categories = vec![cap_project::RedactCategory::Face];
        config.auto_redact.excluded.push("prior-face".into());
        presets.create("Faces".into(), crate::presets::preset_config(&config), true);
        assert_eq!(
            project_mode(dir.path(), Some(&presets)),
            Some(ScanMode::Faces)
        );
        let next = presets
            .apply_default(&cap_project::ProjectConfiguration::for_new_project())
            .unwrap();
        assert!(next.auto_redact.excluded.is_empty());
    }

    fn test_scan(project: &Path, background: bool) -> Arc<Scan> {
        test_scan_for(project, background, ScanMode::Text)
    }

    fn test_scan_for(project: &Path, background: bool, mode: ScanMode) -> Arc<Scan> {
        let scan = Arc::new(Scan {
            project: project.to_path_buf(),
            mode,
            shared: Mutex::new(Shared {
                phase: JobPhase::Scanning,
                progress: 0.25,
                durations: None,
                snapshot: None,
                snapshot_generation: 0,
            }),
            cancel: Arc::new(AtomicBool::new(false)),
            background: AtomicBool::new(background),
            watchers: AtomicUsize::new(0),
        });
        SCANS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(scan_key(project), Arc::downgrade(&scan));
        scan
    }

    #[test]
    fn editor_attaches_to_a_running_background_scan() {
        let dir = tempfile::tempdir().unwrap();
        let running = test_scan(dir.path(), true);
        let job = RedactJob::attach_or_start(dir.path().to_path_buf(), vec![12.0], ScanMode::Text);
        assert!(Arc::ptr_eq(&job.scan, &running));
        assert_eq!(running.lock().durations, Some(vec![12.0]));
        assert!(is_scanning(dir.path()));
        drop(job);
        assert!(!running.cancel.load(Ordering::Relaxed));

        let other = tempfile::tempdir().unwrap();
        let editor_scan = test_scan(other.path(), false);
        let job = RedactJob::attach_or_start(other.path().to_path_buf(), vec![3.0], ScanMode::Text);
        assert!(Arc::ptr_eq(&job.scan, &editor_scan));
        drop(job);
        assert!(editor_scan.cancel.load(Ordering::Relaxed));
    }

    #[tokio::test(start_paused = true)]
    async fn exports_with_faces_wait_for_the_scan_and_fail_without_one() {
        let mut config = AutoRedactConfiguration {
            enabled: true,
            categories: vec![cap_project::RedactCategory::Face],
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        for phase in [JobPhase::Done, JobPhase::Failed("no model".into())] {
            let dir = tempfile::tempdir().unwrap();
            let running = test_scan_for(dir.path(), true, ScanMode::Faces);
            let finish = async {
                if phase == JobPhase::Done {
                    Redactions {
                        version: cap_project::redaction::REDACTIONS_VERSION,
                        mode: ScanMode::Faces,
                        segments: vec![cap_project::redaction::RedactionSegment {
                            index: 0,
                            source_frames: 30,
                            fps: 30.0,
                            width: 1920,
                            height: 1080,
                            fingerprint: "1-2-3".into(),
                            complete: true,
                        }],
                        ..Default::default()
                    }
                    .save(dir.path())
                    .unwrap();
                }
                running.lock().phase = phase.clone();
            };
            let (exported, ()) = tokio::join!(finish_scan(dir.path(), &config, &cancel), finish);
            assert_eq!(exported.is_ok(), phase == JobPhase::Done, "{exported:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let _running = test_scan_for(dir.path(), true, ScanMode::Faces);
        cancel.store(true, Ordering::Release);
        assert!(finish_scan(dir.path(), &config, &cancel).await.is_err());
        config.categories = cap_project::RedactCategory::DEFAULTS.to_vec();
        assert!(finish_scan(dir.path(), &config, &cancel).await.is_ok());
    }

    /// Turning auto redact off in the editor stops a background scan too.
    #[test]
    fn cancel_stops_a_background_scan() {
        let dir = tempfile::tempdir().unwrap();
        let running = test_scan(dir.path(), true);
        let job = RedactJob::attach_or_start(dir.path().to_path_buf(), vec![1.0], ScanMode::Text);
        job.cancel();
        drop(job);
        assert!(running.cancel.load(Ordering::Relaxed));
        assert!(!running.background.load(Ordering::Relaxed));
    }

    #[test]
    fn saved_scan_needs_this_model_and_every_segment() {
        let complete = Redactions {
            version: cap_project::redaction::REDACTIONS_VERSION,
            model: "m1".into(),
            segments: vec![cap_project::redaction::RedactionSegment {
                index: 0,
                source_frames: 30,
                fps: 30.0,
                width: 1920,
                height: 1080,
                fingerprint: "1-2-3".into(),
                complete: true,
            }],
            regions: Vec::new(),
            scanner: cap_redact::SCAN_REVISION,
            mode: Default::default(),
        };
        assert!(complete.is_complete());
        assert!(!reusable_scan(None, &[], "m1"));
        assert!(!reusable_scan(Some(&complete), &[], "m1"));
        let source = cap_redact::SegmentSource {
            index: 0,
            path: PathBuf::from("/nonexistent/display.mp4"),
        };
        assert!(!reusable_scan(
            Some(&complete),
            std::slice::from_ref(&source),
            "m1"
        ));
        assert!(!reusable_scan(
            Some(&complete),
            std::slice::from_ref(&source),
            "m2"
        ));
    }

    /// A scan saved by an older scanner is not reused, even with the same
    /// model and a complete record of every segment.
    #[test]
    fn saved_scan_from_an_older_scanner_is_scanned_again() {
        let mut saved = Redactions {
            version: cap_project::redaction::REDACTIONS_VERSION,
            model: "m1".into(),
            segments: vec![cap_project::redaction::RedactionSegment {
                index: 0,
                source_frames: 30,
                fps: 30.0,
                width: 1920,
                height: 1080,
                fingerprint: "1-2-3".into(),
                complete: true,
            }],
            regions: Vec::new(),
            scanner: cap_redact::SCAN_REVISION,
            mode: Default::default(),
        };
        assert!(saved_scan_current(&saved, "m1", cap_redact::SCAN_REVISION));
        saved.scanner = cap_redact::SCAN_REVISION - 1;
        assert!(!saved_scan_current(&saved, "m1", cap_redact::SCAN_REVISION));
        let written_before_revisions: Redactions = serde_json::from_value(serde_json::json!({
            "version": cap_project::redaction::REDACTIONS_VERSION,
            "model": "m1",
            "segments": [],
            "regions": []
        }))
        .unwrap();
        assert_eq!(written_before_revisions.scanner, 0);
        assert!(!saved_scan_current(
            &written_before_revisions,
            "m1",
            cap_redact::SCAN_REVISION
        ));
    }

    #[test]
    fn a_head_start_stays_on_show_until_the_scan_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let scan = test_scan(dir.path(), true);
        let partial = Redactions::default();
        report(&scan, &partial, 0.4, true);
        {
            let shared = scan.lock();
            assert_eq!(shared.snapshot_generation, 0);
            assert!(shared.snapshot.is_none());
            assert!((shared.progress - 0.4).abs() < 1e-6);
        }
        report(&scan, &partial, 0.6, false);
        let shared = scan.lock();
        assert_eq!(shared.snapshot_generation, 1);
        assert!(shared.snapshot.is_some());
        assert!((shared.progress - 0.6).abs() < 1e-6);
    }
}
