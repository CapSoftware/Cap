mod platform;
mod policy;
#[cfg(test)]
pub(crate) mod tests;

use std::{
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Condvar, LazyLock, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use cap_export::{
    ExporterBase,
    mp4::{CachedExportOptions, Mp4ExportSettings, PrepareOutcome, PrepareProgress},
    segment_cache::SegmentCache,
};
use cap_project::ProjectConfiguration;
use gpui::{App, Context, Window};
use sha2::{Digest, Sha256};

use crate::{editor_window::EditorWindow, store};

use policy::{
    EditorConditions, PolicyAction, PolicyInputs, PolicyMachine, RunCompletion, StartReason,
    editor_blocking_reason, system_blocking_reason,
};
pub(crate) use policy::{InteractionKind, YieldReason};

pub(crate) const MAX_CACHE_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const CACHE_STALE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const OWNERS_INDEX_FILE: &str = "owners.json";
const STOP_FOR_DELETE_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_FOR_EXPORT_TIMEOUT: Duration = Duration::from_secs(10);
const SYSTEM_RECHECK_WHILE_RUNNING: Duration = Duration::from_secs(2);
const SYSTEM_BACKOFF_WHEN_BLOCKED: Duration = Duration::from_secs(15);
const EXTERNAL_ACTIVITY_POLL: Duration = Duration::from_secs(1);
const STARTUP_PURGE_DELAY: Duration = Duration::from_secs(15);
const CANCEL_POLL: Duration = Duration::from_millis(50);
const CACHE_IN_USE_POLL: Duration = Duration::from_millis(250);

static NEXT_EDITOR_ID: AtomicU64 = AtomicU64::new(1);
static EXPORT_PREFS_REVISION: AtomicU64 = AtomicU64::new(0);
static CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);
static APP_QUITTING: AtomicBool = AtomicBool::new(false);
static FOREGROUND_EXPORTS: AtomicUsize = AtomicUsize::new(0);

type GlobalWakerList = Mutex<Vec<(u64, flume::Sender<()>)>>;

static GLOBAL_ACTIVE: LazyLock<Mutex<Option<ActiveGlobalRun>>> = LazyLock::new(Default::default);
static GLOBAL_WAKERS: LazyLock<GlobalWakerList> = LazyLock::new(Default::default);
static LAST_PLAYBACK: Mutex<Option<Instant>> = Mutex::new(None);
static OWNER_INDEX_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

struct ActiveGlobalRun {
    editor_id: u64,
    project_path: PathBuf,
    cancel: Arc<AtomicBool>,
    yield_reason: Arc<Mutex<Option<YieldReason>>>,
    finished_rx: tokio::sync::watch::Receiver<bool>,
    sync_done: Arc<(Mutex<bool>, Condvar)>,
}

#[derive(Clone)]
pub(crate) struct PreparedMp4Spec {
    pub(crate) project_path: PathBuf,
    pub(crate) project: ProjectConfiguration,
    pub(crate) mp4_settings: Mp4ExportSettings,
    pub(crate) turbo: bool,
    pub(crate) enhance_quality: bool,
    pub(crate) fingerprint: u64,
}

impl PreparedMp4Spec {
    pub(crate) fn new(
        project_path: PathBuf,
        project: ProjectConfiguration,
        mp4_settings: Mp4ExportSettings,
        turbo: bool,
        enhance_quality: bool,
    ) -> Self {
        let fingerprint = spec_fingerprint(
            &project_path,
            &project,
            mp4_settings,
            turbo,
            enhance_quality,
        );
        Self {
            project_path,
            project,
            mp4_settings,
            turbo,
            enhance_quality,
            fingerprint,
        }
    }
}

fn spec_fingerprint(
    project_path: &Path,
    project: &ProjectConfiguration,
    settings: Mp4ExportSettings,
    turbo: bool,
    enhance_quality: bool,
) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(project_path.to_string_lossy().as_bytes());
    hasher.update([0]);
    if let Ok(json) = serde_json::to_vec(project) {
        hasher.update(&json);
    }
    hasher.update([0]);
    hasher.update(settings.fps.to_le_bytes());
    hasher.update(settings.resolution_base.x.to_le_bytes());
    hasher.update(settings.resolution_base.y.to_le_bytes());
    hasher.update(format!("{:?}", settings.compression).as_bytes());
    hasher.update([0]);
    match settings.custom_bpp {
        Some(bpp) => {
            hasher.update([1]);
            hasher.update(bpp.to_bits().to_le_bytes());
        }
        None => hasher.update([0]),
    }
    hasher.update([
        u8::from(settings.force_ffmpeg_decoder),
        u8::from(settings.optimize_filesize),
        u8::from(turbo),
        u8::from(enhance_quality),
    ]);
    let digest = hasher.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap_or([0; 8]))
}

pub(crate) fn export_cache_dir() -> PathBuf {
    export_cache_dir_for(cap_cli_install::app_data_override(), cfg!(test))
}

fn export_cache_dir_for(app_data_override: Option<PathBuf>, is_test: bool) -> PathBuf {
    if let Some(dir) = app_data_override {
        return dir.join("export-segment-cache");
    }
    if is_test {
        return store::app_data_dir().join("export-segment-cache");
    }
    dirs::cache_dir().map_or_else(
        || store::app_data_dir().join("export-segment-cache"),
        |base| base.join("so.cap.desktop.gpui").join("export-segments"),
    )
}

fn cache_budget_bytes(free_bytes: u64, used_bytes: u64) -> u64 {
    let budget = (free_bytes.saturating_add(used_bytes) / 20).min(MAX_CACHE_BUDGET_BYTES);
    if free_bytes < policy::MIN_FREE_DISK_BYTES {
        budget.min(used_bytes)
    } else {
        budget
    }
}

pub(crate) fn open_cache_for_export(project_path: &Path) -> Option<SegmentCache> {
    if preparation_running() || !store::prepare_exports_in_background() {
        return None;
    }
    match open_cache(&export_cache_dir(), project_path) {
        Ok(cache) => store::prepare_exports_in_background().then_some(cache),
        Err(error) => {
            tracing::warn!(%error, "export-ahead: could not open segment cache");
            None
        }
    }
}

fn open_cache(dir: &Path, project_path: &Path) -> std::io::Result<SegmentCache> {
    let cache = SegmentCache::open_untrimmed(dir.to_path_buf())?;
    limit_cache(&cache, dir)?;
    record_cache_owner(dir, project_path);
    Ok(cache.for_recording(project_path))
}

fn limit_cache(cache: &SegmentCache, dir: &Path) -> std::io::Result<()> {
    let free_bytes = cap_utils::disk_space::free_bytes_for_path(dir)?;
    cache.set_budget(cache_budget_bytes(free_bytes, cache.used_bytes()));
    Ok(())
}

fn trim_cache(cache: &SegmentCache, dir: &Path) -> std::io::Result<()> {
    limit_cache(cache, dir)?;
    cache.trim();
    Ok(())
}

fn normalize_recording_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if let Ok(canonical) = std::fs::canonicalize(&normalized) {
        return canonical;
    }
    let mut suffix = Vec::new();
    let mut current = normalized.as_path();
    while let Some(name) = current.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        if let Ok(mut canonical_parent) = std::fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canonical_parent.push(part);
            }
            return canonical_parent;
        }
        current = parent;
    }
    normalized
}

fn read_owners_index(dir: &Path) -> Vec<PathBuf> {
    let path = dir.join(OWNERS_INDEX_FILE);
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_owners_index(dir: &Path, owners: &[PathBuf]) {
    let path = dir.join(OWNERS_INDEX_FILE);
    if owners.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let written = tempfile::NamedTempFile::new_in(dir).and_then(|mut file| {
        serde_json::to_writer(&mut file, owners)?;
        file.persist(&path).map_err(|error| error.error)
    });
    if let Err(error) = written {
        tracing::warn!(%error, "export-ahead: could not save the recordings of the cache");
    }
}

fn record_cache_owner(dir: &Path, project_path: &Path) {
    let normalized = normalize_recording_path(project_path);
    let _lock = OWNER_INDEX_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut owners = read_owners_index(dir);
    if !owners.contains(&normalized) {
        owners.push(normalized);
        write_owners_index(dir, &owners);
    }
}

fn forget_cache_owner(dir: &Path, project_path: &Path) {
    let normalized = normalize_recording_path(project_path);
    let _lock = OWNER_INDEX_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut owners = read_owners_index(dir);
    let before = owners.len();
    owners.retain(|entry| entry != &normalized && entry != project_path);
    if owners.len() != before {
        write_owners_index(dir, &owners);
    }
}

fn clear_cache_at(dir: &Path) {
    CACHE_EPOCH.fetch_add(1, Ordering::AcqRel);
    if !dir.exists() {
        return;
    }
    match SegmentCache::open_untrimmed(dir.to_path_buf()).and_then(|cache| cache.remove_all()) {
        Ok(()) => tracing::info!(dir = %dir.display(), "export-ahead: cleared segment cache"),
        Err(error) => {
            tracing::warn!(dir = %dir.display(), %error, "export-ahead: failed to clear segment cache");
            return;
        }
    }
    let _lock = OWNER_INDEX_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _ = std::fs::remove_file(dir.join(OWNERS_INDEX_FILE));
}

pub(crate) fn stop_active_for_recording(project_path: &Path) -> std::io::Result<()> {
    stop_active_for_recording_within(project_path, STOP_FOR_DELETE_TIMEOUT)
}

fn stop_active_for_recording_within(project_path: &Path, limit: Duration) -> std::io::Result<()> {
    let target = normalize_recording_path(project_path);
    let sync_done = {
        let active = GLOBAL_ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(run) = active.as_ref() else {
            return Ok(());
        };
        if run.project_path != target {
            return Ok(());
        }
        run.stop(YieldReason::RecordingDeleted);
        Arc::clone(&run.sync_done)
    };
    let (lock, cvar) = &*sync_done;
    let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let (_done, wait) = cvar
        .wait_timeout_while(guard, limit, |done| !*done)
        .unwrap_or_else(PoisonError::into_inner);
    if wait.timed_out() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "The export being prepared for this recording did not stop in time",
        ));
    }
    Ok(())
}

pub(crate) fn remove_recording_and_cache(project_path: &Path) -> std::io::Result<()> {
    stop_active_for_recording(project_path)?;
    std::fs::remove_dir_all(project_path)?;
    remove_recording_cache(project_path);
    Ok(())
}

pub(crate) fn remove_recording_cache(project_path: &Path) {
    let dir = export_cache_dir();
    let project_path = project_path.to_path_buf();
    let (removed_tx, removed_rx) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("cap-export-cache-remove".into())
        .spawn(move || {
            remove_recording_cache_at(&dir, &project_path);
            let _ = removed_tx.send(());
        });
    let result = worker.map_err(|error| error.to_string()).and_then(|_| {
        removed_rx
            .recv_timeout(STOP_FOR_DELETE_TIMEOUT)
            .map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        tracing::warn!(%error, "export-ahead: the deleted recording's cache is removed later");
    }
}

fn remove_recording_cache_at(dir: &Path, project_path: &Path) {
    if !dir.exists() {
        return;
    }
    let removed = SegmentCache::open_untrimmed(dir.to_path_buf()).and_then(|cache| {
        cache.remove_recording(project_path)?;
        let _ = trim_cache(&cache, dir);
        Ok(())
    });
    if let Err(error) = removed {
        tracing::warn!(
            dir = %dir.display(),
            project = %project_path.display(),
            %error,
            "export-ahead: failed to remove recording cache entries"
        );
        return;
    }
    forget_cache_owner(dir, project_path);
}

fn purge_stale_entries_in(dir: &Path, max_age: Duration) -> usize {
    if !dir.exists() {
        return 0;
    }
    let Ok(cache) = SegmentCache::open_untrimmed(dir.to_path_buf()) else {
        return 0;
    };
    let orphaned = purge_orphaned_recordings(&cache, dir);
    let unused = cache.remove_unused(max_age).unwrap_or(0);
    let _ = trim_cache(&cache, dir);
    orphaned + unused
}

fn purge_orphaned_recordings(cache: &SegmentCache, dir: &Path) -> usize {
    let _lock = OWNER_INDEX_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let owners = read_owners_index(dir);
    if owners.is_empty() {
        return 0;
    }
    let mut kept = Vec::with_capacity(owners.len());
    let mut removed_owners = 0usize;
    for owner in owners {
        let missing = owner.parent().is_some_and(Path::exists) && !owner.exists();
        if missing {
            if cache.remove_recording(&owner).is_ok() {
                removed_owners += 1;
            } else {
                kept.push(owner);
            }
        } else {
            kept.push(owner);
        }
    }
    if removed_owners > 0 {
        write_owners_index(dir, &kept);
    }
    removed_owners
}

pub(crate) fn note_export_prefs_changed() {
    EXPORT_PREFS_REVISION.fetch_add(1, Ordering::AcqRel);
    wake_all_editors();
}

fn wake_all_editors() {
    let mut wakers = GLOBAL_WAKERS.lock().unwrap_or_else(PoisonError::into_inner);
    wakers.retain(|(_, tx)| match tx.try_send(()) {
        Ok(()) | Err(flume::TrySendError::Full(())) => true,
        Err(flume::TrySendError::Disconnected(())) => false,
    });
}

fn register_waker(editor_id: u64, tx: flume::Sender<()>) {
    let mut wakers = GLOBAL_WAKERS.lock().unwrap_or_else(PoisonError::into_inner);
    wakers.retain(|(id, existing)| *id != editor_id && !existing.is_disconnected());
    wakers.push((editor_id, tx));
}

fn unregister_waker(editor_id: u64) {
    let mut wakers = GLOBAL_WAKERS.lock().unwrap_or_else(PoisonError::into_inner);
    wakers.retain(|(id, _)| *id != editor_id);
}

fn set_first_yield_reason(slot: &Mutex<Option<YieldReason>>, reason: YieldReason) {
    let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(reason);
    }
}

impl ActiveGlobalRun {
    fn stop(&self, reason: YieldReason) {
        set_first_yield_reason(&self.yield_reason, reason);
        self.cancel.store(true, Ordering::Release);
    }
}

pub(crate) fn stop_active(reason: YieldReason) {
    let active = GLOBAL_ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(run) = active.as_ref() {
        run.stop(reason);
    }
}

fn note_playback() {
    *LAST_PLAYBACK.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    stop_active(YieldReason::Interaction(InteractionKind::Playback));
}

fn preparation_running() -> bool {
    GLOBAL_ACTIVE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

pub(crate) struct ForegroundExport {
    preparation: Option<tokio::sync::watch::Receiver<bool>>,
}

impl ForegroundExport {
    pub(crate) fn begin() -> Self {
        let active = GLOBAL_ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
        Self::after(active.as_ref().map(|run| {
            run.stop(YieldReason::ExportRunning);
            run.finished_rx.clone()
        }))
    }

    fn after(preparation: Option<tokio::sync::watch::Receiver<bool>>) -> Self {
        FOREGROUND_EXPORTS.fetch_add(1, Ordering::AcqRel);
        Self { preparation }
    }

    pub(crate) async fn wait_for_preparation(&mut self, cancel: &AtomicBool) -> Result<(), String> {
        self.wait_for_preparation_within(cancel, STOP_FOR_EXPORT_TIMEOUT)
            .await
    }

    async fn wait_for_preparation_within(
        &mut self,
        cancel: &AtomicBool,
        limit: Duration,
    ) -> Result<(), String> {
        let Some(mut finished) = self.preparation.take() else {
            return Ok(());
        };
        let started = Instant::now();
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err("Export cancelled".into());
            }
            if tokio::time::timeout(CANCEL_POLL, finished.wait_for(|done| *done))
                .await
                .is_ok()
            {
                return Ok(());
            }
            if started.elapsed() >= limit {
                tracing::warn!(
                    "export-ahead: preparation did not stop in time; exporting without its parts"
                );
                return Ok(());
            }
        }
    }
}

impl Drop for ForegroundExport {
    fn drop(&mut self) {
        FOREGROUND_EXPORTS.fetch_sub(1, Ordering::AcqRel);
        wake_all_editors();
    }
}

fn export_in_progress() -> bool {
    FOREGROUND_EXPORTS.load(Ordering::Acquire) != 0 || cap_rendering::ExportActivity::any_running()
}

pub(crate) fn on_setting_changed(enabled: bool, cx: &mut App) {
    CACHE_EPOCH.fetch_add(1, Ordering::AcqRel);
    if !enabled {
        stop_active(YieldReason::Disabled);
        gpui_tokio::Tokio::spawn(cx, clear_cache_once_unused()).detach();
    }
    wake_all_editors();
}

async fn clear_cache_once_unused() {
    let dir = export_cache_dir();
    while SegmentCache::is_open(&dir) {
        tokio::time::sleep(CACHE_IN_USE_POLL).await;
    }
    if store::prepare_exports_setting() == Some(false) {
        let _ = tokio::task::spawn_blocking(move || clear_cache_at(&dir)).await;
    }
}

pub(crate) fn init(cx: &mut App) {
    let session = crate::session::RecordingSession::global(cx);
    cx.observe(&session, |session, cx| {
        if session.read(cx).phase != crate::session::Phase::Idle {
            stop_active(YieldReason::RecordingActive);
        } else {
            wake_all_editors();
        }
    })
    .detach();

    if let Some(meetings) = crate::meetings::Meetings::try_global(cx) {
        cx.observe(&meetings, |meetings, cx| {
            if meetings.read(cx).is_recording() {
                stop_active(YieldReason::RecordingActive);
            } else {
                wake_all_editors();
            }
        })
        .detach();
    }

    cx.on_app_quit(|_| {
        APP_QUITTING.store(true, Ordering::Release);
        stop_active(YieldReason::AppQuit);
        async {}
    })
    .detach();

    cx.spawn(async move |cx| {
        cx.background_executor().timer(STARTUP_PURGE_DELAY).await;
        if APP_QUITTING.load(Ordering::Acquire) {
            return;
        }
        if !store::prepare_exports_in_background() {
            gpui_tokio::Tokio::spawn(cx, clear_cache_once_unused()).detach();
            return;
        }
        let _ = std::thread::Builder::new()
            .name("cap-export-cache-purge".into())
            .spawn(|| {
                platform::lower_background_thread_priority();
                let dir = export_cache_dir();
                let removed = purge_stale_entries_in(&dir, CACHE_STALE_AGE);
                if removed > 0 {
                    tracing::info!(
                        dir = %dir.display(),
                        removed,
                        "export-ahead: purged stale segment cache entries"
                    );
                }
            });
    })
    .detach();
}

fn prepare_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    // On Linux the shared pool would keep the low priority of the thread that starts it.
    rayon::spawn(|| {});
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .thread_name("cap-export-ahead")
        .thread_stack_size(crate::MEDIA_THREAD_STACK_SIZE)
        .thread_keep_alive(Duration::from_secs(5))
        .on_thread_start(platform::lower_background_thread_priority)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    Ok(RUNTIME.get_or_init(|| runtime))
}

struct CachedSpecKey {
    spec_revision: u64,
    prefs_revision: u64,
    upgraded: bool,
    fingerprint: Option<u64>,
}

struct ActiveEditorRun {
    cancel: Arc<AtomicBool>,
    yield_reason: Arc<Mutex<Option<YieldReason>>>,
}

pub(crate) struct EditorExportAhead {
    editor_id: u64,
    clock_origin: Instant,
    policy: PolicyMachine,
    spec_revision: AtomicU64,
    last_publish_ms: AtomicU64,
    seen_cache_epoch: u64,
    seen_evictions: u64,
    cached_spec: Option<CachedSpecKey>,
    wake_tx: flume::Sender<()>,
    wake_rx: Option<flume::Receiver<()>>,
    active: Option<ActiveEditorRun>,
    watcher: Option<(gpui::Task<()>, gpui::Subscription)>,
}

impl EditorExportAhead {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        let (wake_tx, wake_rx) = flume::bounded(1);
        Self {
            editor_id: NEXT_EDITOR_ID.fetch_add(1, Ordering::Relaxed),
            clock_origin: now,
            policy: PolicyMachine::new(now),
            spec_revision: AtomicU64::new(0),
            last_publish_ms: AtomicU64::new(0),
            seen_cache_epoch: CACHE_EPOCH.load(Ordering::Acquire),
            seen_evictions: SegmentCache::evicted_entries(),
            cached_spec: None,
            wake_tx,
            wake_rx: Some(wake_rx),
            active: None,
            watcher: None,
        }
    }

    fn sync_cache_epoch(&mut self) {
        let epoch = CACHE_EPOCH.load(Ordering::Acquire);
        if self.seen_cache_epoch != epoch {
            self.seen_cache_epoch = epoch;
            self.policy.invalidate_cache();
        }
        let published_ms = self.last_publish_ms.swap(0, Ordering::AcqRel);
        if published_ms > 0 {
            self.cached_spec = None;
            let at = self.clock_origin + Duration::from_millis(published_ms - 1);
            if let Some(reason) = self.policy.note_interaction(InteractionKind::Edit, at) {
                self.signal_cancel(reason);
            }
        }
    }

    pub(crate) fn note_project_published(&self) {
        self.spec_revision.fetch_add(1, Ordering::AcqRel);
        let elapsed_ms = Instant::now()
            .saturating_duration_since(self.clock_origin)
            .as_millis() as u64;
        self.last_publish_ms
            .store(elapsed_ms.saturating_add(1), Ordering::Release);
        self.signal_cancel(YieldReason::Interaction(InteractionKind::Edit));
    }

    pub(crate) fn note_interaction(&mut self, kind: InteractionKind) {
        let now = Instant::now();
        self.sync_evictions();
        let spec_changed = matches!(
            kind,
            InteractionKind::Edit | InteractionKind::SettingsChanged
        );
        if spec_changed {
            self.spec_revision.fetch_add(1, Ordering::AcqRel);
            self.cached_spec = None;
        }
        let should_wake = spec_changed || !self.policy.is_running();
        if let Some(reason) = self.policy.note_interaction(kind, now) {
            self.signal_cancel(reason);
        }
        if should_wake {
            let _ = self.wake_tx.try_send(());
        }
    }

    fn sync_playback(&mut self) {
        if let Some(at) = *LAST_PLAYBACK.lock().unwrap_or_else(PoisonError::into_inner) {
            self.policy.advance_interaction(at);
        }
    }

    fn sync_evictions(&mut self) {
        let evictions = SegmentCache::evicted_entries();
        if self.seen_evictions != evictions {
            self.seen_evictions = evictions;
            self.policy.forget_ready();
        }
    }

    fn finish_run(&mut self, fingerprint: u64, outcome: RunCompletion) {
        self.active = None;
        self.policy
            .on_run_finished(fingerprint, outcome, Instant::now());
        self.sync_evictions();
    }

    pub(crate) fn stop(&mut self, reason: YieldReason) {
        self.policy.mark_stopping();
        self.signal_cancel(reason);
    }

    fn signal_cancel(&self, reason: YieldReason) {
        if let Some(active) = &self.active {
            set_first_yield_reason(&active.yield_reason, reason);
            active.cancel.store(true, Ordering::Release);
        }
        let _ = self.wake_tx.try_send(());
    }
}

impl Drop for EditorExportAhead {
    fn drop(&mut self) {
        self.stop(YieldReason::EditorClosed);
        unregister_waker(self.editor_id);
    }
}

struct GlobalRunGuard {
    editor_id: u64,
    finished_tx: Option<tokio::sync::watch::Sender<bool>>,
    sync_done: Arc<(Mutex<bool>, Condvar)>,
}

impl Drop for GlobalRunGuard {
    fn drop(&mut self) {
        let mut active = GLOBAL_ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
        if active
            .as_ref()
            .is_some_and(|run| run.editor_id == self.editor_id)
        {
            *active = None;
        }
        drop(active);
        if let Some(tx) = self.finished_tx.take() {
            let _ = tx.send(true);
        }
        let (lock, cvar) = &*self.sync_done;
        let mut done = lock.lock().unwrap_or_else(PoisonError::into_inner);
        *done = true;
        cvar.notify_all();
        drop(done);
        wake_all_editors();
    }
}

fn try_acquire_global_run(
    editor_id: u64,
    project_path: PathBuf,
    cancel: Arc<AtomicBool>,
    yield_reason: Arc<Mutex<Option<YieldReason>>>,
) -> Option<GlobalRunGuard> {
    let mut active = GLOBAL_ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
    if active.is_some()
        || export_in_progress()
        || crate::upload::uploads_in_flight()
        || crate::import::import_workers_running()
        || EditorWindow::any_voiceover_recording()
    {
        return None;
    }
    let (finished_tx, finished_rx) = tokio::sync::watch::channel(false);
    let sync_done = Arc::new((Mutex::new(false), Condvar::new()));
    *active = Some(ActiveGlobalRun {
        editor_id,
        project_path,
        cancel,
        yield_reason,
        finished_rx,
        sync_done: Arc::clone(&sync_done),
    });
    Some(GlobalRunGuard {
        editor_id,
        finished_tx: Some(finished_tx),
        sync_done,
    })
}

struct PrepareRunResult {
    outcome: RunCompletion,
    outcome_label: &'static str,
    yield_reason: Option<YieldReason>,
    ready_frames: u32,
    total_frames: u32,
    elapsed_ms: u64,
    evictions_while_pinned: u64,
}

impl PrepareRunResult {
    fn finished(
        outcome: RunCompletion,
        outcome_label: &'static str,
        yield_reason: &Mutex<Option<YieldReason>>,
        ready_frames: u32,
        total_frames: u32,
        started: Instant,
    ) -> Self {
        Self {
            outcome,
            outcome_label,
            yield_reason: *yield_reason.lock().unwrap_or_else(PoisonError::into_inner),
            ready_frames,
            total_frames,
            elapsed_ms: started.elapsed().as_millis() as u64,
            evictions_while_pinned: 0,
        }
    }
}

async fn execute_prepare_run(
    spec: PreparedMp4Spec,
    cancel: Arc<AtomicBool>,
    yield_reason: Arc<Mutex<Option<YieldReason>>>,
    _guard: GlobalRunGuard,
) -> PrepareRunResult {
    let started = Instant::now();
    if !spec.mp4_settings.can_prepare_segments(spec.turbo) {
        return PrepareRunResult::finished(
            RunCompletion::Unsupported,
            "unsupported",
            &yield_reason,
            0,
            0,
            started,
        );
    }
    let cache = match open_cache(&export_cache_dir(), &spec.project_path) {
        Ok(cache) => cache,
        Err(error) => {
            tracing::warn!(%error, "export-ahead: failed to open segment cache");
            return PrepareRunResult::finished(
                RunCompletion::Failed,
                "cache-open-error",
                &yield_reason,
                0,
                0,
                started,
            );
        }
    };
    if cancel.load(Ordering::Acquire) {
        return PrepareRunResult::finished(
            RunCompletion::Stopped,
            "stopped",
            &yield_reason,
            0,
            0,
            started,
        );
    }

    let base = match ExporterBase::builder(spec.project_path.clone())
        .with_force_ffmpeg_decoder(spec.mp4_settings.force_ffmpeg_decoder)
        .with_config(spec.project)
        .keep_playback_audio()
        .without_output()
        .build_for_mp4(cancel.clone())
        .await
    {
        Ok(base) => base,
        Err(error) => {
            let cancelled = cancel.load(Ordering::Acquire);
            if !cancelled {
                tracing::warn!(%error, "export-ahead: exporter setup failed");
            }
            return PrepareRunResult::finished(
                if cancelled {
                    RunCompletion::Stopped
                } else {
                    RunCompletion::Failed
                },
                if cancelled { "stopped" } else { "setup-error" },
                &yield_reason,
                0,
                0,
                started,
            );
        }
    };

    let estimated_total = base.total_frames(spec.mp4_settings.fps);
    if cancel.load(Ordering::Acquire) {
        return PrepareRunResult::finished(
            RunCompletion::Stopped,
            "stopped",
            &yield_reason,
            0,
            estimated_total,
            started,
        );
    }

    let ready_counter = Arc::new(AtomicU32::new(0));
    let total_counter = Arc::new(AtomicU32::new(estimated_total));
    let progress_cancel = cancel.clone();
    let progress_ready = ready_counter.clone();
    let progress_total = total_counter.clone();
    let evictions_while_pinned = Arc::new(AtomicU64::new(0));
    let progress_evictions = evictions_while_pinned.clone();
    let result = spec
        .mp4_settings
        .prepare_segments(
            base,
            CachedExportOptions {
                cache,
                turbo: spec.turbo,
            },
            move |progress: PrepareProgress| {
                progress_ready.store(progress.ready_frames, Ordering::Release);
                progress_evictions.store(SegmentCache::evicted_entries(), Ordering::Release);
                if progress.total_frames > 0 {
                    progress_total.store(progress.total_frames, Ordering::Release);
                }
                !progress_cancel.load(Ordering::Acquire)
            },
        )
        .await;

    let total_frames = total_counter.load(Ordering::Acquire);
    let mut ready_frames = ready_counter.load(Ordering::Acquire);
    let (outcome, outcome_label) = match result {
        Ok(PrepareOutcome::Ready) => {
            ready_frames = ready_frames.max(total_frames);
            (RunCompletion::Ready, "ready")
        }
        Ok(PrepareOutcome::Stopped) => (RunCompletion::Stopped, "stopped"),
        Ok(PrepareOutcome::Incomplete) => (RunCompletion::Failed, "incomplete"),
        Ok(PrepareOutcome::Unsupported) => (RunCompletion::Unsupported, "unsupported"),
        Err(_) if cancel.load(Ordering::Acquire) => (RunCompletion::Stopped, "stopped"),
        Err(error) => {
            tracing::warn!(%error, "export-ahead: segment preparation failed");
            (RunCompletion::Failed, "error")
        }
    };
    PrepareRunResult {
        evictions_while_pinned: evictions_while_pinned.load(Ordering::Acquire),
        ..PrepareRunResult::finished(
            outcome,
            outcome_label,
            &yield_reason,
            ready_frames,
            total_frames,
            started,
        )
    }
}

pub(crate) fn install_window_input_listeners(
    editor: gpui::WeakEntity<EditorWindow>,
    window: &mut Window,
) {
    let down = editor.clone();
    window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| {
        if phase == gpui::DispatchPhase::Capture {
            let _ = down.update(cx, |this, _| {
                this.note_export_ahead_interaction(InteractionKind::Pointer);
            });
        }
    });
    let up = editor.clone();
    window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
        if phase == gpui::DispatchPhase::Capture {
            let _ = up.update(cx, |this, _| {
                this.note_export_ahead_interaction(InteractionKind::Pointer);
            });
        }
    });
    window.on_mouse_event(move |_: &gpui::ScrollWheelEvent, phase, _, cx| {
        if phase == gpui::DispatchPhase::Capture {
            let _ = editor.update(cx, |this, _| {
                this.note_export_ahead_interaction(InteractionKind::Pointer);
            });
        }
    });
}

impl EditorWindow {
    pub(crate) fn note_export_ahead_interaction(&mut self, kind: InteractionKind) {
        if kind == InteractionKind::Playback {
            note_playback();
        }
        self.export_ahead.note_interaction(kind);
    }

    pub(crate) fn note_export_ahead_edit(&mut self) {
        self.export_ahead.note_interaction(InteractionKind::Edit);
    }

    pub(crate) fn note_export_ahead_settings_changed(&mut self) {
        self.export_ahead
            .note_interaction(InteractionKind::SettingsChanged);
    }

    pub(crate) fn stop_export_ahead(&mut self, reason: YieldReason) {
        if self.playing {
            note_playback();
        }
        self.export_ahead.stop(reason);
    }

    pub(crate) fn begin_foreground_export(&mut self) -> ForegroundExport {
        self.export_ahead.stop(YieldReason::ExportRunning);
        ForegroundExport::begin()
    }

    pub(crate) fn export_ahead_ready(&mut self) -> bool {
        self.export_ahead.sync_cache_epoch();
        self.export_ahead.sync_evictions();
        self.cached_mp4_export_ahead_fingerprint()
            .is_some_and(|fp| self.export_ahead.policy.is_ready_for(fp))
    }

    pub(crate) fn export_ahead_unsupported(&mut self) -> bool {
        self.cached_mp4_export_ahead_fingerprint()
            .is_some_and(|fp| self.export_ahead.policy.is_unsupported_for(fp))
    }

    pub(crate) fn export_ahead_running(&self) -> bool {
        self.export_ahead.policy.is_running()
    }

    fn cached_mp4_export_ahead_fingerprint(&mut self) -> Option<u64> {
        let spec_revision = self.export_ahead.spec_revision.load(Ordering::Acquire);
        let prefs_revision = EXPORT_PREFS_REVISION.load(Ordering::Acquire);
        let upgraded = store::auth_snapshot().is_upgraded();
        if let Some(cached) = &self.export_ahead.cached_spec
            && cached.spec_revision == spec_revision
            && cached.prefs_revision == prefs_revision
            && cached.upgraded == upgraded
        {
            return cached.fingerprint;
        }
        let fingerprint = self
            .current_mp4_export_ahead_spec()
            .map(|spec| spec.fingerprint);
        self.export_ahead.cached_spec = Some(CachedSpecKey {
            spec_revision,
            prefs_revision,
            upgraded,
            fingerprint,
        });
        fingerprint
    }

    fn editor_export_ahead_conditions(&mut self, cx: &App) -> EditorConditions {
        self.export_ahead.sync_cache_epoch();
        self.export_ahead.sync_playback();
        let media_ready = self.is_export_ahead_media_ready();
        let export_running = self
            .export
            .as_ref()
            .is_some_and(|ui| ui.phase.is_busy() || ui.estimate_loading)
            || export_in_progress();
        let recording_active = crate::session::RecordingSession::recording_in_flight(cx)
            || crate::meetings::Meetings::holds_microphone(cx)
            || Self::any_voiceover_recording();
        let import_running = crate::import::imports_in_flight(cx)
            || self.clips.is_importing()
            || self.audio_import_pending.is_some();
        EditorConditions {
            setting_enabled: !APP_QUITTING.load(Ordering::Acquire)
                && store::prepare_exports_in_background(),
            media_ready,
            playing: self.playing
                || crate::app_windows::another_editor_is_playing(&self.project_path, cx),
            dragging: self.is_export_ahead_dragging(),
            recording_active,
            export_running,
            upload_running: crate::upload::uploads_in_flight(),
            import_running,
            eligible_spec: media_ready
                .then(|| self.cached_mp4_export_ahead_fingerprint())
                .flatten(),
        }
    }

    pub(crate) fn arm_export_ahead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_ahead.watcher.is_some() {
            let _ = self.export_ahead.wake_tx.try_send(());
            return;
        }
        let Some(wake_rx) = self.export_ahead.wake_rx.take() else {
            return;
        };
        let editor_id = self.export_ahead.editor_id;
        register_waker(editor_id, self.export_ahead.wake_tx.clone());
        let wake_tx = self.export_ahead.wake_tx.clone();
        self.export_ahead.policy = PolicyMachine::new(Instant::now());
        let own_window = window.window_handle();
        let shortcuts = cx.observe_keystrokes(move |this, _, window, _| {
            if window.window_handle() == own_window {
                this.note_export_ahead_interaction(InteractionKind::KeyPress);
            }
        });
        let scheduler = cx.spawn_in(window, async move |this, cx| {
            run_editor_scheduler(this, editor_id, wake_rx, wake_tx, cx).await;
        });
        self.export_ahead.watcher = Some((scheduler, shortcuts));
    }
}

async fn wait_for_wake(
    wake_rx: &flume::Receiver<()>,
    timeout: Option<Duration>,
    cx: &gpui::AsyncWindowContext,
) -> bool {
    match timeout {
        None => {
            if wake_rx.recv_async().await.is_err() {
                return false;
            }
        }
        Some(duration) => {
            let timer = cx.background_executor().timer(duration);
            let wake = wake_rx.recv_async();
            futures_util::pin_mut!(timer);
            futures_util::pin_mut!(wake);
            let _ = futures_util::future::select(timer, wake).await;
        }
    }
    while wake_rx.try_recv().is_ok() {}
    true
}

struct StartedRun {
    spec: PreparedMp4Spec,
    reason: StartReason,
    cancel: Arc<AtomicBool>,
    yield_reason: Arc<Mutex<Option<YieldReason>>>,
    guard: GlobalRunGuard,
}

enum SchedulerStep {
    Wait(Option<Duration>),
    Probe(u64, PathBuf),
    Started(Box<StartedRun>),
}

async fn run_editor_scheduler(
    this: gpui::WeakEntity<EditorWindow>,
    editor_id: u64,
    wake_rx: flume::Receiver<()>,
    wake_tx: flume::Sender<()>,
    cx: &mut gpui::AsyncWindowContext,
) {
    loop {
        if APP_QUITTING.load(Ordering::Acquire) {
            return;
        }

        let Ok(step) = this.update(cx, |view, cx| {
            let now = Instant::now();
            let editor = view.editor_export_ahead_conditions(cx);
            if editor.playing || editor.dragging {
                view.export_ahead.policy.advance_interaction(now);
            }
            if let Some(reason) = editor_blocking_reason(&editor) {
                let timeout = if reason != YieldReason::Disabled {
                    Some(EXTERNAL_ACTIVITY_POLL)
                } else if store::prepare_exports_setting().is_none() {
                    Some(SYSTEM_BACKOFF_WHEN_BLOCKED)
                } else {
                    None
                };
                return SchedulerStep::Wait(timeout);
            }
            let Some(fingerprint) = editor.eligible_spec else {
                return SchedulerStep::Wait(None);
            };
            if view.export_ahead.policy.is_settled_for(fingerprint, now) {
                let retry_at = view.export_ahead.policy.retry_at();
                return SchedulerStep::Wait(retry_at.map(|at| at.saturating_duration_since(now)));
            }
            let deadline = view.export_ahead.policy.idle_deadline();
            if now < deadline {
                return SchedulerStep::Wait(Some(deadline.saturating_duration_since(now)));
            }
            SchedulerStep::Probe(fingerprint, view.project_path.clone())
        }) else {
            return;
        };

        let (expected_fingerprint, project_path) = match step {
            SchedulerStep::Wait(timeout) => {
                if !wait_for_wake(&wake_rx, timeout, cx).await {
                    return;
                }
                continue;
            }
            SchedulerStep::Probe(fingerprint, project_path) => (fingerprint, project_path),
            SchedulerStep::Started(_) => unreachable!(),
        };

        let cache_dir = export_cache_dir();
        let (system, run_path) = cx
            .background_executor()
            .spawn(async move {
                (
                    platform::probe_system_conditions(&cache_dir),
                    normalize_recording_path(&project_path),
                )
            })
            .await;

        let Ok(decision) = this.update(cx, |view, cx| {
            let now = Instant::now();
            let editor = view.editor_export_ahead_conditions(cx);
            if editor.eligible_spec != Some(expected_fingerprint) {
                return SchedulerStep::Wait(Some(Duration::from_millis(50)));
            }
            match view
                .export_ahead
                .policy
                .evaluate(PolicyInputs { editor, system }, now)
            {
                PolicyAction::Start {
                    fingerprint,
                    reason,
                } => {
                    let Some(spec) = view.current_mp4_export_ahead_spec() else {
                        view.export_ahead
                            .finish_run(fingerprint, RunCompletion::Stopped);
                        return SchedulerStep::Wait(None);
                    };
                    if spec.fingerprint != fingerprint {
                        view.export_ahead
                            .finish_run(fingerprint, RunCompletion::Stopped);
                        return SchedulerStep::Wait(Some(Duration::from_millis(50)));
                    }
                    let cancel = Arc::new(AtomicBool::new(false));
                    let yield_reason = Arc::new(Mutex::new(None));
                    let Some(guard) = try_acquire_global_run(
                        editor_id,
                        run_path,
                        cancel.clone(),
                        yield_reason.clone(),
                    ) else {
                        view.export_ahead
                            .finish_run(fingerprint, RunCompletion::Stopped);
                        return SchedulerStep::Wait(Some(EXTERNAL_ACTIVITY_POLL));
                    };
                    view.export_ahead.active = Some(ActiveEditorRun {
                        cancel: cancel.clone(),
                        yield_reason: yield_reason.clone(),
                    });
                    SchedulerStep::Started(Box::new(StartedRun {
                        spec,
                        reason,
                        cancel,
                        yield_reason,
                        guard,
                    }))
                }
                PolicyAction::WaitUntil(deadline) => {
                    SchedulerStep::Wait(Some(deadline.saturating_duration_since(now)))
                }
                PolicyAction::None | PolicyAction::Yield(_) => {
                    let timeout = if system_blocking_reason(&system).is_some() {
                        Some(SYSTEM_BACKOFF_WHEN_BLOCKED)
                    } else if editor_blocking_reason(&editor).is_some() {
                        Some(EXTERNAL_ACTIVITY_POLL)
                    } else {
                        None
                    };
                    SchedulerStep::Wait(timeout)
                }
            }
        }) else {
            return;
        };

        let started = match decision {
            SchedulerStep::Wait(timeout) => {
                if !wait_for_wake(&wake_rx, timeout, cx).await {
                    return;
                }
                continue;
            }
            SchedulerStep::Started(started) => *started,
            SchedulerStep::Probe(..) => unreachable!(),
        };

        if !run_and_monitor_prepare(&this, started, &wake_rx, &wake_tx, cx).await {
            return;
        }
    }
}

async fn run_and_monitor_prepare(
    this: &gpui::WeakEntity<EditorWindow>,
    started: StartedRun,
    wake_rx: &flume::Receiver<()>,
    wake_tx: &flume::Sender<()>,
    cx: &mut gpui::AsyncWindowContext,
) -> bool {
    let StartedRun {
        spec,
        reason,
        cancel,
        yield_reason,
        guard,
    } = started;
    let fingerprint = spec.fingerprint;
    tracing::info!(
        reason = reason.as_str(),
        project = %spec.project_path.display(),
        resolution = %format!(
            "{}x{}",
            spec.mp4_settings.resolution_base.x,
            spec.mp4_settings.resolution_base.y
        ),
        fps = spec.mp4_settings.fps,
        compression = ?spec.mp4_settings.compression,
        custom_bpp = ?spec.mp4_settings.custom_bpp,
        turbo = spec.turbo,
        optimize_filesize = spec.mp4_settings.optimize_filesize,
        force_ffmpeg = spec.mp4_settings.force_ffmpeg_decoder,
        enhance_quality = spec.enhance_quality,
        "export-ahead: start"
    );

    let runtime = match prepare_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::warn!(%error, "export-ahead: failed to initialize runtime");
            drop(guard);
            return this
                .update(cx, |view, _| {
                    view.export_ahead
                        .finish_run(fingerprint, RunCompletion::Failed);
                })
                .is_ok();
        }
    };

    let (done_tx, done_rx) = flume::bounded::<PrepareRunResult>(1);
    let run_cancel = cancel.clone();
    let run_reason = yield_reason.clone();
    let run_wake = wake_tx.clone();
    runtime.spawn(async move {
        let result = execute_prepare_run(spec, run_cancel, run_reason, guard).await;
        let _ = done_tx.send(result);
        let _ = run_wake.try_send(());
    });

    let result = loop {
        let completed = {
            let done_future = done_rx.recv_async();
            let tick = wait_for_wake(wake_rx, Some(SYSTEM_RECHECK_WHILE_RUNNING), cx);
            futures_util::pin_mut!(done_future);
            futures_util::pin_mut!(tick);
            match futures_util::future::select(done_future, tick).await {
                futures_util::future::Either::Left((Ok(result), _)) => Some(result),
                futures_util::future::Either::Left((Err(_), _)) => Some(PrepareRunResult {
                    outcome: RunCompletion::Failed,
                    outcome_label: "task-dropped",
                    yield_reason: *yield_reason.lock().unwrap_or_else(PoisonError::into_inner),
                    ready_frames: 0,
                    total_frames: 0,
                    elapsed_ms: 0,
                    evictions_while_pinned: 0,
                }),
                futures_util::future::Either::Right((_, _)) => None,
            }
        };
        if let Some(result) = completed {
            break result;
        }

        let cache_dir = export_cache_dir();
        let system = cx
            .background_executor()
            .spawn(async move { platform::probe_system_conditions(&cache_dir) })
            .await;

        let alive = this.update(cx, |view, cx| {
            let editor = view.editor_export_ahead_conditions(cx);
            if let PolicyAction::Yield(reason) = view
                .export_ahead
                .policy
                .evaluate(PolicyInputs { editor, system }, Instant::now())
            {
                view.export_ahead.signal_cancel(reason);
            }
        });
        if alive.is_err() {
            set_first_yield_reason(&yield_reason, YieldReason::EditorClosed);
            cancel.store(true, Ordering::Release);
            return false;
        }
    };

    let stop_reason = result
        .yield_reason
        .map(|reason| reason.to_string())
        .unwrap_or_else(|| result.outcome_label.to_string());
    tracing::info!(
        reason = %stop_reason,
        outcome = result.outcome_label,
        ready_frames = result.ready_frames,
        total_frames = result.total_frames,
        elapsed_ms = result.elapsed_ms,
        "export-ahead: stop"
    );

    this.update(cx, |view, _| {
        if result.outcome == RunCompletion::Ready {
            view.export_ahead.seen_evictions = result.evictions_while_pinned;
        }
        view.export_ahead.finish_run(fingerprint, result.outcome);
    })
    .is_ok()
}
