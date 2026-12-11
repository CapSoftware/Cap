use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::child::Parent;
use super::format::Recognized;
use super::live_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Model {
    Cold,
    Compiling,
    Ready,
    Reading(Instant),
}

static VISION: Mutex<Model> = Mutex::new(Model::Cold);
static CHANGED: Condvar = Condvar::new();

fn state() -> std::sync::MutexGuard<'static, Model> {
    VISION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn publish(next: Model) {
    *state() = next;
    CHANGED.notify_all();
}

const STALE_AFTER: Duration = Duration::from_millis(800);
const LAYOUT_GRACE: Duration = Duration::from_secs(3);
const BUSY_GRACE: Duration = Duration::from_millis(220);
const FOREGROUND_LIMIT: Duration = Duration::from_secs(6);
const COMPILE_WAIT: Duration = Duration::from_millis(5_750);
pub(super) const NOT_READY: &str = "Text recognition is not ready yet";

/// The image a read is of. A staged selection lives until the last read of
/// it ends, a background one included.
#[derive(Clone)]
pub enum Source {
    File(PathBuf),
    Staged(Arc<tempfile::NamedTempFile>),
}

impl Source {
    fn path(&self) -> &Path {
        match self {
            Self::File(path) => path,
            Self::Staged(file) => file.path(),
        }
    }
}

/// Whether a capture now waits for a compile that is running: only when Live
/// Text cannot read in its place (macOS 12).
pub fn waits_for_compile() -> bool {
    let compiling = *state() == Model::Compiling;
    compiling && live_text::known_unavailable()
}

// Live Text joins wrapped lines. A later copy needs Vision's boxes to
// restore the original breaks and offer the layout switch.
pub(super) fn needs_layout_model(found: &Recognized) -> bool {
    found.transcript || (found.lines.is_empty() && found.codes.is_empty())
}

pub(super) fn prepare_layout() -> Option<(std::io::PipeWriter, tokio::sync::oneshot::Receiver<()>)>
{
    let slot = VisionSlot::acquire(Request::Warm, Duration::ZERO)?;
    let (reader, writer) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(error) => {
            tracing::warn!(%error, "could not monitor the text recognition warm-up");
            return None;
        }
    };
    let (done, finished) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("text-capture-warm-up".into())
        .spawn(move || {
            // SAFETY: sets this thread's own QoS class.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0);
            }
            let started = Instant::now();
            let result = slot.finish(super::warm_up(reader));
            let _ = done.send(());
            match result {
                Ok(()) => tracing::info!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "text recognition warmed up"
                ),
                Err(error) => tracing::warn!("text recognition warm-up failed: {error}"),
            }
        });
    if let Err(error) = spawned {
        tracing::warn!("could not start the text recognition warm-up: {error}");
        return None;
    }
    Some((writer, finished))
}

#[derive(Clone, Copy)]
enum Request {
    Warm,
    PreferReady,
    Required,
}

struct VisionSlot {
    next: Model,
}

impl VisionSlot {
    fn acquire(request: Request, limit: Duration) -> Option<Self> {
        let started = Instant::now();
        let mut current = state();
        loop {
            let remaining = limit.saturating_sub(started.elapsed());
            if remaining.is_zero() && !matches!(request, Request::Warm) {
                return None;
            }
            let wait = match (*current, request) {
                (Model::Cold, Request::PreferReady) => return None,
                (Model::Cold, _) => {
                    *current = Model::Compiling;
                    break;
                }
                (_, Request::Warm) => return None,
                (Model::Ready, _) => {
                    *current = Model::Reading(Instant::now());
                    break;
                }
                (Model::Compiling, Request::PreferReady) => return None,
                (Model::Reading(since), Request::PreferReady) => {
                    remaining.min(STALE_AFTER.saturating_sub(since.elapsed()))
                }
                (_, Request::Required) => remaining,
            };
            if wait.is_zero() {
                return None;
            }
            let (next, _) = CHANGED
                .wait_timeout(current, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            current = next;
        }
        Some(Self { next: Model::Cold })
    }

    fn finish<T>(mut self, result: Result<T, String>) -> Result<T, String> {
        if result.is_ok() {
            self.next = Model::Ready;
        }
        result
    }
}

impl Drop for VisionSlot {
    fn drop(&mut self) {
        publish(self.next);
    }
}

pub fn read(
    source: Source,
    language: Option<&str>,
    keep_line_breaks: bool,
    interactive: bool,
) -> Result<Recognized, String> {
    // The test binary is not Cap: Vision reads in place, and Live Text has no
    // main thread to finish on.
    if cfg!(test) {
        return super::recognize_path(source.path(), language, None, COMPILE_WAIT);
    }
    let began = Instant::now();
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if super::download::uses_model(language) {
        if super::model_files::ready(&super::model_files::model_dir()) {
            match super::child::downloaded(source.path()) {
                Ok(found) => return Ok(found),
                Err(error) if error.contains("Invalid model: ") => super::download::damaged(),
                Err(_) => {}
            }
        } else {
            super::download::damaged();
        }
    }
    live_text::prepare();
    let readers = Readers {
        keep_line_breaks,
        budget: if interactive {
            COMPILE_WAIT.saturating_sub(began.elapsed())
        } else {
            super::child::VISION_TIMEOUT
        },
        vision: super::recognize_path,
        live: live_text::read,
        retry: super::child::live_text,
        live_available: || !live_text::known_unavailable(),
        codes: super::recognize_codes,
    };
    if !interactive {
        return read_with(source, language, readers);
    }
    let language = language.map(str::to_owned);
    foreground(
        FOREGROUND_LIMIT.saturating_sub(began.elapsed()),
        move || read_with(source, language.as_deref(), readers),
    )
}

fn foreground(
    limit: Duration,
    read: impl FnOnce() -> Result<Recognized, String> + Send + 'static,
) -> Result<Recognized, String> {
    let started = Instant::now();
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("text-capture-interactive".into())
        .spawn(move || {
            let _ = send.send(read());
        })
        .map_err(|error| format!("Could not start text recognition: {error}"))?;
    match receive.recv_timeout(limit.saturating_sub(started.elapsed())) {
        Ok(Err(error)) if error.starts_with("Text recognition timed out") => Err(NOT_READY.into()),
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(NOT_READY.into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("Text recognition stopped".into()),
    }
}

type VisionReader = fn(&Path, Option<&str>, Option<Parent>, Duration) -> Result<Recognized, String>;

#[derive(Clone, Copy)]
struct Readers {
    budget: Duration,
    keep_line_breaks: bool,
    vision: VisionReader,
    live: fn(&Path, Option<&str>) -> Option<Recognized>,
    retry: fn(&Path, Option<&str>) -> Option<Recognized>,
    live_available: fn() -> bool,
    codes: fn(&Path) -> Result<Recognized, String>,
}

/// At most one Vision read of a capture runs: when Live Text cannot read, the
/// read waits for the one already going, or for the compile, and never starts
/// a second compile beside it.
fn read_with(
    source: Source,
    language: Option<&str>,
    readers: Readers,
) -> Result<Recognized, String> {
    let started = Instant::now();
    let grace = if readers.keep_line_breaks {
        STALE_AFTER
    } else {
        BUSY_GRACE
    };
    if let Some(slot) = VisionSlot::acquire(Request::PreferReady, grace) {
        if !(readers.live_available)() {
            return slot.finish((readers.vision)(
                source.path(),
                language,
                None,
                readers.budget.saturating_sub(started.elapsed()),
            ));
        }
        let running = match vision_within(
            slot,
            source.clone(),
            language,
            readers.vision,
            started,
            if readers.keep_line_breaks {
                LAYOUT_GRACE
            } else {
                STALE_AFTER
            },
            readers.budget,
        ) {
            Vision::Done(result) => return result,
            Vision::Running(running) => running,
        };
        tracing::info!("text recognition is compiling again; Live Text reads");
        return running.finish_with_live(&source, language, readers);
    }
    if (readers.live_available)() {
        if let Some(found) = (readers.live)(source.path(), language) {
            return live_result(found, &source, readers, None);
        }
        let slot = VisionSlot::acquire(Request::Required, Duration::from_millis(25));
        if let Some(slot) = slot {
            let mut retry = readers;
            retry.live = |_, _| None;
            return match vision_within(
                slot,
                source.clone(),
                language,
                readers.vision,
                started,
                started.elapsed() + BUSY_GRACE,
                readers.budget,
            ) {
                Vision::Done(ready) => finish_ready(ready, &source, language, retry),
                Vision::Running(running) => running.finish_with_live(&source, language, retry),
            };
        }
        if let Some(found) = (readers.retry)(source.path(), language) {
            return live_result(found, &source, readers, None);
        }
    }
    vision_when_available(
        source.path(),
        language,
        readers.vision,
        readers.budget.saturating_sub(started.elapsed()),
    )
}

/// Live Text's read, or the codes when it found no text (Vision's barcode
/// detector compiles in about a second and leaves the text model alone).
/// `None` when Live Text could not read.
fn live_or_codes(
    source: &Source,
    language: Option<&str>,
    readers: Readers,
    running: Option<&RunningVision>,
) -> Option<Result<Recognized, String>> {
    if !(readers.live_available)() {
        return None;
    }
    let found = (readers.live)(source.path(), language)
        .or_else(|| (readers.retry)(source.path(), language));
    found.map(|found| live_result(found, source, readers, running))
}

fn live_result(
    found: Recognized,
    source: &Source,
    readers: Readers,
    running: Option<&RunningVision>,
) -> Result<Recognized, String> {
    if has_words(&found) {
        return Ok(found);
    }
    running
        .and_then(|vision| vision.ready_result(None))
        .map_or_else(|| (readers.codes)(source.path()), Ok)
}

fn vision_when_available(
    path: &Path,
    language: Option<&str>,
    vision: VisionReader,
    limit: Duration,
) -> Result<Recognized, String> {
    let started = Instant::now();
    let slot = VisionSlot::acquire(Request::Required, limit)
        .ok_or_else(|| "Text recognition timed out while preparing the model".to_owned())?;
    let remaining = limit.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return Err("Text recognition timed out while preparing the model".to_owned());
    }
    slot.finish(vision(path, language, None, remaining))
}

fn wait_for_vision(
    receiver: mpsc::Receiver<Result<Recognized, String>>,
    limit: Duration,
) -> Result<Recognized, String> {
    receiver.recv_timeout(limit).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => "Text recognition timed out".to_string(),
        mpsc::RecvTimeoutError::Disconnected => "Text recognition stopped".to_string(),
    })?
}

enum Vision {
    Done(Result<Recognized, String>),
    Running(RunningVision),
}

fn has_words(found: &Recognized) -> bool {
    found.lines.iter().any(|line| !line.text.trim().is_empty())
}

fn has_codes(found: &Recognized) -> bool {
    found
        .codes
        .iter()
        .any(|code| !code.payload.trim().is_empty())
}

fn finish_ready(
    ready: Result<Recognized, String>,
    source: &Source,
    language: Option<&str>,
    readers: Readers,
) -> Result<Recognized, String> {
    if ready.as_ref().is_ok_and(has_words) || !(readers.live_available)() {
        return ready;
    }
    let live = (readers.live)(source.path(), language)
        .or_else(|| (readers.retry)(source.path(), language));
    match live {
        Some(found) if has_words(&found) => Ok(found),
        Some(_) if !ready.as_ref().is_ok_and(has_codes) => (readers.codes)(source.path()),
        _ => ready,
    }
}

struct RunningVision {
    budget: Duration,
    receiver: mpsc::Receiver<Result<Recognized, String>>,
    owner: std::io::PipeWriter,
    started: Instant,
}

impl RunningVision {
    fn ready_result(&self, fallback: Option<&Recognized>) -> Option<Recognized> {
        let found = self.receiver.try_recv().ok()?.ok()?;
        if has_words(&found) {
            return Some(found);
        }
        let usable = fallback.is_some_and(|other| has_words(other) || has_codes(other));
        (!usable && has_codes(&found)).then_some(found)
    }

    fn finish_with_live(
        self,
        source: &Source,
        language: Option<&str>,
        readers: Readers,
    ) -> Result<Recognized, String> {
        if let Ok(ready) = self.receiver.try_recv() {
            return finish_ready(ready, source, language, readers);
        }
        let image = source.clone();
        let locale = language.map(str::to_owned);
        let (send, receive) = mpsc::sync_channel(1);
        let fallback = std::thread::Builder::new()
            .name("text-capture-live".into())
            .spawn(move || {
                let result = live_or_codes(&image, locale.as_deref(), readers, None);
                let _ = send.send(result);
            });
        if fallback.is_err() {
            let result = live_or_codes(source, language, readers, Some(&self));
            return self.finish(result);
        }
        loop {
            let left = self.budget.saturating_sub(self.started.elapsed());
            if left.is_zero() {
                return self.finish(receive.try_recv().ok().flatten());
            }
            match receive.recv_timeout(left.min(Duration::from_millis(10))) {
                Ok(result) => return self.finish(result),
                Err(mpsc::RecvTimeoutError::Disconnected) => return self.finish(None),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Ok(ready) = self.receiver.try_recv() {
                if ready.as_ref().is_ok_and(has_words) {
                    return ready;
                }
                let remaining = self.budget.saturating_sub(self.started.elapsed());
                let other = receive.recv_timeout(remaining).ok().flatten();
                return match other {
                    Some(Ok(found)) if has_words(&found) || has_codes(&found) => Ok(found),
                    _ if ready.as_ref().is_ok_and(has_codes) => ready,
                    Some(result) => result,
                    None => ready,
                };
            }
        }
    }

    fn finish(self, fallback: Option<Result<Recognized, String>>) -> Result<Recognized, String> {
        let result = match fallback {
            Some(result) => self.ready_result(result.as_ref().ok()).map_or(result, Ok),
            None => wait_for_vision(
                self.receiver,
                self.budget.saturating_sub(self.started.elapsed()),
            ),
        };
        drop(self.owner);
        result
    }
}

fn vision_within(
    slot: VisionSlot,
    source: Source,
    language: Option<&str>,
    vision: VisionReader,
    started: Instant,
    limit: Duration,
    budget: Duration,
) -> Vision {
    let Ok((reader, owner)) = std::io::pipe() else {
        return Vision::Done(slot.finish(vision(
            source.path(),
            language,
            None,
            budget.saturating_sub(started.elapsed()),
        )));
    };
    let (sender, receiver) = mpsc::channel();
    let job_source = source.clone();
    let job_language = language.map(str::to_string);
    let spawned = std::thread::Builder::new()
        .name("text-capture-vision".into())
        .spawn(move || {
            let result = vision(
                job_source.path(),
                job_language.as_deref(),
                Some(Parent::Foreground(reader)),
                budget.saturating_sub(started.elapsed()),
            );
            let _ = sender.send(slot.finish(result));
        });
    if spawned.is_err() {
        drop(owner);
        return Vision::Done(vision_when_available(
            source.path(),
            language,
            vision,
            budget.saturating_sub(started.elapsed()),
        ));
    }
    match receiver.recv_timeout(limit.saturating_sub(started.elapsed())) {
        Ok(result) => Vision::Done(result),
        Err(mpsc::RecvTimeoutError::Timeout) => Vision::Running(RunningVision {
            budget,
            receiver,
            owner,
            started,
        }),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Vision::Done(Err("Text recognition stopped".to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_capture::format::TextLine;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The model's state is process-wide, so these run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());
    static VISION_READS: AtomicUsize = AtomicUsize::new(0);

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        let guard = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        VISION_READS.store(0, Ordering::Release);
        guard
    }

    fn text(name: &str) -> Recognized {
        Recognized {
            lines: vec![TextLine::new(name, 0., 0., 50., 12.)],
            ..Recognized::default()
        }
    }

    fn source() -> Source {
        Source::File(PathBuf::from("/nonexistent.png"))
    }

    fn vision_text(
        _: &Path,
        _: Option<&str>,
        _: Option<Parent>,
        _: Duration,
    ) -> Result<Recognized, String> {
        VISION_READS.fetch_add(1, Ordering::AcqRel);
        Ok(text("vision"))
    }

    fn vision_slow(
        _: &Path,
        _: Option<&str>,
        _: Option<Parent>,
        _: Duration,
    ) -> Result<Recognized, String> {
        VISION_READS.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(Duration::from_millis(300));
        Ok(text("vision"))
    }

    fn live_text(_: &Path, _: Option<&str>) -> Option<Recognized> {
        Some(text("live"))
    }

    fn live_nothing(_: &Path, _: Option<&str>) -> Option<Recognized> {
        Some(Recognized::default())
    }

    fn live_failed(_: &Path, _: Option<&str>) -> Option<Recognized> {
        None
    }

    fn codes(_: &Path) -> Result<Recognized, String> {
        Ok(text("codes"))
    }

    fn yes() -> bool {
        true
    }

    fn no() -> bool {
        false
    }

    fn readers(
        vision: VisionReader,
        live: fn(&Path, Option<&str>) -> Option<Recognized>,
        live_available: fn() -> bool,
    ) -> Readers {
        Readers {
            keep_line_breaks: false,
            budget: COMPILE_WAIT,
            vision,
            live,
            retry: live_failed,
            live_available,
            codes,
        }
    }

    fn first_line(result: Result<Recognized, String>) -> String {
        result.unwrap().lines[0].text.clone()
    }

    #[test]
    fn foreground_discards_a_late_answer_and_the_next_read_is_independent() {
        let (release, held) = mpsc::channel();
        let (exited, exit) = mpsc::channel();
        let timed_out = foreground(Duration::from_millis(25), move || {
            held.recv_timeout(Duration::from_secs(2)).unwrap();
            exited.send(()).unwrap();
            Ok(text("stale"))
        });
        assert_eq!(timed_out.unwrap_err(), NOT_READY);
        let next = foreground(Duration::from_secs(1), || Ok(text("current")));
        assert_eq!(first_line(next), "current");
        release.send(()).unwrap();
        exit.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn foreground_separates_timeouts_from_bad_input() {
        let attempt = |message: &'static str| {
            foreground(Duration::from_secs(1), move || Err(message.into())).unwrap_err()
        };
        assert_eq!(attempt("Text recognition timed out after 5s"), NOT_READY);
        assert_eq!(
            attempt("Text recognition timed out while preparing the model"),
            NOT_READY
        );
        assert_eq!(attempt("invalid image"), "invalid image");
        assert!(COMPILE_WAIT < FOREGROUND_LIMIT);
        assert!(FOREGROUND_LIMIT < super::super::child::VISION_TIMEOUT);
    }

    #[test]
    fn cold_retry_does_not_wait_for_an_unresponsive_vision_helper() {
        let _serial = serial();
        publish(Model::Cold);
        let mut paths = readers(
            |_, _, parent, _| {
                let Some(Parent::Foreground(mut reader)) = parent else {
                    panic!("expected a cancellable reader")
                };
                let mut byte = [0];
                assert_eq!(reader.read(&mut byte).unwrap(), 0);
                Err("cancelled".into())
            },
            live_failed,
            yes,
        );
        paths.retry = |_, language| {
            assert_eq!(language, Some("de"));
            Some(text("recovered"))
        };
        let result = read_with(source(), Some("de"), paths);
        assert_eq!(first_line(result), "recovered");
        let slot = VisionSlot::acquire(Request::Required, Duration::from_secs(2)).unwrap();
        drop(slot);
    }

    #[test]
    fn usable_boxed_text_can_finish_before_a_stalled_code_scan() {
        let (_reader, owner) = std::io::pipe().unwrap();
        let (sender, receiver) = mpsc::channel();
        let running = RunningVision {
            receiver,
            owner,
            started: Instant::now(),
            budget: Duration::from_secs(2),
        };
        let mut paths = readers(vision_text, live_nothing, yes);
        static STARTED: std::sync::Barrier = std::sync::Barrier::new(2);
        static RELEASE: std::sync::Barrier = std::sync::Barrier::new(2);
        paths.codes = |_| {
            STARTED.wait();
            RELEASE.wait();
            Ok(code("delayed"))
        };
        let worker = std::thread::spawn(move || running.finish_with_live(&source(), None, paths));
        STARTED.wait();
        sender.send(Ok(text("ready"))).unwrap();
        let result = worker.join().unwrap();
        RELEASE.wait();
        assert_eq!(first_line(result), "ready");
    }

    #[test]
    fn fast_empty_or_code_only_vision_retains_the_live_text_and_barcode_paths() {
        let mut paths = readers(vision_text, live_failed, yes);
        paths.retry = live_text;
        for ready in [code("qr"), text("   ")] {
            assert_eq!(
                finish_ready(Ok(ready), &source(), None, paths),
                Ok(text("live"))
            );
        }
        paths.retry = live_nothing;
        assert_eq!(
            finish_ready(Err("unavailable".into()), &source(), None, paths),
            Ok(text("codes"))
        );
        paths.codes = |_| panic!("already decoded");
        assert_eq!(
            finish_ready(Ok(code("qr")), &source(), None, paths),
            Ok(code("qr"))
        );
    }

    fn settle_after(ms: u64) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            publish(Model::Ready);
        });
    }

    #[test]
    fn reading_alone_does_not_prepare_layout_before_the_result_is_current() {
        let _serial = serial();
        publish(Model::Cold);
        for _ in 0..2 {
            let read = read_with(source(), None, readers(vision_text, live_text, yes));
            assert_eq!(first_line(read), "live");
        }
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
        assert_eq!(*state(), Model::Cold);
    }

    #[test]
    fn layout_preparation_requires_a_transcript_or_a_missed_read() {
        assert!(needs_layout_model(&live_text::from_transcript("A line")));
        assert!(needs_layout_model(&Recognized::default()));
        assert!(!needs_layout_model(&text("already formatted")));
    }

    #[test]
    fn first_vision_read_uses_the_requested_image_and_language_once() {
        let _serial = serial();
        for available in [yes as fn() -> bool, no] {
            publish(Model::Cold);
            VISION_READS.store(0, Ordering::Release);
            let paths = readers(
                |path, language, parent, limit| {
                    assert_eq!(path, Path::new("selection.png"));
                    assert_eq!(language, Some("fr-FR"));
                    vision_text(path, language, parent, limit)
                },
                live_failed,
                available,
            );
            let read = read_with(Source::File("selection.png".into()), Some("fr-FR"), paths);
            assert_eq!(first_line(read), "vision");
            assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
            assert_eq!(*state(), Model::Ready);
        }
    }

    #[test]
    fn a_failed_initial_vision_read_can_retry() {
        let _serial = serial();
        publish(Model::Cold);
        let paths = readers(|_, _, _, _| Err("reader failed".into()), live_failed, no);
        assert!(read_with(source(), None, paths).is_err());
        assert_eq!(*state(), Model::Cold);
        let recovered = read_with(source(), None, readers(vision_text, live_failed, no));
        assert_eq!(first_line(recovered), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn an_idle_warmup_prepares_the_first_selection_without_a_second_compile() {
        let _serial = serial();
        publish(Model::Cold);
        let warm = VisionSlot::acquire(Request::Warm, Duration::ZERO).unwrap();
        assert!(prepare_layout().is_none());
        assert_eq!(*state(), Model::Compiling);
        let live = read_with(source(), None, readers(vision_text, live_text, yes));
        assert_eq!(first_line(live), "live");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
        warm.finish(Ok(())).unwrap();
        assert!(prepare_layout().is_none());
        let ready = read_with(
            source(),
            None,
            readers(vision_text, |_, _| panic!("unneeded fallback"), yes),
        );
        assert_eq!(first_line(ready), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn cancelled_idle_preparation_can_restart_without_reserving_a_selection() {
        let _serial = serial();
        publish(Model::Cold);
        let warm = VisionSlot::acquire(Request::Warm, Duration::ZERO).unwrap();
        drop(warm);
        let next = VisionSlot::acquire(Request::Warm, Duration::ZERO).unwrap();
        next.finish(Ok(())).unwrap();
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_compiled_model_reads_with_vision() {
        let _serial = serial();
        publish(Model::Ready);
        let read = read_with(source(), None, readers(vision_text, live_text, yes));
        assert_eq!(first_line(read), "vision");
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_model_still_compiling_reads_with_live_text() {
        let _serial = serial();
        publish(Model::Compiling);
        let read = read_with(source(), None, readers(vision_text, live_text, yes));
        assert_eq!(first_line(read), "live");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_failed_live_text_read_gets_a_fresh_process_before_waiting_for_vision() {
        let _serial = serial();
        publish(Model::Compiling);
        let mut paths = readers(vision_text, live_failed, yes);
        paths.retry = |_, _| Some(text("retry"));
        let read = read_with(source(), None, paths);
        assert_eq!(first_line(read), "retry");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
    }

    #[test]
    fn nothing_read_by_live_text_reads_codes() {
        let _serial = serial();
        publish(Model::Compiling);
        let read = read_with(source(), None, readers(vision_text, live_nothing, yes));
        assert_eq!(first_line(read), "codes");
    }

    #[test]
    fn without_live_text_the_running_compile_is_waited_for_then_read_once() {
        let _serial = serial();
        publish(Model::Compiling);
        settle_after(200);
        let started = Instant::now();
        let read = read_with(source(), None, readers(vision_text, live_failed, no));
        assert_eq!(first_line(read), "vision");
        assert!(started.elapsed() >= Duration::from_millis(150));
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn without_live_text_a_slow_read_is_never_handed_over() {
        let _serial = serial();
        publish(Model::Ready);
        let read = read_with(source(), None, readers(vision_slow, live_failed, no));
        assert_eq!(first_line(read), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_waiting_read_can_retry_its_own_image_after_a_failed_compile() {
        let _serial = serial();
        publish(Model::Cold);
        let slot = VisionSlot::acquire(Request::Warm, Duration::ZERO).unwrap();
        let first = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            drop(slot);
        });
        let result = vision_when_available(
            Path::new("current.png"),
            Some("es"),
            |path, language, parent, remaining| {
                assert_eq!(path, Path::new("current.png"));
                assert_eq!(language, Some("es"));
                assert!(remaining < Duration::from_secs(2));
                vision_text(path, language, parent, remaining)
            },
            Duration::from_secs(2),
        );
        first.join().unwrap();
        assert_eq!(first_line(result), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_stalled_compile_never_starts_another_vision_read() {
        let _serial = serial();
        publish(Model::Compiling);
        let result = vision_when_available(source().path(), None, vision_text, Duration::ZERO);
        assert!(result.unwrap_err().contains("timed out"));
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
        assert_eq!(*state(), Model::Compiling);
        publish(Model::Cold);
        assert!(vision_when_available(source().path(), None, vision_text, Duration::ZERO).is_err());
    }

    #[test]
    fn a_recompile_has_a_deadline_even_when_live_text_fails() {
        let (_sender, receiver) = mpsc::channel();
        let result = wait_for_vision(receiver, Duration::ZERO);
        assert!(result.unwrap_err().contains("timed out"));
    }

    fn completed_vision(result: Result<Recognized, String>) -> RunningVision {
        let (_reader, owner) = std::io::pipe().unwrap();
        let (sender, receiver) = mpsc::channel();
        sender.send(result).unwrap();
        RunningVision {
            budget: COMPILE_WAIT,
            receiver,
            owner,
            started: Instant::now(),
        }
    }

    #[test]
    fn ready_vision_text_skips_codes_after_an_empty_live_read_or_retry() {
        let boxed = Recognized {
            lines: vec![
                TextLine::new("Cap records your screen and", 40., 0., 200., 20.),
                TextLine::new("keeps every frame sharp.", 40., 30., 170., 20.),
            ],
            ..Recognized::default()
        };
        for keep in [false, true] {
            let mut paths = readers(vision_text, live_nothing, yes);
            paths.keep_line_breaks = keep;
            paths.codes = |_| panic!("ready text should skip barcode recognition");
            if keep {
                paths.live = live_failed;
                paths.retry = live_nothing;
            }
            let running = completed_vision(Ok(boxed.clone()));
            let found = running.finish_with_live(&source(), None, paths).unwrap();
            assert_eq!(found, boxed);
            let clip = crate::text_capture::format::clip_for(&found, keep, false).unwrap();
            let expected = if keep {
                "Cap records your screen and\nkeeps every frame sharp."
            } else {
                "Cap records your screen and keeps every frame sharp."
            };
            assert_eq!(clip.text(), expected);
        }
    }

    fn code(payload: &str) -> Recognized {
        Recognized {
            codes: vec![crate::text_capture::format::Code::new(payload)],
            ..Recognized::default()
        }
    }

    #[test]
    fn ready_vision_codes_skip_a_second_scan_and_keep_the_link_payload() {
        use crate::text_capture::format::{Clip, clip_for};

        let mut paths = readers(vision_text, live_nothing, yes);
        paths.codes = |_| panic!("Vision already decoded the code");
        let link = "https://cap.so/s/abc?next=2!";
        let running = completed_vision(Ok(code(link)));
        let found = running.finish_with_live(&source(), None, paths).unwrap();
        assert_eq!(
            clip_for(&found, false, true),
            Some(Clip::CodeLink(link.into()))
        );
    }

    #[test]
    fn blank_vision_codes_still_allow_a_separate_scan() {
        let mut paths = readers(vision_text, live_nothing, yes);
        paths.codes = |_| Ok(code("decoded"));
        let running = completed_vision(Ok(code(" \t ")));
        assert_eq!(
            running.finish_with_live(&source(), None, paths),
            Ok(code("decoded"))
        );
    }

    #[test]
    fn late_vision_codes_rescue_an_empty_or_failed_scan_without_replacing_content() {
        for fallback in [
            Err("barcode reader failed".to_owned()),
            Ok(Recognized::default()),
            Ok(code(" ")),
        ] {
            let running = completed_vision(Ok(code("decoded")));
            assert_eq!(running.finish(Some(fallback)), Ok(code("decoded")));
        }
        for other in [code("first scan"), text("caption")] {
            let running = completed_vision(Ok(code("late scan")));
            assert_eq!(running.finish(Some(Ok(other.clone()))), Ok(other));
        }
        let running = completed_vision(Ok(text("boxed")));
        assert_eq!(running.finish(Some(Ok(code("decoded")))), Ok(text("boxed")));
        let running = completed_vision(Ok(code(" ")));
        let error = Err("barcode reader failed".to_owned());
        assert_eq!(running.finish(Some(error.clone())), error);
    }

    #[test]
    fn an_empty_live_read_still_checks_codes_without_usable_vision_text() {
        let paths = readers(vision_text, live_nothing, yes);
        for result in [
            Err("reader failed".to_string()),
            Ok(Recognized::default()),
            Ok(text("   ")),
        ] {
            let running = completed_vision(result);
            let found = running.finish_with_live(&source(), None, paths);
            assert_eq!(first_line(found), "codes");
        }
    }

    #[test]
    fn vision_finishing_during_codes_still_wins_without_another_wait() {
        let (_reader, owner) = std::io::pipe().unwrap();
        let (sender, receiver) = mpsc::channel();
        let running = RunningVision {
            budget: COMPILE_WAIT,
            receiver,
            owner,
            started: Instant::now(),
        };
        let paths = readers(vision_text, live_nothing, yes);
        let fallback = live_or_codes(&source(), None, paths, Some(&running));
        assert_eq!(fallback, Some(Ok(text("codes"))));
        sender.send(Ok(text("vision"))).unwrap();
        assert_eq!(first_line(running.finish(fallback)), "vision");
    }

    #[test]
    fn vision_finishing_during_live_text_preserves_the_original_line_breaks() {
        let boxed = Recognized {
            lines: vec![
                TextLine::new("Cap records your screen and", 40., 0., 200., 20.),
                TextLine::new("keeps every frame sharp.", 40., 30., 170., 20.),
            ],
            ..Recognized::default()
        };
        let joined = "Cap records your screen and keeps every frame sharp.";
        let live = crate::text_capture::live_text::from_transcript(joined);
        let found = completed_vision(Ok(boxed)).finish(Some(Ok(live))).unwrap();
        assert!(!needs_layout_model(&found));
        let keep = crate::text_capture::format::clip_for(&found, true, false).unwrap();
        let join = crate::text_capture::format::clip_for(&found, false, false).unwrap();
        assert_eq!(
            keep.text(),
            "Cap records your screen and\nkeeps every frame sharp."
        );
        assert_eq!(join.text(), joined);
    }

    #[test]
    fn vision_without_text_never_displaces_a_usable_transcript() {
        for result in [
            Err("reader failed".to_string()),
            Ok(Recognized::default()),
            Ok(text("   ")),
            Ok(Recognized {
                codes: vec![crate::text_capture::format::Code::new("https://cap.so")],
                ..Recognized::default()
            }),
        ] {
            let found = completed_vision(result).finish(Some(Ok(text("live"))));
            assert_eq!(first_line(found), "live");
        }
    }

    fn pending_vision() -> RunningVision {
        publish(Model::Ready);
        let read = vision_within(
            VisionSlot::acquire(Request::PreferReady, STALE_AFTER).unwrap(),
            source(),
            None,
            |_, _, parent, remaining| {
                VISION_READS.fetch_add(1, Ordering::AcqRel);
                assert!(remaining <= COMPILE_WAIT);
                let Some(Parent::Foreground(mut reader)) = parent else {
                    panic!("expected a foreground request");
                };
                let mut signal = [0];
                match reader.read(&mut signal).unwrap() {
                    0 => Err("cancelled".into()),
                    _ if signal[0] == 0 => Err("reader failed".into()),
                    _ => Ok(text("vision")),
                }
            },
            Instant::now(),
            Duration::ZERO,
            COMPILE_WAIT,
        );
        let Vision::Running(running) = read else {
            panic!("the read should still be waiting for a signal");
        };
        assert!(matches!(*state(), Model::Reading(_)));
        running
    }

    #[test]
    fn a_live_result_closes_the_request_even_before_the_helper_starts() {
        let (mut reader, owner) = std::io::pipe().unwrap();
        let (sender, receiver) = mpsc::channel();
        drop(sender);
        let running = RunningVision {
            budget: COMPILE_WAIT,
            receiver,
            owner,
            started: Instant::now(),
        };
        let result = running.finish(Some(Ok(text("live"))));
        assert_eq!(first_line(result), "live");
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn a_cancelled_foreground_read_releases_the_model_for_the_next_copy() {
        let _serial = serial();
        let mut running = pending_vision();
        let cancelled = std::mem::replace(&mut running.receiver, mpsc::channel().1);
        let result = running.finish(Some(Ok(text("live"))));
        assert_eq!(first_line(result), "live");
        let rejected = cancelled.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(rejected.unwrap_err(), "cancelled");
        assert_eq!(*state(), Model::Cold);
        let next = read_with(source(), None, readers(vision_text, live_failed, no));
        assert_eq!(first_line(next), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 2);
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn an_unavailable_fallback_keeps_the_original_vision_read() {
        let _serial = serial();
        let mut running = pending_vision();
        running.owner.write_all(&[1]).unwrap();
        assert_eq!(first_line(running.finish(None)), "vision");
        assert_eq!(*state(), Model::Ready);
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_barcode_error_does_not_start_another_wait() {
        let _serial = serial();
        let mut running = pending_vision();
        let cancelled = std::mem::replace(&mut running.receiver, mpsc::channel().1);
        let result = running.finish(Some(Err("barcode reader failed".into())));
        assert_eq!(result.unwrap_err(), "barcode reader failed");
        assert_eq!(
            cancelled
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap_err(),
            "cancelled"
        );
        assert_eq!(*state(), Model::Cold);
    }

    #[test]
    fn an_expired_fallback_wait_releases_the_reader_without_a_new_deadline() {
        let _serial = serial();
        let mut running = pending_vision();
        running.started = Instant::now().checked_sub(COMPILE_WAIT).unwrap();
        let (hold, receiver) = mpsc::channel();
        let cancelled = std::mem::replace(&mut running.receiver, receiver);
        assert_eq!(
            running.finish(None).unwrap_err(),
            "Text recognition timed out"
        );
        drop(hold);
        let rejected = cancelled.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(rejected.unwrap_err(), "cancelled");
        assert_eq!(*state(), Model::Cold);
    }

    #[test]
    fn a_failed_foreground_reader_does_not_stick_in_compiling() {
        let _serial = serial();
        let mut running = pending_vision();
        running.owner.write_all(&[0]).unwrap();
        assert_eq!(running.finish(None).unwrap_err(), "reader failed");
        assert_eq!(*state(), Model::Cold);
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_slow_vision_read_hands_over_and_settles_when_done() {
        let _serial = serial();
        publish(Model::Ready);
        let running = match vision_within(
            VisionSlot::acquire(Request::PreferReady, STALE_AFTER).unwrap(),
            source(),
            None,
            vision_slow,
            Instant::now(),
            Duration::from_millis(20),
            COMPILE_WAIT,
        ) {
            Vision::Running(running) => running,
            Vision::Done(_) => panic!("the read should still be running"),
        };
        assert!(matches!(*state(), Model::Reading(_)));
        let result = running.finish(None);
        assert_eq!(first_line(result), "vision");
        assert_eq!(*state(), Model::Ready);
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_second_warm_copy_preserves_the_format_of_its_own_image() {
        let _serial = serial();
        let mut first = pending_vision();
        assert!(prepare_layout().is_none());
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            first.owner.write_all(&[1]).unwrap();
            first.finish(None)
        });
        let mut layout = readers(
            |path, language, _, _| {
                assert_eq!(path, Path::new("second.png"));
                assert_eq!(language, Some("fr"));
                assert!(matches!(*state(), Model::Reading(_)));
                Ok(Recognized {
                    lines: vec![
                        TextLine::new("Cap records your screen and", 40., 0., 200., 20.),
                        TextLine::new("keeps every frame sharp.", 40., 30., 170., 20.),
                    ],
                    ..Recognized::default()
                })
            },
            |_, _| {
                let mut transcript = text("Cap records your screen and keeps every frame sharp.");
                transcript.transcript = true;
                Some(transcript)
            },
            yes,
        );
        layout.keep_line_breaks = true;
        let second = read_with(Source::File("second.png".into()), Some("fr"), layout).unwrap();
        assert_eq!(first_line(release.join().unwrap()), "vision");
        let keep = crate::text_capture::format::clip_for(&second, true, false).unwrap();
        let join = crate::text_capture::format::clip_for(&second, false, false).unwrap();
        assert_eq!(
            keep.text(),
            "Cap records your screen and\nkeeps every frame sharp."
        );
        assert_eq!(
            join.text(),
            "Cap records your screen and keeps every frame sharp."
        );
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_stale_owner_never_forces_a_second_full_layout_read() {
        let _serial = serial();
        let mut first = pending_vision();
        publish(Model::Reading(
            Instant::now().checked_sub(STALE_AFTER).unwrap(),
        ));
        let next = read_with(source(), None, readers(vision_text, live_text, yes));
        assert_eq!(first_line(next), "live");
        assert!(prepare_layout().is_none());
        first.owner.write_all(&[1]).unwrap();
        assert_eq!(first_line(first.finish(None)), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_busy_foreground_reader_cannot_be_stolen_by_a_waiter_or_warmup() {
        let _serial = serial();
        publish(Model::Ready);
        let slot = VisionSlot::acquire(Request::PreferReady, STALE_AFTER).unwrap();
        assert!(VisionSlot::acquire(Request::Required, Duration::from_millis(1)).is_none());
        assert!(prepare_layout().is_none());
        assert!(
            vision_when_available(source().path(), None, vision_text, Duration::from_millis(1))
                .is_err()
        );
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
        assert!(matches!(*state(), Model::Reading(_)));
        drop(slot);
        assert_eq!(*state(), Model::Cold);
    }

    #[test]
    fn a_waiter_claims_a_ready_model_until_its_own_read_ends() {
        let _serial = serial();
        publish(Model::Ready);
        let result = vision_when_available(
            Path::new("next.png"),
            None,
            |path, language, parent, remaining| {
                assert_eq!(path, Path::new("next.png"));
                assert!(matches!(*state(), Model::Reading(_)));
                assert!(VisionSlot::acquire(Request::Required, Duration::from_millis(1)).is_none());
                assert!(prepare_layout().is_none());
                vision_text(path, language, parent, remaining)
            },
            COMPILE_WAIT,
        );
        assert_eq!(first_line(result), "vision");
        assert_eq!(*state(), Model::Ready);
    }

    #[test]
    fn a_busy_model_has_a_short_grace_for_a_second_plain_copy() {
        let _serial = serial();
        let mut first = pending_vision();
        let started = Instant::now();
        let second = read_with(
            Source::File("second.png".into()),
            Some("fr"),
            readers(
                |_, _, _, _| panic!("another full reader ran"),
                |path, language| {
                    assert_eq!(path, Path::new("second.png"));
                    assert_eq!(language, Some("fr"));
                    Some(text("second"))
                },
                yes,
            ),
        );
        assert_eq!(first_line(second), "second");
        assert!(started.elapsed() >= BUSY_GRACE);
        assert!(started.elapsed() < STALE_AFTER);
        assert!(matches!(*state(), Model::Reading(_)));
        assert!(prepare_layout().is_none());
        first.owner.write_all(&[1]).unwrap();
        assert_eq!(first_line(first.finish(None)), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
        assert_eq!(*state(), Model::Ready);
    }
}
