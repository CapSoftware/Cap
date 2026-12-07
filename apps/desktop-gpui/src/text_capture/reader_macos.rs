//! Which recogniser reads a capture on macOS.
//!
//! Vision compiles its text model for each app on first use: measured 25 s on
//! an M4 mini, out of Cap's process, then about 0.1 s a read. It compiles
//! again after a macOS update or whenever macOS clears the app's caches, which
//! it does when the disk runs low. Live Text reads in a system service whose
//! models are always compiled, in 0.1-0.4 s.
//!
//! Vision reads once it is known to be compiled, since its line boxes lay
//! out the copied paragraphs. Until then Live Text reads, and Vision compiles
//! in the background, started when the picker opens.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::format::Recognized;
use super::live_text;

const COLD: u8 = 0;
const COMPILING: u8 = 1;
const READY: u8 = 2;

/// Vision's compiled model, as far as this session has seen.
static VISION: AtomicU8 = AtomicU8::new(COLD);

/// A read of a compiled model takes about 0.2 s on an M4, starting the reading
/// copy of Cap included, and a first read in a new script about 3 s; a
/// compile takes 20 s or more. One still going after this is compiling again.
const STALE_AFTER: Duration = Duration::from_secs(5);

/// How long a read waits for a compile already running, when Live Text
/// cannot read in its place.
const COMPILE_WAIT: Duration = Duration::from_secs(90);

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
    VISION.load(Ordering::Acquire) == COMPILING && !live_text::available()
}

/// Compiles Vision's model in the background, unless it is ready or already
/// compiling. A compiled one only costs a 0.2 s read in a short-lived copy.
pub fn warm_up() {
    if VISION
        .compare_exchange(COLD, COMPILING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("text-capture-warm-up".into())
        .spawn(|| {
            // SAFETY: sets this thread's own QoS class.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let started = Instant::now();
            let result = super::warm_up();
            settle(&result);
            match result {
                Ok(()) => tracing::info!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "text recognition warmed up"
                ),
                Err(error) => tracing::warn!("text recognition warm-up failed: {error}"),
            }
        });
    if let Err(error) = spawned {
        VISION.store(COLD, Ordering::Release);
        tracing::warn!("could not start the text recognition warm-up: {error}");
    }
}

fn settle<T>(result: &Result<T, String>) {
    VISION.store(if result.is_ok() { READY } else { COLD }, Ordering::Release);
}

/// The text and codes in `source`. Never call this on the main thread: Live
/// Text finishes there.
pub fn read(source: Source, language: Option<&str>) -> Result<Recognized, String> {
    // The test binary is not Cap: Vision reads in place, and Live Text has no
    // main thread to finish on.
    if cfg!(test) {
        return super::recognize_path(source.path(), language, false);
    }
    read_with(
        source,
        language,
        Readers {
            vision: |path, language| super::recognize_path(path, language, false),
            live: live_text::read,
            live_available: live_text::available,
            codes: super::recognize_codes,
        },
    )
}

#[derive(Clone, Copy)]
struct Readers {
    vision: fn(&Path, Option<&str>) -> Result<Recognized, String>,
    live: fn(&Path, Option<&str>) -> Option<Recognized>,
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
    if VISION.load(Ordering::Acquire) == READY {
        if !(readers.live_available)() {
            return (readers.vision)(source.path(), language);
        }
        let running = match vision_within(source.clone(), language, readers.vision, STALE_AFTER) {
            Vision::Done(result) => return result,
            Vision::Running(running) => running,
        };
        tracing::info!("text recognition is compiling again; Live Text reads");
        return match live_or_codes(&source, language, readers) {
            Some(result) => result,
            None => running
                .recv()
                .unwrap_or_else(|_| Err("Text recognition stopped".to_string())),
        };
    }
    warm_up();
    if let Some(result) = live_or_codes(&source, language, readers) {
        return result;
    }
    wait_for_compile();
    (readers.vision)(source.path(), language)
}

/// Live Text's read, or the codes when it found no text (Vision's barcode
/// detector compiles in about a second and leaves the text model alone).
/// `None` when Live Text could not read.
fn live_or_codes(
    source: &Source,
    language: Option<&str>,
    readers: Readers,
) -> Option<Result<Recognized, String>> {
    match (readers.live)(source.path(), language) {
        Some(found) if !found.lines.is_empty() => Some(Ok(found)),
        Some(_) => Some((readers.codes)(source.path())),
        None => None,
    }
}

fn wait_for_compile() {
    let started = Instant::now();
    while VISION.load(Ordering::Acquire) == COMPILING && started.elapsed() < COMPILE_WAIT {
        std::thread::sleep(Duration::from_millis(100));
    }
}

enum Vision {
    Done(Result<Recognized, String>),
    /// Still compiling: the read goes on and settles the model's state, and
    /// its result still arrives here.
    Running(mpsc::Receiver<Result<Recognized, String>>),
}

/// Vision's read, or the read still running once it has taken `limit`.
/// Whichever side sets `finished` second owns settling the state: a read that
/// ends just as the wait gives up is taken as done, and one that ends later
/// settles the state itself.
fn vision_within(
    source: Source,
    language: Option<&str>,
    vision: fn(&Path, Option<&str>) -> Result<Recognized, String>,
    limit: Duration,
) -> Vision {
    let (sender, receiver) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let language = language.map(str::to_string);
    let job_source = source.clone();
    let job_language = language.clone();
    let job_finished = finished.clone();
    let spawned = std::thread::Builder::new()
        .name("text-capture-vision".into())
        .spawn(move || {
            let result = vision(job_source.path(), job_language.as_deref());
            if job_finished.swap(true, Ordering::AcqRel) {
                settle(&result);
            }
            let _ = sender.send(result);
        });
    if spawned.is_err() {
        return Vision::Done(vision(source.path(), language.as_deref()));
    }
    match receiver.recv_timeout(limit) {
        Ok(result) => Vision::Done(result),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Before giving up, so a read that ends after it settles last.
            VISION.store(COMPILING, Ordering::Release);
            if !finished.swap(true, Ordering::AcqRel) {
                return Vision::Running(receiver);
            }
            // The read ended in between and is sending its result.
            let result = receiver
                .recv()
                .unwrap_or_else(|_| Err("Text recognition stopped".to_string()));
            settle(&result);
            Vision::Done(result)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Vision::Done(Err("Text recognition stopped".to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_capture::format::TextLine;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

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

    fn vision_text(_: &Path, _: Option<&str>) -> Result<Recognized, String> {
        VISION_READS.fetch_add(1, Ordering::AcqRel);
        Ok(text("vision"))
    }

    fn vision_slow(_: &Path, _: Option<&str>) -> Result<Recognized, String> {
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
        vision: fn(&Path, Option<&str>) -> Result<Recognized, String>,
        live: fn(&Path, Option<&str>) -> Option<Recognized>,
        live_available: fn() -> bool,
    ) -> Readers {
        Readers {
            vision,
            live,
            live_available,
            codes,
        }
    }

    fn first_line(result: Result<Recognized, String>) -> String {
        result.unwrap().lines[0].text.clone()
    }

    fn settle_after(ms: u64) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            VISION.store(READY, Ordering::Release);
        });
    }

    #[test]
    fn a_compiled_model_reads_with_vision() {
        let _serial = serial();
        VISION.store(READY, Ordering::Release);
        let read = read_with(source(), None, readers(vision_text, live_text, yes));
        assert_eq!(first_line(read), "vision");
        assert_eq!(VISION.load(Ordering::Acquire), READY);
    }

    #[test]
    fn a_model_still_compiling_reads_with_live_text() {
        let _serial = serial();
        VISION.store(COMPILING, Ordering::Release);
        let read = read_with(source(), None, readers(vision_text, live_text, yes));
        assert_eq!(first_line(read), "live");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 0);
    }

    #[test]
    fn nothing_read_by_live_text_reads_codes() {
        let _serial = serial();
        VISION.store(COMPILING, Ordering::Release);
        let read = read_with(source(), None, readers(vision_text, live_nothing, yes));
        assert_eq!(first_line(read), "codes");
    }

    #[test]
    fn without_live_text_the_running_compile_is_waited_for_then_read_once() {
        let _serial = serial();
        VISION.store(COMPILING, Ordering::Release);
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
        VISION.store(READY, Ordering::Release);
        let read = read_with(source(), None, readers(vision_slow, live_failed, no));
        assert_eq!(first_line(read), "vision");
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
        assert_eq!(VISION.load(Ordering::Acquire), READY);
    }

    #[test]
    fn a_slow_vision_read_hands_over_and_settles_when_done() {
        let _serial = serial();
        VISION.store(READY, Ordering::Release);
        let running = match vision_within(source(), None, vision_slow, Duration::from_millis(20)) {
            Vision::Running(running) => running,
            Vision::Done(_) => panic!("the read should still be running"),
        };
        assert_eq!(VISION.load(Ordering::Acquire), COMPILING);
        let result = running.recv().unwrap();
        assert_eq!(first_line(result), "vision");
        assert_eq!(VISION.load(Ordering::Acquire), READY);
        assert_eq!(VISION_READS.load(Ordering::Acquire), 1);
    }
}
