use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use cap_project::CursorEvents;
use serde::{Deserialize, Serialize};

/// Bump when detection changes so cached results from older detectors are
/// analysed again.
pub const DETECTOR_VERSION: u32 = 2;

const CACHE_FILE: &str = "cursor-hover.json";
const PROGRESS_FILE: &str = "cursor-hover.progress.json";
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Decoding stays on the analysis thread itself: decoder worker threads would
/// not inherit its background priority on every platform.
const ANALYSIS_DECODE_THREADS: usize = 1;
const PAUSE_POLL: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoverCache {
    version: u32,
    display_bytes: u64,
    changes_ms: Vec<f64>,
}

/// Where an interrupted analysis stopped. Decoding again from `warmup_ticks`
/// refills the detector's frame ring by `ticks`, and the rest of its state is
/// taken from here.
///
/// Times are kept as bit patterns: a float read back from JSON text is not
/// always the float that was written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoverProgress {
    version: u32,
    display_bytes: u64,
    cursor_offset_bits: u64,
    ticks: i64,
    warmup_ticks: i64,
    detector: DetectorState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectorState {
    ring_hash: u64,
    changes_bits: Vec<u64>,
    last_active_bits: Option<u64>,
    burst: Option<SavedBurst>,
}

/// An open burst, placed by how many frames back from the newest it began
/// and last grew.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedBurst {
    start_back: usize,
    end_back: usize,
    end_bits: u64,
    quiet_before: bool,
}

fn cache_path(display: &Path) -> Option<PathBuf> {
    Some(display.parent()?.join(CACHE_FILE))
}

fn progress_path(display: &Path) -> Option<PathBuf> {
    Some(display.parent()?.join(PROGRESS_FILE))
}

fn display_bytes(display: &Path) -> Option<u64> {
    let metadata = std::fs::metadata(display).ok()?;
    metadata.is_file().then_some(metadata.len())
}

pub fn cached_changes(display: &Path) -> Option<Vec<f64>> {
    let file = std::fs::read(cache_path(display)?).ok()?;
    let cache: HoverCache = serde_json::from_slice(&file).ok()?;
    (cache.version == DETECTOR_VERSION && Some(cache.display_bytes) == display_bytes(display))
        .then_some(cache.changes_ms)
}

pub fn needs_analysis(display: &Path) -> bool {
    display_bytes(display).is_some() && cached_changes(display).is_none()
}

fn write_cache(display: &Path, changes_ms: &[f64]) -> Result<(), String> {
    let path = cache_path(display).ok_or("display video has no folder")?;
    let cache = HoverCache {
        version: DETECTOR_VERSION,
        display_bytes: display_bytes(display).ok_or("display video is missing")?,
        changes_ms: changes_ms.to_vec(),
    };
    let partial = path.with_extension("json.partial");
    std::fs::write(
        &partial,
        serde_json::to_vec(&cache).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(&partial, &path).map_err(|e| e.to_string())
}

fn saved_progress(display: &Path, cursor_offset_ms: f64) -> Option<HoverProgress> {
    let file = std::fs::read(progress_path(display)?).ok()?;
    let progress: HoverProgress = serde_json::from_slice(&file).ok()?;
    (progress.version == DETECTOR_VERSION
        && Some(progress.display_bytes) == display_bytes(display)
        && progress.cursor_offset_bits == cursor_offset_ms.to_bits()
        && progress.warmup_ticks <= progress.ticks)
        .then_some(progress)
}

fn write_progress(display: &Path, progress: &HoverProgress) -> Result<(), String> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let path = progress_path(display).ok_or("display video has no folder")?;
    // Each write has its own temporary file, so two analyses of one recording
    // can only replace the saved progress whole. Either one's is a position
    // the analysis can continue from.
    let partial = path.with_extension(format!(
        "json.{}.{}.partial",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(
        &partial,
        serde_json::to_vec(progress).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(&partial, &path).map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        e.to_string()
    })
}

fn clear_progress(display: &Path) {
    if let Some(path) = progress_path(display) {
        let _ = std::fs::remove_file(path);
    }
}

/// Every display video the analysis has opened, so tests can prove it never
/// decodes anything for projects that have not asked for it.
#[cfg(test)]
pub(crate) static OPENED_FOR_TEST: std::sync::Mutex<Vec<PathBuf>> =
    std::sync::Mutex::new(Vec::new());

enum Run {
    Finished(Vec<f64>),
    Cancelled,
    ResumeFailed,
}

/// `cursor_offset_ms` is added to video timestamps to reach cursor time.
/// Waits while `should_pause` holds (playback, an export). Returns
/// `Ok(None)` when cancelled, having saved how far it got: the next call
/// continues from there and ends with the result an uninterrupted run gives.
pub fn analyze(
    display: &Path,
    cursor: &CursorEvents,
    cursor_offset_ms: f64,
    cancel: &AtomicBool,
    should_pause: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(f32),
) -> Result<Option<Vec<f64>>, String> {
    #[cfg(test)]
    OPENED_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(display.to_path_buf());
    if let Some(saved) = saved_progress(display, cursor_offset_ms) {
        match run(
            display,
            cursor,
            cursor_offset_ms,
            cancel,
            should_pause,
            progress,
            Some(saved),
        )? {
            Run::Finished(changes) => return Ok(Some(changes)),
            Run::Cancelled => return Ok(None),
            Run::ResumeFailed => clear_progress(display),
        }
    }
    match run(
        display,
        cursor,
        cursor_offset_ms,
        cancel,
        should_pause,
        progress,
        None,
    )? {
        Run::Finished(changes) => Ok(Some(changes)),
        Run::Cancelled | Run::ResumeFailed => Ok(None),
    }
}

fn run(
    display: &Path,
    cursor: &CursorEvents,
    cursor_offset_ms: f64,
    cancel: &AtomicBool,
    should_pause: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(f32),
    resume: Option<HoverProgress>,
) -> Result<Run, String> {
    let mut input = ffmpeg::format::input(&display).map_err(|e| format!("open video: {e}"))?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or("no video stream")?;
    let stream_index = stream.index();
    let time_base = stream.time_base();
    let seconds_per_tick =
        f64::from(time_base.numerator()) / f64::from(time_base.denominator()).max(1.0);
    let duration_secs = (stream.duration() as f64 * seconds_per_tick).max(0.001);

    let mut context = ffmpeg::codec::Context::from_parameters(stream.parameters())
        .map_err(|e| format!("video params: {e}"))?;
    context.set_threading(ffmpeg::threading::Config::count(ANALYSIS_DECODE_THREADS));
    let mut decoder = context
        .decoder()
        .video()
        .map_err(|e| format!("video decoder: {e}"))?;
    decoder.set_packet_time_base(time_base);

    let width = ((decoder.width() / 2).clamp(320, 720) / 2) * 2;
    let height = ((u64::from(decoder.height()) * u64::from(width) / u64::from(decoder.width()))
        .max(2) as u32
        / 2)
        * 2;
    let scaler = ffmpeg::software::scaling::context::Context::get(
        decoder.format(),
        decoder.width(),
        decoder.height(),
        ffmpeg::format::Pixel::GRAY8,
        width,
        height,
        ffmpeg::software::scaling::flag::Flags::AREA,
    )
    .map_err(|e| format!("create scaler: {e}"))?;

    if let Some(saved) = &resume {
        let warmup_ticks = saved
            .warmup_ticks
            .min(saved.ticks - (RESUME_WARMUP_MS / 1000.0 / seconds_per_tick).ceil() as i64);
        let micros = (warmup_ticks as f64 * seconds_per_tick * 1_000_000.0).floor() as i64;
        if input.seek(micros, ..micros).is_err() {
            return Ok(Run::ResumeFailed);
        }
    }

    let mut frames = FrameFeed {
        scaler,
        decoded: ffmpeg::frame::Video::empty(),
        gray: ffmpeg::frame::Video::empty(),
        pointer: PointerTrack::new(cursor),
        detector: HoverDetector::new(width as usize, height as usize),
        width: width as usize,
        height: height as usize,
        seconds_per_tick,
        duration_secs,
        cursor_offset_ms,
        resume,
        resume_failed: false,
        recent_ticks: VecDeque::with_capacity(RESUME_WARMUP_FRAMES + 1),
    };
    // Progress is saved between packets, never inside a frame's analysis.
    let mut saved_at = std::time::Instant::now();

    for (packet_stream, packet) in input.packets() {
        while should_pause() && !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(PAUSE_POLL);
        }
        if cancel.load(Ordering::Relaxed) {
            frames.save_progress(display);
            return Ok(Run::Cancelled);
        }
        if packet_stream.index() != stream_index {
            continue;
        }
        decoder
            .send_packet(&packet)
            .map_err(|e| format!("send packet: {e}"))?;
        frames.drain(&mut decoder, progress)?;
        if frames.resume_failed {
            return Ok(Run::ResumeFailed);
        }
        if saved_at.elapsed() >= PROGRESS_INTERVAL {
            frames.save_progress(display);
            saved_at = std::time::Instant::now();
        }
    }
    decoder.send_eof().map_err(|e| format!("send eof: {e}"))?;
    frames.drain(&mut decoder, progress)?;
    if frames.resume_failed || frames.resume.is_some() {
        return Ok(Run::ResumeFailed);
    }

    let changes = frames.detector.finish();
    write_cache(display, &changes)?;
    clear_progress(display);
    Ok(Run::Finished(changes))
}

struct FrameFeed {
    scaler: ffmpeg::software::scaling::context::Context,
    decoded: ffmpeg::frame::Video,
    gray: ffmpeg::frame::Video,
    pointer: PointerTrack,
    detector: HoverDetector,
    width: usize,
    height: usize,
    seconds_per_tick: f64,
    duration_secs: f64,
    cursor_offset_ms: f64,
    /// The saved position still ahead; `None` once the detector has taken it
    /// over, and in a run that started from the first frame.
    resume: Option<HoverProgress>,
    resume_failed: bool,
    recent_ticks: VecDeque<i64>,
}

impl FrameFeed {
    fn drain(
        &mut self,
        decoder: &mut ffmpeg::decoder::Video,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(), String> {
        while !self.resume_failed && decoder.receive_frame(&mut self.decoded).is_ok() {
            self.scaler
                .run(&self.decoded, &mut self.gray)
                .map_err(|e| format!("scale frame: {e}"))?;
            let ticks = self
                .decoded
                .timestamp()
                .or_else(|| self.decoded.pts())
                .unwrap_or(0);
            let video_secs = ticks as f64 * self.seconds_per_tick;
            let time_ms = video_secs * 1000.0 + self.cursor_offset_ms;
            let stride = self.gray.stride(0);
            let mut luma = Vec::with_capacity(self.width * self.height);
            for row in self.gray.data(0).chunks(stride).take(self.height) {
                luma.extend_from_slice(&row[..self.width]);
            }
            let (width, height) = (self.width as f64, self.height as f64);
            let position = self.pointer.position(time_ms).and_then(|(x, y)| {
                let (px, py) = (x * width, y * height);
                (px >= 0.0 && py >= 0.0 && px < width && py < height)
                    .then_some((px as usize, py as usize))
            });
            self.detector
                .push(time_ms, luma, position, self.pointer.busy(time_ms));
            if let Some(saved) = &self.resume
                && ticks >= saved.ticks
            {
                if ticks == saved.ticks && self.detector.resume_from(&saved.detector) {
                    self.resume = None;
                } else {
                    self.resume_failed = true;
                }
            }
            if self.recent_ticks.len() > RESUME_WARMUP_FRAMES {
                self.recent_ticks.pop_front();
            }
            self.recent_ticks.push_back(ticks);
            progress((video_secs / self.duration_secs).clamp(0.0, 1.0) as f32);
        }
        Ok(())
    }

    /// Saves nothing while a saved position is still ahead: until then the
    /// detector holds warm-up state, and the file on disk is the one to keep.
    fn save_progress(&self, display: &Path) {
        if self.resume.is_some() || self.resume_failed {
            return;
        }
        let (Some(&warmup_ticks), Some(&ticks), Some(display_bytes)) = (
            self.recent_ticks.front(),
            self.recent_ticks.back(),
            display_bytes(display),
        ) else {
            return;
        };
        let progress = HoverProgress {
            version: DETECTOR_VERSION,
            display_bytes,
            cursor_offset_bits: self.cursor_offset_ms.to_bits(),
            ticks,
            warmup_ticks,
            detector: self.detector.state(),
        };
        if let Err(error) = write_progress(display, &progress) {
            tracing::debug!(%error, "could not save hover analysis progress");
        }
    }
}

/// Background priority for the calling thread, so the analysis only uses
/// time the editor, playback and other apps leave idle.
pub fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    {
        const QOS_CLASS_BACKGROUND: u32 = 0x09;
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
        }
        // SAFETY: only changes the scheduling class of the calling thread.
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_BACKGROUND, 0) };
    }
    #[cfg(target_os = "linux")]
    {
        const PRIO_PROCESS: i32 = 0;
        unsafe extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        // SAFETY: on Linux `who == 0` with PRIO_PROCESS sets only the
        // calling thread's nice value.
        unsafe { setpriority(PRIO_PROCESS, 0, 19) };
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: only changes the priority of the calling thread.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }
}

struct PointerTrack {
    moves: Vec<(f64, f64, f64)>,
    clicks: Vec<f64>,
    held: Vec<(f64, f64)>,
}

/// Clicks and drags already anchor the cursor, and their own feedback
/// (pressed buttons, selections, drawing) would read as hover changes.
const CLICK_GUARD_MS: f64 = 150.0;
const IDLE_GAP_MS: f64 = 66.0;

impl PointerTrack {
    fn new(cursor: &CursorEvents) -> Self {
        let mut moves: Vec<(f64, f64, f64)> =
            cursor.moves.iter().map(|m| (m.time_ms, m.x, m.y)).collect();
        moves.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut clicks: Vec<_> = cursor.clicks.iter().collect();
        clicks.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        // A held stretch lasts from the first press until every button pressed
        // during it is released, so letting go of one button while another is
        // still down keeps the guard on.
        let mut held = Vec::new();
        let mut pressed = [false; 2];
        let mut down_at = None;
        for click in &clicks {
            let button = usize::from(click.cursor_num);
            if button >= pressed.len() {
                continue;
            }
            if click.down {
                pressed[button] = true;
                down_at.get_or_insert(click.time_ms);
            } else if std::mem::take(&mut pressed[button])
                && !pressed.contains(&true)
                && let Some(start) = down_at.take()
            {
                held.push((start, click.time_ms));
            }
        }
        if let Some(start) = down_at {
            held.push((start, f64::INFINITY));
        }
        Self {
            moves,
            clicks: clicks.iter().map(|click| click.time_ms).collect(),
            held,
        }
    }

    fn position(&self, time_ms: f64) -> Option<(f64, f64)> {
        let moves = &self.moves;
        let next = moves.partition_point(|m| m.0 <= time_ms);
        let (a, b) = match (next.checked_sub(1).map(|i| moves[i]), moves.get(next)) {
            (None, None) => return None,
            (None, Some(b)) => return Some((b.1, b.2)),
            (Some(a), None) => return Some((a.1, a.2)),
            (Some(a), Some(b)) => (a, *b),
        };
        if b.0 - a.0 > IDLE_GAP_MS {
            return Some((a.1, a.2));
        }
        let u = (time_ms - a.0) / (b.0 - a.0).max(1e-9);
        Some((a.1 + (b.1 - a.1) * u, a.2 + (b.2 - a.2) * u))
    }

    fn busy(&self, time_ms: f64) -> bool {
        let next = self
            .clicks
            .partition_point(|&t| t < time_ms - CLICK_GUARD_MS);
        if self
            .clicks
            .get(next)
            .is_some_and(|&t| t <= time_ms + CLICK_GUARD_MS)
        {
            return true;
        }
        self.held
            .iter()
            .any(|&(start, end)| start <= time_ms && time_ms <= end)
    }
}

struct Frame {
    time_ms: f64,
    luma: Vec<u8>,
    pointer: Option<(usize, usize)>,
    busy: bool,
    active: bool,
    global: f32,
}

/// Thresholds are tuned at a 395 px wide analysis frame and scaled with the
/// analysis width, so a probe covers the same share of the screen at any size.
const TUNED_WIDTH: f32 = 395.0;
const PROBE_RADIUS: f32 = 26.0;
const MAX_SHIFT: f32 = 60.0;
const STILL_POINTER: f32 = 3.0;
const PIXEL_THRESHOLD: u8 = 12;
const ACTIVE_FRACTION: f32 = 0.004;
const NET_CHANGE_FRACTION: f32 = 0.02;
const MAX_BURST_MS: f64 = 250.0;
/// Quiet is measured in time, not frames: an animation recorded at a higher
/// frame rate than it runs repeats frames, so a single unchanged frame does
/// not mean the picture has settled.
const QUIET_MS: f64 = 100.0;
const GLOBAL_LIMIT: f32 = 0.2;
const SCROLL_RATIO: f32 = 0.5;
/// A plain patch matches any shifted plain patch, so a highlight switching
/// off would read as a scroll; only textured content can be seen to move.
const MIN_SCROLL_TEXTURE: f32 = 6.0;
const MERGE_MS: f64 = 120.0;
const RING_FRAMES: usize = 48;
/// How far before a saved position decoding starts again, in frames and in
/// time. More than the ring needs, so a decoder that takes a few frames to
/// settle after a seek still arrives with the ring the saved run had.
const RESUME_WARMUP_FRAMES: usize = 2 * RING_FRAMES;
const RESUME_WARMUP_MS: f64 = 2000.0;

/// Streams frames and reports short, isolated bursts of change around the
/// pointer: quiet before and after, a visibly different picture at some point,
/// not most of the screen, not while a button is held, and not content sliding
/// past a still pointer (scrolling). Continuous change (video, animation)
/// never goes quiet and is ignored.
struct HoverDetector {
    width: usize,
    height: usize,
    probe_radius: usize,
    max_shift: i32,
    still_pointer: f32,
    frames: VecDeque<Frame>,
    first_index: usize,
    burst: Option<Burst>,
    last_active_ms: Option<f64>,
    changes: Vec<f64>,
}

#[derive(Clone, Copy)]
struct Burst {
    start: usize,
    end: usize,
    end_ms: f64,
    quiet_before: bool,
}

impl HoverDetector {
    fn new(width: usize, height: usize) -> Self {
        let scale = width as f32 / TUNED_WIDTH;
        Self {
            width,
            height,
            probe_radius: (PROBE_RADIUS * scale).round() as usize,
            max_shift: (MAX_SHIFT * scale).round() as i32,
            still_pointer: STILL_POINTER * scale,
            frames: VecDeque::with_capacity(RING_FRAMES),
            first_index: 0,
            burst: None,
            last_active_ms: None,
            changes: Vec::new(),
        }
    }

    fn frame(&self, index: usize) -> Option<&Frame> {
        self.frames.get(index.checked_sub(self.first_index)?)
    }

    fn push(&mut self, time_ms: f64, luma: Vec<u8>, pointer: Option<(usize, usize)>, busy: bool) {
        let mut frame = Frame {
            time_ms,
            luma,
            pointer,
            busy,
            active: false,
            global: 0.0,
        };
        if let Some(previous) = self.frames.back() {
            let activity = [frame.pointer, previous.pointer]
                .into_iter()
                .flatten()
                .map(|(x, y)| self.changed_fraction(&previous.luma, &frame.luma, x, y))
                .fold(0.0, f32::max);
            frame.active = activity >= ACTIVE_FRACTION;
            frame.global = global_fraction(&previous.luma, &frame.luma);
        }

        let index = self.first_index + self.frames.len();
        if self.frames.len() == RING_FRAMES {
            self.frames.pop_front();
            self.first_index += 1;
        }
        let active = frame.active;
        self.frames.push_back(frame);

        if active {
            match self.burst {
                Some(burst) if time_ms - burst.end_ms < QUIET_MS => {
                    self.burst = Some(Burst {
                        end: index,
                        end_ms: time_ms,
                        ..burst
                    });
                }
                previous => {
                    if let Some(burst) = previous {
                        self.evaluate(burst, index - 1);
                    }
                    let quiet_before = index > self.first_index
                        && self
                            .last_active_ms
                            .is_none_or(|last| time_ms - last >= QUIET_MS);
                    self.burst = Some(Burst {
                        start: index,
                        end: index,
                        end_ms: time_ms,
                        quiet_before,
                    });
                }
            }
            self.last_active_ms = Some(time_ms);
        } else if let Some(burst) = self.burst
            && time_ms - burst.end_ms >= QUIET_MS
        {
            self.burst = None;
            self.evaluate(burst, index);
        }
    }

    fn evaluate(&mut self, burst: Burst, after: usize) {
        let Burst {
            start,
            end,
            quiet_before,
            ..
        } = burst;
        if !quiet_before {
            return;
        }
        let (Some(first), Some(last), Some(before)) =
            (self.frame(start), self.frame(end), self.frame(start - 1))
        else {
            return;
        };
        if last.time_ms - first.time_ms > MAX_BURST_MS {
            return;
        }
        let probes: Vec<(usize, usize)> = [first.pointer, before.pointer]
            .into_iter()
            .flatten()
            .collect();
        let Some(&(cx, cy)) = probes.first() else {
            return;
        };
        let net = (start..=after)
            .filter_map(|i| self.frame(i))
            .flat_map(|frame| {
                probes
                    .iter()
                    .map(|&(x, y)| self.changed_fraction(&before.luma, &frame.luma, x, y))
            })
            .fold(0.0, f32::max);
        if net < NET_CHANGE_FRACTION {
            return;
        }
        let in_burst = start..=end;
        if in_burst.clone().any(|i| {
            self.frame(i)
                .is_none_or(|f| f.busy || f.global > GLOBAL_LIMIT)
        }) {
            return;
        }
        let scrolled = self.content_moved_past_pointer(start - 1, after, cx, cy)
            || in_burst
                .clone()
                .any(|i| self.content_moved_past_pointer(i - 1, i, cx, cy));
        if scrolled {
            return;
        }
        let time_ms = first.time_ms;
        if self
            .changes
            .last()
            .is_none_or(|&last| time_ms - last > MERGE_MS)
        {
            self.changes.push(time_ms);
        }
    }

    /// A fingerprint of every frame in the ring, to tell whether a run that
    /// started later holds the frames the saved one did.
    fn ring_hash(&self) -> u64 {
        let mut hash = RingHash::new();
        for frame in &self.frames {
            hash.word(frame.time_ms.to_bits());
            hash.word(match frame.pointer {
                Some((x, y)) => ((x as u64) << 32 | y as u64) + 1,
                None => 0,
            });
            hash.word(u64::from(frame.busy) | u64::from(frame.active) << 1);
            hash.word(u64::from(frame.global.to_bits()));
            hash.bytes(&frame.luma);
        }
        hash.0
    }

    fn state(&self) -> DetectorState {
        let newest = (self.first_index + self.frames.len()).saturating_sub(1);
        DetectorState {
            ring_hash: self.ring_hash(),
            changes_bits: self.changes.iter().map(|ms| ms.to_bits()).collect(),
            last_active_bits: self.last_active_ms.map(f64::to_bits),
            burst: self.burst.map(|burst| SavedBurst {
                start_back: newest - burst.start,
                end_back: newest - burst.end,
                end_bits: burst.end_ms.to_bits(),
                quiet_before: burst.quiet_before,
            }),
        }
    }

    /// Continues a saved run from the frame it stopped on, if this detector's
    /// ring holds the frames that run's did. Whatever this detector found or
    /// had open on the way there came from warm-up frames and is dropped.
    fn resume_from(&mut self, state: &DetectorState) -> bool {
        let warmed_up = self.first_index + self.frames.len() > RING_FRAMES;
        if !warmed_up || self.ring_hash() != state.ring_hash {
            return false;
        }
        let newest = self.first_index + self.frames.len() - 1;
        let burst = match state.burst {
            Some(saved) if saved.end_back > saved.start_back => return false,
            Some(saved) if saved.start_back + 1 < self.frames.len() => Some(Burst {
                start: newest - saved.start_back,
                end: newest - saved.end_back,
                end_ms: f64::from_bits(saved.end_bits),
                quiet_before: saved.quiet_before,
            }),
            // The frame before its start has left the ring, so it can still
            // grow and close but can no longer become a change.
            Some(saved) => Some(Burst {
                start: newest,
                end: newest,
                end_ms: f64::from_bits(saved.end_bits),
                quiet_before: false,
            }),
            None => None,
        };
        self.burst = burst;
        self.last_active_ms = state.last_active_bits.map(f64::from_bits);
        self.changes = state
            .changes_bits
            .iter()
            .copied()
            .map(f64::from_bits)
            .collect();
        true
    }

    fn finish(mut self) -> Vec<f64> {
        if let Some(burst) = self.burst.take() {
            let last = self.first_index + self.frames.len() - 1;
            self.evaluate(burst, last);
        }
        self.changes
    }

    fn probe_bounds(&self, cx: usize, cy: usize) -> (usize, usize, usize, usize) {
        let r = self.probe_radius;
        (
            cx.saturating_sub(r),
            (cx + r).min(self.width - 1),
            cy.saturating_sub(r),
            (cy + r).min(self.height - 1),
        )
    }

    fn changed_fraction(&self, a: &[u8], b: &[u8], cx: usize, cy: usize) -> f32 {
        let (x0, x1, y0, y1) = self.probe_bounds(cx, cy);
        let mut changed = 0u32;
        let mut total = 0u32;
        for y in y0..=y1 {
            let row = y * self.width;
            for x in x0..=x1 {
                total += 1;
                changed += u32::from(a[row + x].abs_diff(b[row + x]) > PIXEL_THRESHOLD);
            }
        }
        changed as f32 / total.max(1) as f32
    }

    fn mean_difference(&self, a: &[u8], b: &[u8], cx: usize, cy: usize, dx: i32, dy: i32) -> f32 {
        let (x0, x1, y0, y1) = self.probe_bounds(cx, cy);
        let (w, h) = (self.width as i32, self.height as i32);
        let mut sum = 0u64;
        let mut count = 0u64;
        for y in y0 as i32..=y1 as i32 {
            let sy = y + dy;
            if !(0..h).contains(&sy) {
                continue;
            }
            for x in x0 as i32..=x1 as i32 {
                let sx = x + dx;
                if !(0..w).contains(&sx) {
                    continue;
                }
                sum += u64::from(a[(sy * w + sx) as usize].abs_diff(b[(y * w + x) as usize]));
                count += 1;
            }
        }
        if count == 0 {
            f32::INFINITY
        } else {
            sum as f32 / count as f32
        }
    }

    fn spread(&self, luma: &[u8], cx: usize, cy: usize) -> f32 {
        let (x0, x1, y0, y1) = self.probe_bounds(cx, cy);
        let mut sum = 0f32;
        let mut sum_sq = 0f32;
        let mut count = 0f32;
        for y in y0..=y1 {
            for &value in &luma[y * self.width + x0..=y * self.width + x1] {
                let value = f32::from(value);
                sum += value;
                sum_sq += value * value;
                count += 1.0;
            }
        }
        let mean = sum / count.max(1.0);
        (sum_sq / count.max(1.0) - mean * mean).max(0.0).sqrt()
    }

    /// Scrolling slides content past a pointer that stays put; a hover
    /// change can look like a shift too (the highlight hopping to the next
    /// button) but the pointer moves with it.
    fn content_moved_past_pointer(&self, from: usize, to: usize, cx: usize, cy: usize) -> bool {
        let (Some(a), Some(b)) = (self.frame(from), self.frame(to)) else {
            return false;
        };
        let travel = match (a.pointer, b.pointer) {
            (Some(pa), Some(pb)) => {
                ((pa.0 as f32 - pb.0 as f32).powi(2) + (pa.1 as f32 - pb.1 as f32).powi(2)).sqrt()
            }
            _ => 0.0,
        };
        if travel >= self.still_pointer || self.spread(&b.luma, cx, cy) < MIN_SCROLL_TEXTURE {
            return false;
        }
        let base = self.mean_difference(&a.luma, &b.luma, cx, cy, 0, 0);
        if base < 0.5 {
            return false;
        }
        let mut best = base;
        for shift in (1..=self.max_shift).filter(|s| *s <= 8 || s % 2 == 0) {
            for (dx, dy) in [(0, shift), (0, -shift), (shift, 0), (-shift, 0)] {
                best = best.min(self.mean_difference(&a.luma, &b.luma, cx, cy, dx, dy));
            }
        }
        best < base * SCROLL_RATIO
    }
}

/// FNV-1a over 8-byte words, written out so a saved fingerprint means the
/// same on every platform and toolchain.
struct RingHash(u64);

impl RingHash {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn word(&mut self, word: u64) {
        self.0 = (self.0 ^ word).wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            let mut le = [0u8; 8];
            le.copy_from_slice(word);
            self.word(u64::from_le_bytes(le));
        }
        let mut le = [0u8; 8];
        let rest = words.remainder();
        le[..rest.len()].copy_from_slice(rest);
        self.word(u64::from_le_bytes(le));
        self.word(bytes.len() as u64);
    }
}

fn global_fraction(a: &[u8], b: &[u8]) -> f32 {
    let mut changed = 0u32;
    let mut total = 0u32;
    for i in (0..a.len()).step_by(7) {
        total += 1;
        changed += u32::from(a[i].abs_diff(b[i]) > PIXEL_THRESHOLD);
    }
    changed as f32 / total.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 120;
    const H: usize = 80;

    fn blank() -> Vec<u8> {
        vec![240; W * H]
    }

    fn with_rect(
        mut luma: Vec<u8>,
        x0: usize,
        y0: usize,
        w: usize,
        h: usize,
        value: u8,
    ) -> Vec<u8> {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                luma[y * W + x] = value;
            }
        }
        luma
    }

    fn run(frames: impl IntoIterator<Item = (Vec<u8>, Option<(usize, usize)>, bool)>) -> Vec<f64> {
        let mut detector = HoverDetector::new(W, H);
        for (i, (luma, pointer, busy)) in frames.into_iter().enumerate() {
            detector.push(i as f64 * 33.0, luma, pointer, busy);
        }
        detector.finish()
    }

    #[test]
    fn a_control_lighting_up_under_the_pointer_is_found() {
        let lit = with_rect(blank(), 40, 30, 40, 16, 60);
        let frames = (0..10).map(|i| {
            (
                if i < 5 { blank() } else { lit.clone() },
                Some((60, 38)),
                false,
            )
        });
        assert_eq!(run(frames), vec![5.0 * 33.0]);
    }

    #[test]
    fn nothing_changing_finds_nothing() {
        let frames = (0..20).map(|i| (blank(), Some((10 + i, 38)), false));
        assert!(run(frames).is_empty());
    }

    #[test]
    fn changes_while_the_button_is_held_are_ignored() {
        let lit = with_rect(blank(), 40, 30, 40, 16, 60);
        let frames = (0..10).map(|i| {
            (
                if i < 5 { blank() } else { lit.clone() },
                Some((60, 38)),
                true,
            )
        });
        assert!(run(frames).is_empty());
    }

    #[test]
    fn continuous_change_under_the_pointer_is_ignored() {
        let frames = (0..30).map(|i| {
            let value = if i % 2 == 0 { 40 } else { 200 };
            (
                with_rect(blank(), 40, 30, 40, 16, value),
                Some((60, 38)),
                false,
            )
        });
        assert!(run(frames).is_empty());
    }

    #[test]
    fn an_animation_with_repeated_frames_is_ignored() {
        let frames = (0..40).map(|i| {
            let value = if (i / 2) % 2 == 0 { 40 } else { 200 };
            (
                with_rect(blank(), 40, 30, 40, 16, value),
                Some((60, 38)),
                false,
            )
        });
        assert!(run(frames).is_empty());
    }

    #[test]
    fn a_control_that_flashes_for_one_frame_is_found() {
        let lit = with_rect(blank(), 40, 30, 40, 16, 60);
        let frames = (0..12).map(|i| {
            (
                if i == 5 { lit.clone() } else { blank() },
                Some((60, 38)),
                false,
            )
        });
        assert_eq!(run(frames), vec![5.0 * 33.0]);
    }

    #[test]
    fn content_scrolling_under_a_still_pointer_is_ignored() {
        let page = |offset: usize| {
            let mut luma = blank();
            for line in 0..12 {
                let y = (line * 9 + 80 - offset % 80) % 76;
                luma = with_rect(luma, 20, y, 80, 3, 30);
            }
            luma
        };
        let frames = (0..12).map(|i| (page(if i < 6 { 0 } else { 6 }), Some((60, 40)), false));
        assert!(run(frames).is_empty());
    }

    fn clicks(events: &[(u8, bool, f64)]) -> CursorEvents {
        CursorEvents {
            clicks: events
                .iter()
                .map(|&(button, down, time_ms)| cap_project::CursorClickEvent {
                    active_modifiers: Vec::new(),
                    cursor_num: button,
                    cursor_id: "arrow".into(),
                    time_ms,
                    down,
                })
                .collect(),
            moves: Vec::new(),
        }
    }

    #[test]
    fn releasing_one_button_keeps_the_guard_while_another_is_held() {
        // Hold the first button, tap the second, then drag on until 3000 ms.
        let track = PointerTrack::new(&clicks(&[
            (0, true, 1000.0),
            (1, true, 1500.0),
            (1, false, 1600.0),
            (0, false, 3000.0),
        ]));
        assert!(track.busy(2000.0));
        assert!(track.busy(2900.0));
        assert!(!track.busy(3400.0));

        // The other order: the second button is the one held longest.
        let track = PointerTrack::new(&clicks(&[
            (0, true, 1000.0),
            (1, true, 1500.0),
            (0, false, 1600.0),
            (1, false, 3000.0),
        ]));
        assert!(track.busy(2000.0));
        assert!(!track.busy(3400.0));
    }

    #[test]
    fn a_release_without_its_press_does_not_end_a_held_button() {
        let track = PointerTrack::new(&clicks(&[
            (0, true, 1000.0),
            (1, false, 1500.0),
            (0, false, 3000.0),
        ]));
        assert!(track.busy(2000.0));
        assert!(!track.busy(3400.0));
    }

    type Scripted = (f64, Vec<u8>, Option<(usize, usize)>, bool);

    struct Script(u64);

    impl Script {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % limit
        }
    }

    /// A screen with everything the detector tells apart, at uneven frame
    /// times: quiet stretches and long holds, a control lighting up briefly,
    /// the same while a button is held, textured content scrolling under a
    /// still pointer, and a patch that keeps changing like a playing video.
    fn scripted_screen(seed: u64, count: usize) -> Vec<Scripted> {
        let mut script = Script(seed | 1);
        let texture: Vec<u8> = (0..W * H)
            .map(|i| 150 + (((i % W) * 7 + (i / W) * 13) % 90) as u8)
            .collect();
        let mut frames = Vec::with_capacity(count);
        let mut time = 0.0;
        let (mut px, mut py) = (60, 40);
        let (mut lit, mut held, mut scrolling, mut playing) = (0, 0, 0, 0);
        let mut scrolled = 0;
        for index in 0..count {
            time += match script.below(12) {
                0 => 250.0 + script.below(400) as f64,
                1..=4 => 33.0,
                _ => 16.0,
            };
            if lit == 0 && held == 0 && scrolling == 0 && playing == 0 {
                match script.below(30) {
                    0..=4 => lit = 1 + script.below(9),
                    5 => {
                        held = 4 + script.below(10);
                        lit = held;
                    }
                    6 => scrolling = 5 + script.below(12),
                    7 => playing = 20 + script.below(40),
                    8..=10 => {
                        px = 20 + script.below(80) as usize;
                        py = 15 + script.below(50) as usize;
                    }
                    _ => {}
                }
            }
            if scrolling > 0 {
                scrolled += 3;
                scrolling -= 1;
            }
            let mut luma: Vec<u8> = (0..W * H)
                .map(|i| texture[(i + scrolled * W) % (W * H)])
                .collect();
            if lit > 0 {
                luma = with_rect(luma, px - 12, py - 6, 24, 12, 40);
                lit -= 1;
            }
            if playing > 0 {
                luma = with_rect(luma, px - 10, py - 8, 20, 16, (index * 37 % 200) as u8);
                playing -= 1;
            }
            let busy = held > 0;
            held = held.saturating_sub(1);
            let pointer = (script.below(60) != 0).then_some((px, py));
            frames.push((time, luma, pointer, busy));
        }
        frames
    }

    fn feed(detector: &mut HoverDetector, frames: &[Scripted]) {
        for (time_ms, luma, pointer, busy) in frames {
            detector.push(*time_ms, luma.clone(), *pointer, *busy);
        }
    }

    /// What `FrameFeed` does across two runs: the first stops after frame
    /// `stop`, the second starts again a warm-up earlier, takes the saved
    /// state over at that frame and carries on to the end.
    fn interrupted_then_resumed(frames: &[Scripted], stop: usize) -> Option<Vec<f64>> {
        let mut first = HoverDetector::new(W, H);
        feed(&mut first, &frames[..=stop]);
        let saved = first.state();

        let by_time = frames
            .partition_point(|frame| frame.0 <= frames[stop].0 - RESUME_WARMUP_MS)
            .saturating_sub(1);
        let start = stop.saturating_sub(RESUME_WARMUP_FRAMES).min(by_time);
        let mut second = HoverDetector::new(W, H);
        feed(&mut second, &frames[start..=stop]);
        if !second.resume_from(&saved) {
            return None;
        }
        feed(&mut second, &frames[stop + 1..]);
        Some(second.finish())
    }

    /// The same, but the second run sees other frames until the ring's worth
    /// before the saved position, as after a seek the decoder took a while to
    /// settle from.
    fn resumed_after_other_frames(
        frames: &[Scripted],
        other: &[Scripted],
        stop: usize,
    ) -> Option<Vec<f64>> {
        let mut first = HoverDetector::new(W, H);
        feed(&mut first, &frames[..=stop]);
        let saved = first.state();

        let ring_start = stop.checked_sub(RING_FRAMES)?;
        let mut second = HoverDetector::new(W, H);
        for (back, (_, luma, pointer, busy)) in other.iter().rev().enumerate() {
            let time_ms = frames[ring_start].0 - 16.0 * (back + 1) as f64;
            second.push(time_ms, luma.clone(), *pointer, *busy);
        }
        feed(&mut second, &frames[ring_start..=stop]);
        if !second.resume_from(&saved) {
            return None;
        }
        feed(&mut second, &frames[stop + 1..]);
        Some(second.finish())
    }

    #[test]
    fn a_resumed_detector_ends_with_the_uninterrupted_result() {
        let mut found = Vec::new();
        for seed in [3, 17, 2026] {
            let frames = scripted_screen(seed, 260);
            let other = scripted_screen(seed + 100, 24);
            let mut whole = HoverDetector::new(W, H);
            feed(&mut whole, &frames);
            let expected = whole.finish();
            found.push(expected.len());
            for stop in 0..frames.len() - 1 {
                match interrupted_then_resumed(&frames, stop) {
                    Some(resumed) => {
                        assert_eq!(resumed, expected, "seed {seed}, stopped after frame {stop}")
                    }
                    None => assert!(
                        stop < RING_FRAMES,
                        "seed {seed}: nothing to resume after frame {stop}"
                    ),
                }
                match resumed_after_other_frames(&frames, &other, stop) {
                    Some(resumed) => assert_eq!(
                        resumed, expected,
                        "seed {seed}, other frames before the ring, stopped after frame {stop}"
                    ),
                    None => assert!(
                        stop < RING_FRAMES,
                        "seed {seed}: nothing to resume after frame {stop}"
                    ),
                }
            }
        }
        assert!(
            found.iter().sum::<usize>() >= 6,
            "the scripted screens had too few changes to find: {found:?}"
        );
    }

    #[test]
    fn a_detector_on_other_frames_refuses_to_resume() {
        let frames = scripted_screen(5, 120);
        let mut first = HoverDetector::new(W, H);
        feed(&mut first, &frames[..=100]);
        let saved = first.state();

        let mut cold = HoverDetector::new(W, H);
        feed(&mut cold, &frames[90..=100]);
        assert!(!cold.resume_from(&saved));

        let mut elsewhere = HoverDetector::new(W, H);
        feed(&mut elsewhere, &frames[..=99]);
        assert!(!elsewhere.resume_from(&saved));

        let mut same = HoverDetector::new(W, H);
        feed(&mut same, &frames[..=100]);
        let impossible = DetectorState {
            burst: Some(SavedBurst {
                start_back: 2,
                end_back: 3,
                end_bits: 0,
                quiet_before: true,
            }),
            ..saved.clone()
        };
        assert!(!same.resume_from(&impossible));
        assert!(same.resume_from(&saved));
    }

    #[test]
    fn saved_progress_reads_back_exactly() {
        let progress = HoverProgress {
            version: DETECTOR_VERSION,
            display_bytes: u64::MAX,
            cursor_offset_bits: (0.1f64 + 0.2).to_bits(),
            ticks: i64::MAX,
            warmup_ticks: i64::MIN,
            detector: DetectorState {
                ring_hash: u64::MAX - 1,
                changes_bits: [0.1 + 0.2, 1e-7, 123_456.789, f64::MAX]
                    .map(f64::to_bits)
                    .to_vec(),
                last_active_bits: Some(f64::MIN_POSITIVE.to_bits()),
                burst: Some(SavedBurst {
                    start_back: 7,
                    end_back: 2,
                    end_bits: (33.0f64 * 5.0).to_bits(),
                    quiet_before: true,
                }),
            },
        };
        let read: HoverProgress =
            serde_json::from_slice(&serde_json::to_vec(&progress).unwrap()).unwrap();
        assert_eq!(read, progress);
    }

    const RECORDED_FPS: usize = 30;
    const RECORDED_FRAMES: usize = 400;

    /// A flat screen encoded as recordings are, where a control under a still
    /// pointer lights up for a moment five times.
    fn recorded_hovers(dir: &Path) -> (PathBuf, CursorEvents) {
        use cap_enc_ffmpeg::{h264::H264Encoder, mp4::MP4File};

        ffmpeg::init().ok();
        let (width, height) = (320u32, 240u32);
        let info = cap_media_info::VideoInfo::from_raw_ffmpeg(
            cap_media_info::Pixel::NV12,
            width,
            height,
            RECORDED_FPS as u32,
        );
        let mut file = MP4File::init(
            "hover-analysis-test",
            dir.join("display.mp4"),
            false,
            |output| H264Encoder::builder(info).build(output),
            |_| None,
        )
        .unwrap();
        let lit = [60..66, 140..143, 200..206, 290..296, 350..353];
        for index in 0..RECORDED_FRAMES {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
            let stride = frame.stride(0);
            let on = lit.iter().any(|span| span.contains(&index));
            for (y, row) in frame.data_mut(0).chunks_mut(stride).enumerate() {
                for (x, value) in row.iter_mut().enumerate() {
                    *value = if on && (100..140).contains(&y) && (120..200).contains(&x) {
                        60
                    } else {
                        200
                    };
                }
            }
            frame.data_mut(1).fill(128);
            file.queue_video_frame(
                frame,
                std::time::Duration::from_secs_f64(index as f64 / RECORDED_FPS as f64),
            )
            .unwrap();
        }
        file.finish().unwrap();

        let still = |time_ms| cap_project::CursorMoveEvent {
            active_modifiers: Vec::new(),
            cursor_id: "arrow".into(),
            time_ms,
            x: 0.5,
            y: 0.5,
        };
        let cursor = CursorEvents {
            clicks: Vec::new(),
            moves: vec![still(0.0), still(60_000.0)],
        };
        (dir.join("display.mp4"), cursor)
    }

    /// Runs the analysis, cancelling once `stop_after` frames are analysed.
    /// Returns its result and how many frames it analysed.
    fn analysed(
        display: &Path,
        cursor: &CursorEvents,
        stop_after: Option<usize>,
    ) -> (Option<Vec<f64>>, usize) {
        let cancel = AtomicBool::new(false);
        let mut frames = 0;
        let result = analyze(display, cursor, 0.0, &cancel, &|| false, &mut |_| {
            frames += 1;
            if Some(frames) == stop_after {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        (result, frames)
    }

    #[test]
    fn an_interrupted_analysis_ends_with_the_uninterrupted_file() {
        let dir = tempfile::tempdir().unwrap();
        let (display, cursor) = recorded_hovers(dir.path());
        let cache = cache_path(&display).unwrap();
        let progress = progress_path(&display).unwrap();

        let (found, total) = analysed(&display, &cursor, None);
        let found = found.unwrap();
        assert!(found.len() >= 3, "changes found: {found:?}");
        let expected = std::fs::read(&cache).unwrap();
        assert!(!progress.exists());

        // Just before, on and just after each change, and spread between.
        let mut stops: Vec<usize> = found
            .iter()
            .map(|ms| (ms / 1000.0 * RECORDED_FPS as f64).round() as usize)
            .flat_map(|frame| {
                [
                    frame.saturating_sub(1),
                    frame,
                    frame + 1,
                    frame + 2,
                    frame + 5,
                ]
            })
            .chain([1, 30, 49, 97, 180, 250, total - 40])
            .filter(|stop| (1..=total - 40).contains(stop))
            .collect();
        stops.sort_unstable();
        stops.dedup();

        let mut continued = 0;
        for stop in stops {
            std::fs::remove_file(&cache).unwrap();
            let (stopped, _) = analysed(&display, &cursor, Some(stop));
            assert_eq!(stopped, None, "not cancelled after {stop} frames");
            assert!(!cache.exists());
            assert!(progress.exists(), "no progress saved after {stop} frames");

            let (resumed, decoded) = analysed(&display, &cursor, None);
            assert_eq!(
                resumed.as_ref(),
                Some(&found),
                "stopped after {stop} frames"
            );
            assert_eq!(
                std::fs::read(&cache).unwrap(),
                expected,
                "stopped after {stop} frames"
            );
            assert!(!progress.exists());
            continued += usize::from(decoded < total);
        }
        assert!(
            continued > 0,
            "every resume started again from the first frame"
        );
    }

    #[test]
    fn an_analysis_interrupted_twice_ends_with_the_uninterrupted_file() {
        let dir = tempfile::tempdir().unwrap();
        let (display, cursor) = recorded_hovers(dir.path());
        let cache = cache_path(&display).unwrap();
        let (found, _) = analysed(&display, &cursor, None);
        let expected = std::fs::read(&cache).unwrap();
        std::fs::remove_file(&cache).unwrap();

        assert_eq!(analysed(&display, &cursor, Some(150)).0, None);
        // The second run stops while it is still warming up, then after it
        // has passed the saved position.
        assert_eq!(analysed(&display, &cursor, Some(20)).0, None);
        assert_eq!(analysed(&display, &cursor, Some(230)).0, None);
        assert_eq!(analysed(&display, &cursor, None).0, found);
        assert_eq!(std::fs::read(&cache).unwrap(), expected);
    }

    #[test]
    fn closing_while_the_analysis_is_paused_keeps_its_progress() {
        let dir = tempfile::tempdir().unwrap();
        let (display, cursor) = recorded_hovers(dir.path());
        let cache = cache_path(&display).unwrap();
        let (found, _) = analysed(&display, &cursor, None);
        let expected = std::fs::read(&cache).unwrap();
        std::fs::remove_file(&cache).unwrap();

        // Playback or an export pauses the analysis, and the editor closes
        // before it is let go again.
        let cancel = AtomicBool::new(false);
        let frames = std::cell::Cell::new(0);
        let paused = || {
            let pause = frames.get() >= 170;
            if pause {
                cancel.store(true, Ordering::Relaxed);
            }
            pause
        };
        let stopped = analyze(&display, &cursor, 0.0, &cancel, &paused, &mut |_| {
            frames.set(frames.get() + 1)
        })
        .unwrap();
        assert_eq!(stopped, None);
        assert!(progress_path(&display).unwrap().exists());

        assert_eq!(analysed(&display, &cursor, None).0, found);
        assert_eq!(std::fs::read(&cache).unwrap(), expected);
    }

    #[test]
    fn a_pause_that_ends_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (display, cursor) = recorded_hovers(dir.path());
        let cache = cache_path(&display).unwrap();
        let (found, _) = analysed(&display, &cursor, None);
        let expected = std::fs::read(&cache).unwrap();
        std::fs::remove_file(&cache).unwrap();

        // Hover anchors switched off and on again: paused, then let go.
        let cancel = AtomicBool::new(false);
        let frames = std::cell::Cell::new(0);
        let polls = std::cell::Cell::new(0);
        let paused = || {
            let pause = frames.get() >= 170 && polls.get() < 2;
            if pause {
                polls.set(polls.get() + 1);
            }
            pause
        };
        let finished = analyze(&display, &cursor, 0.0, &cancel, &paused, &mut |_| {
            frames.set(frames.get() + 1)
        })
        .unwrap();
        assert_eq!(polls.get(), 2);
        assert_eq!(finished, found);
        assert_eq!(std::fs::read(&cache).unwrap(), expected);
    }

    #[test]
    fn progress_that_does_not_fit_starts_the_analysis_again() {
        let dir = tempfile::tempdir().unwrap();
        let (display, cursor) = recorded_hovers(dir.path());
        let cache = cache_path(&display).unwrap();
        let progress = progress_path(&display).unwrap();
        let (found, total) = analysed(&display, &cursor, None);
        let found = found.unwrap();
        let expected = std::fs::read(&cache).unwrap();
        std::fs::remove_file(&cache).unwrap();

        assert_eq!(analysed(&display, &cursor, Some(250)).0, None);
        let saved = saved_progress(&display, 0.0).unwrap();
        assert_eq!(saved_progress(&display, 16.0), None);

        let unreadable: [(&str, Vec<u8>); 4] = [
            ("damaged", b"{\"version\":".to_vec()),
            (
                "another detector",
                serde_json::to_vec(&HoverProgress {
                    version: DETECTOR_VERSION + 1,
                    ..saved.clone()
                })
                .unwrap(),
            ),
            (
                "another video",
                serde_json::to_vec(&HoverProgress {
                    display_bytes: saved.display_bytes + 1,
                    ..saved.clone()
                })
                .unwrap(),
            ),
            (
                "a warm-up after its own position",
                serde_json::to_vec(&HoverProgress {
                    warmup_ticks: saved.ticks + 1,
                    ..saved.clone()
                })
                .unwrap(),
            ),
        ];
        for (what, bytes) in unreadable {
            std::fs::write(&progress, bytes).unwrap();
            assert_eq!(saved_progress(&display, 0.0), None, "{what}");
            let (again, decoded) = analysed(&display, &cursor, None);
            assert_eq!(again.as_ref(), Some(&found), "{what}");
            assert_eq!(decoded, total, "{what}");
            assert_eq!(std::fs::read(&cache).unwrap(), expected, "{what}");
            assert!(!progress.exists(), "{what}");
            std::fs::remove_file(&cache).unwrap();
        }

        // Readable, but not a state this video's frames lead to: the run
        // notices at the saved position and starts again from the first frame.
        let other_ring = DetectorState {
            ring_hash: saved.detector.ring_hash ^ 1,
            ..saved.detector.clone()
        };
        let mismatched = [
            (
                "another ring",
                HoverProgress {
                    detector: other_ring.clone(),
                    ..saved.clone()
                },
            ),
            (
                "a position between frames",
                HoverProgress {
                    ticks: saved.ticks + 1,
                    ..saved.clone()
                },
            ),
            (
                "another ring and changes that were never found",
                HoverProgress {
                    detector: DetectorState {
                        changes_bits: vec![1f64.to_bits(), 2f64.to_bits()],
                        ..other_ring
                    },
                    ..saved.clone()
                },
            ),
        ];
        for (what, wrong) in mismatched {
            write_progress(&display, &wrong).unwrap();
            let (again, decoded) = analysed(&display, &cursor, None);
            assert_eq!(again.as_ref(), Some(&found), "{what}");
            assert!(decoded > total, "{what}");
            assert_eq!(std::fs::read(&cache).unwrap(), expected, "{what}");
            assert!(!progress.exists(), "{what}");
            std::fs::remove_file(&cache).unwrap();
        }
    }
}
