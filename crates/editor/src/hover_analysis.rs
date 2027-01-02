use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use cap_project::CursorEvents;
use serde::{Deserialize, Serialize};

/// Bump when detection changes so cached results from older detectors are
/// analysed again.
pub const DETECTOR_VERSION: u32 = 2;

const CACHE_FILE: &str = "cursor-hover.json";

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

fn cache_path(display: &Path) -> Option<PathBuf> {
    Some(display.parent()?.join(CACHE_FILE))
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

pub(crate) fn has_pointer_position(cursor: &CursorEvents) -> bool {
    cursor
        .moves
        .iter()
        .any(|m| !m.is_visibility_break() && m.x.is_finite() && m.y.is_finite())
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

/// Every display video the analysis has opened, so tests can prove it never
/// decodes anything for projects that have not asked for it.
#[cfg(test)]
pub(crate) static OPENED_FOR_TEST: std::sync::Mutex<Vec<PathBuf>> =
    std::sync::Mutex::new(Vec::new());

/// `cursor_offset_ms` is added to video timestamps to reach cursor time.
/// Waits while `should_pause` holds (playback, an export). Returns
/// `Ok(None)` when cancelled, without saving anything.
pub fn analyze(
    display: &Path,
    cursor: &CursorEvents,
    cursor_offset_ms: f64,
    cancel: &AtomicBool,
    should_pause: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(f32),
) -> Result<Option<Vec<f64>>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    if !has_pointer_position(cursor) && display_bytes(display).is_some() {
        // A missing cursor file can be temporary. The cache key only covers the video.
        progress(1.0);
        return Ok(Some(Vec::new()));
    }

    #[cfg(test)]
    OPENED_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(display.to_path_buf());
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
    if decoder.format() == ffmpeg::format::Pixel::None {
        return Err("video has no known pixel format".to_string());
    }

    let width = ((decoder.width() / 2).clamp(320, 720) / 2) * 2;
    let height = ((u64::from(decoder.height()) * u64::from(width) / u64::from(decoder.width()))
        .max(2) as u32
        / 2)
        * 2;
    let mut scaler = ffmpeg::software::scaling::context::Context::get(
        decoder.format(),
        decoder.width(),
        decoder.height(),
        ffmpeg::format::Pixel::GRAY8,
        width,
        height,
        ffmpeg::software::scaling::flag::Flags::AREA,
    )
    .map_err(|e| format!("create scaler: {e}"))?;

    let pointer = PointerTrack::new(cursor);
    let mut detector = HoverDetector::new(width as usize, height as usize);
    let mut decoded = ffmpeg::frame::Video::empty();
    let mut gray = ffmpeg::frame::Video::empty();
    let mut drain = |decoder: &mut ffmpeg::decoder::Video,
                     detector: &mut HoverDetector|
     -> Result<(), String> {
        while decoder.receive_frame(&mut decoded).is_ok() {
            scaler
                .run(&decoded, &mut gray)
                .map_err(|e| format!("scale frame: {e}"))?;
            let ticks = decoded.timestamp().or_else(|| decoded.pts()).unwrap_or(0);
            let video_secs = ticks as f64 * seconds_per_tick;
            let time_ms = video_secs * 1000.0 + cursor_offset_ms;
            let stride = gray.stride(0);
            let mut luma = detector.take_luma_buffer();
            let row_bytes = width as usize;
            let row_count = height as usize;
            if stride == row_bytes {
                luma.extend_from_slice(&gray.data(0)[..row_bytes * row_count]);
            } else {
                for row in gray.data(0).chunks(stride).take(row_count) {
                    luma.extend_from_slice(&row[..row_bytes]);
                }
            }
            let position = pointer.position(time_ms).and_then(|(x, y)| {
                let (px, py) = (x * f64::from(width), y * f64::from(height));
                (px >= 0.0 && py >= 0.0 && px < f64::from(width) && py < f64::from(height))
                    .then_some((px as usize, py as usize))
            });
            detector.push(time_ms, luma, position, pointer.busy(time_ms));
            progress((video_secs / duration_secs).clamp(0.0, 1.0) as f32);
        }
        Ok(())
    };

    for (packet_stream, packet) in input.packets() {
        while should_pause() && !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(PAUSE_POLL);
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        if packet_stream.index() != stream_index {
            continue;
        }
        decoder
            .send_packet(&packet)
            .map_err(|e| format!("send packet: {e}"))?;
        drain(&mut decoder, &mut detector)?;
    }
    decoder.send_eof().map_err(|e| format!("send eof: {e}"))?;
    drain(&mut decoder, &mut detector)?;

    let changes = detector.finish();
    write_cache(display, &changes)?;
    Ok(Some(changes))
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
    moves: Vec<(f64, Option<(f64, f64)>)>,
    clicks: Vec<f64>,
    held: Vec<(f64, f64)>,
}

/// Clicks and drags already anchor the cursor, and their own feedback
/// (pressed buttons, selections, drawing) would read as hover changes.
const CLICK_GUARD_MS: f64 = 150.0;
const IDLE_GAP_MS: f64 = 66.0;

impl PointerTrack {
    fn new(cursor: &CursorEvents) -> Self {
        let mut moves: Vec<_> = cursor
            .moves
            .iter()
            .map(|m| (m.time_ms, (!m.is_visibility_break()).then_some((m.x, m.y))))
            .collect();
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
        let (start, point) = *moves.get(next.saturating_sub(1))?;
        let (x, y) = point?;
        if next > 0
            && let Some((end, Some((nx, ny)))) = moves.get(next).copied()
            && end - start <= IDLE_GAP_MS
        {
            let u = (time_ms - start) / (end - start).max(1e-9);
            return Some((x + (nx - x) * u, y + (ny - y) * u));
        }
        Some((x, y))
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
    spare_luma: Option<Vec<u8>>,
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
            spare_luma: None,
            first_index: 0,
            burst: None,
            last_active_ms: None,
            changes: Vec::new(),
        }
    }

    fn take_luma_buffer(&mut self) -> Vec<u8> {
        let len = self.width * self.height;
        let mut buf = self
            .spare_luma
            .take()
            .unwrap_or_else(|| Vec::with_capacity(len));
        buf.clear();
        buf.reserve(len);
        buf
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
        };
        if let Some(previous) = self.frames.back() {
            let activity = match (frame.pointer, previous.pointer) {
                (Some(a), Some(b)) if a == b => {
                    self.changed_fraction(&previous.luma, &frame.luma, a.0, a.1)
                }
                (Some(a), Some(b)) => self
                    .changed_fraction(&previous.luma, &frame.luma, a.0, a.1)
                    .max(self.changed_fraction(&previous.luma, &frame.luma, b.0, b.1)),
                (Some(p), None) | (None, Some(p)) => {
                    self.changed_fraction(&previous.luma, &frame.luma, p.0, p.1)
                }
                (None, None) => 0.0,
            };
            frame.active = activity >= ACTIVE_FRACTION;
        }

        let index = self.first_index + self.frames.len();
        if self.frames.len() == RING_FRAMES {
            if let Some(evicted) = self.frames.pop_front() {
                self.spare_luma = Some(evicted.luma);
            }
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
        let Some((cx, cy)) = first.pointer.or(before.pointer) else {
            return;
        };
        let in_burst = start..=end;
        if in_burst
            .clone()
            .any(|i| self.frame(i).is_none_or(|f| f.busy))
        {
            return;
        }
        if in_burst.clone().any(|i| {
            let (Some(prev), Some(curr)) = (self.frame(i - 1), self.frame(i)) else {
                return true;
            };
            global_fraction_exceeds(&prev.luma, &curr.luma, GLOBAL_LIMIT)
        }) {
            return;
        }
        let second_probe = match (first.pointer, before.pointer) {
            (Some(a), Some(b)) if a != b => Some(b),
            _ => None,
        };
        let has_net_change = (start..=after).filter_map(|i| self.frame(i)).any(|frame| {
            self.changed_fraction(&before.luma, &frame.luma, cx, cy) >= NET_CHANGE_FRACTION
                || second_probe.is_some_and(|(x, y)| {
                    self.changed_fraction(&before.luma, &frame.luma, x, y) >= NET_CHANGE_FRACTION
                })
        });
        if !has_net_change {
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

    fn shifted_span(
        &self,
        bounds: (usize, usize, usize, usize),
        dx: i32,
        dy: i32,
    ) -> Option<RectSpan> {
        let (x0, x1, y0, y1) = bounds;
        let (w, h) = (self.width as i32, self.height as i32);
        let y_start = (y0 as i32).max(-dy);
        let y_end = (y1 as i32).min(h - 1 - dy);
        let x_start = (x0 as i32).max(-dx);
        let x_end = (x1 as i32).min(w - 1 - dx);
        if y_start > y_end || x_start > x_end {
            return None;
        }
        Some(RectSpan {
            stride: self.width,
            a_start: ((y_start + dy) as usize) * self.width + ((x_start + dx) as usize),
            b_start: (y_start as usize) * self.width + (x_start as usize),
            row_len: (x_end - x_start + 1) as usize,
            num_rows: (y_end - y_start + 1) as usize,
        })
    }

    fn changed_fraction(&self, a: &[u8], b: &[u8], cx: usize, cy: usize) -> f32 {
        let (x0, x1, y0, y1) = self.probe_bounds(cx, cy);
        let start = y0 * self.width + x0;
        let span = RectSpan {
            stride: self.width,
            a_start: start,
            b_start: start,
            row_len: x1 - x0 + 1,
            num_rows: y1 - y0 + 1,
        };
        let total = (span.row_len * span.num_rows) as u32;
        let changed = {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: `avx2` support was verified above; `count_changed_rect_avx2` slices within `a` and `b`.
                unsafe { count_changed_rect_avx2(a, b, span) }
            } else {
                count_changed_rect_scalar(a, b, span)
            }
            #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
            {
                count_changed_rect_scalar(a, b, span)
            }
        };
        changed as f32 / total.max(1) as f32
    }

    fn mean_difference(&self, a: &[u8], b: &[u8], cx: usize, cy: usize, dx: i32, dy: i32) -> f32 {
        let Some(span) = self.shifted_span(self.probe_bounds(cx, cy), dx, dy) else {
            return f32::INFINITY;
        };
        let count = (span.row_len * span.num_rows) as u64;
        let sum = {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: `avx2` support was verified above; `rect_sad_avx2` slices within `a` and `b`.
                unsafe { rect_sad_avx2(a, b, span) }
            } else {
                rect_sad_scalar(a, b, span)
            }
            #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
            {
                rect_sad_scalar(a, b, span)
            }
        };
        sum as f32 / count as f32
    }

    fn mean_difference_below(
        &self,
        a: &[u8],
        b: &[u8],
        bounds: (usize, usize, usize, usize),
        shift: (i32, i32),
        threshold: f32,
    ) -> bool {
        let Some(span) = self.shifted_span(bounds, shift.0, shift.1) else {
            return false;
        };
        let count = (span.row_len * span.num_rows) as u64;
        let raw_limit = (f64::from(threshold) * count as f64).ceil();
        if raw_limit <= 0.0 {
            return false;
        }
        let mut limit_sum = raw_limit as u64;
        while (limit_sum as f32 / count as f32) < threshold {
            limit_sum += 1;
        }
        let sum = {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: `avx2` support was verified above; `rect_sad_below_avx2` slices within `a` and `b`.
                unsafe { rect_sad_below_avx2(a, b, span, limit_sum) }
            } else {
                rect_sad_below_scalar(a, b, span, limit_sum)
            }
            #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
            {
                rect_sad_below_scalar(a, b, span, limit_sum)
            }
        };
        sum.is_some_and(|total| (total as f32 / count as f32) < threshold)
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
        let threshold = base * SCROLL_RATIO;
        let bounds = self.probe_bounds(cx, cy);

        for shift in (1..=self.max_shift).filter(|s| *s <= 8 || s % 2 == 0) {
            for (dx, dy) in [(0, shift), (0, -shift), (shift, 0), (-shift, 0)] {
                if self.mean_difference_below(&a.luma, &b.luma, bounds, (dx, dy), threshold) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone, Copy)]
struct RectSpan {
    stride: usize,
    a_start: usize,
    b_start: usize,
    row_len: usize,
    num_rows: usize,
}

#[inline]
fn row_sad_scalar(a: &[u8], b: &[u8]) -> u64 {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| u64::from(x.abs_diff(y)))
        .sum()
}

#[inline]
fn count_changed_row_scalar(a: &[u8], b: &[u8]) -> u32 {
    a.iter()
        .zip(b)
        .filter(|&(&x, &y)| x.abs_diff(y) > PIXEL_THRESHOLD)
        .count() as u32
}

fn rect_sad_scalar(a: &[u8], b: &[u8], span: RectSpan) -> u64 {
    let mut sum = 0u64;
    for row in 0..span.num_rows {
        let a_off = span.a_start + row * span.stride;
        let b_off = span.b_start + row * span.stride;
        sum += row_sad_scalar(
            &a[a_off..a_off + span.row_len],
            &b[b_off..b_off + span.row_len],
        );
    }
    sum
}

fn rect_sad_below_scalar(a: &[u8], b: &[u8], span: RectSpan, limit_sum: u64) -> Option<u64> {
    let mut sum = 0u64;
    for row in 0..span.num_rows {
        let a_off = span.a_start + row * span.stride;
        let b_off = span.b_start + row * span.stride;
        sum += row_sad_scalar(
            &a[a_off..a_off + span.row_len],
            &b[b_off..b_off + span.row_len],
        );
        if sum >= limit_sum {
            return None;
        }
    }
    Some(sum)
}

fn count_changed_rect_scalar(a: &[u8], b: &[u8], span: RectSpan) -> u32 {
    let mut changed = 0u32;
    for row in 0..span.num_rows {
        let off = span.a_start + row * span.stride;
        changed +=
            count_changed_row_scalar(&a[off..off + span.row_len], &b[off..off + span.row_len]);
    }
    changed
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
unsafe fn row_sad_avx2(a: &[u8], b: &[u8]) -> u64 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::{
        __m256i, _mm256_add_epi64, _mm256_loadu_si256, _mm256_sad_epu8, _mm256_setzero_si256,
        _mm256_storeu_si256,
    };
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::{
        __m256i, _mm256_add_epi64, _mm256_loadu_si256, _mm256_sad_epu8, _mm256_setzero_si256,
        _mm256_storeu_si256,
    };

    let len = a.len().min(b.len());
    let mut i = 0usize;
    let mut acc = _mm256_setzero_si256();
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    while i + 32 <= len {
        // SAFETY: `i + 32 <= len` guarantees 32 readable bytes from both `pa` and `pb`.
        let va = unsafe { _mm256_loadu_si256(pa.add(i) as *const __m256i) };
        let vb = unsafe { _mm256_loadu_si256(pb.add(i) as *const __m256i) };
        acc = _mm256_add_epi64(acc, _mm256_sad_epu8(va, vb));
        i += 32;
    }
    let mut lanes = [0u64; 4];
    // SAFETY: `lanes` is a valid 32-byte array on the stack.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr() as *mut __m256i, acc) };
    let mut sum = lanes[0] + lanes[1] + lanes[2] + lanes[3];
    if i < len {
        sum += row_sad_scalar(&a[i..len], &b[i..len]);
    }
    sum
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
unsafe fn rect_sad_avx2(a: &[u8], b: &[u8], span: RectSpan) -> u64 {
    let mut sum = 0u64;
    for row in 0..span.num_rows {
        let a_off = span.a_start + row * span.stride;
        let b_off = span.b_start + row * span.stride;
        // SAFETY: caller verified `avx2` support; both row slices have length `span.row_len`.
        sum += unsafe {
            row_sad_avx2(
                &a[a_off..a_off + span.row_len],
                &b[b_off..b_off + span.row_len],
            )
        };
    }
    sum
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
unsafe fn rect_sad_below_avx2(a: &[u8], b: &[u8], span: RectSpan, limit_sum: u64) -> Option<u64> {
    let mut sum = 0u64;
    for row in 0..span.num_rows {
        let a_off = span.a_start + row * span.stride;
        let b_off = span.b_start + row * span.stride;
        // SAFETY: caller verified `avx2` support; both row slices have length `span.row_len`.
        sum += unsafe {
            row_sad_avx2(
                &a[a_off..a_off + span.row_len],
                &b[b_off..b_off + span.row_len],
            )
        };
        if sum >= limit_sum {
            return None;
        }
    }
    Some(sum)
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
unsafe fn count_changed_row_avx2(a: &[u8], b: &[u8]) -> u32 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::{
        __m256i, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_setzero_si256, _mm256_subs_epu8,
    };
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::{
        __m256i, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_setzero_si256, _mm256_subs_epu8,
    };

    let len = a.len().min(b.len());
    let mut i = 0usize;
    let mut changed = 0u32;
    let thresh = _mm256_set1_epi8(PIXEL_THRESHOLD as i8);
    let zero = _mm256_setzero_si256();
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    while i + 32 <= len {
        // SAFETY: `i + 32 <= len` guarantees 32 readable bytes from both `pa` and `pb`.
        let va = unsafe { _mm256_loadu_si256(pa.add(i) as *const __m256i) };
        let vb = unsafe { _mm256_loadu_si256(pb.add(i) as *const __m256i) };
        let diff = _mm256_or_si256(_mm256_subs_epu8(va, vb), _mm256_subs_epu8(vb, va));
        let excess = _mm256_subs_epu8(diff, thresh);
        let eq_zero = _mm256_cmpeq_epi8(excess, zero);
        let mask = !(_mm256_movemask_epi8(eq_zero) as u32);
        changed += mask.count_ones();
        i += 32;
    }
    if i < len {
        changed += count_changed_row_scalar(&a[i..len], &b[i..len]);
    }
    changed
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
unsafe fn count_changed_rect_avx2(a: &[u8], b: &[u8], span: RectSpan) -> u32 {
    let mut changed = 0u32;
    for row in 0..span.num_rows {
        let off = span.a_start + row * span.stride;
        // SAFETY: caller verified `avx2` support; both row slices have length `span.row_len`.
        changed += unsafe {
            count_changed_row_avx2(&a[off..off + span.row_len], &b[off..off + span.row_len])
        };
    }
    changed
}

fn global_fraction_exceeds(a: &[u8], b: &[u8], limit: f32) -> bool {
    let len = a.len().min(b.len());
    if len == 0 {
        return 0.0 > limit;
    }
    let total = len.div_ceil(7) as u32;
    let mut max_allowed =
        ((f64::from(limit) * f64::from(total)).floor().max(0.0) as u32).min(total);
    while max_allowed > 0 && (max_allowed as f32 / total as f32) > limit {
        max_allowed -= 1;
    }
    while max_allowed < total && ((max_allowed + 1) as f32 / total as f32) <= limit {
        max_allowed += 1;
    }
    let mut changed = 0u32;
    let mut remaining = total;
    for i in (0..len).step_by(7) {
        changed += u32::from(a[i].abs_diff(b[i]) > PIXEL_THRESHOLD);
        remaining -= 1;
        if changed > max_allowed {
            return true;
        }
        if changed + remaining <= max_allowed {
            return false;
        }
    }
    changed > max_allowed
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

    fn positions(events: &[(f64, f64, f64)]) -> CursorEvents {
        CursorEvents {
            moves: events
                .iter()
                .map(|&(time_ms, x, y)| cap_project::CursorMoveEvent {
                    time_ms,
                    x,
                    y,
                    cursor_id: "primary".into(),
                    active_modifiers: vec![],
                })
                .collect(),
            clicks: vec![],
        }
    }

    #[test]
    fn no_pointer_positions_finishes_without_opening_or_caching_video() {
        let directory = tempfile::tempdir().unwrap();
        let display = directory.path().join("display.mp4");
        std::fs::write(&display, []).unwrap();
        for cursor in [
            CursorEvents::default(),
            clicks(&[(0, true, 10.0), (0, false, 20.0)]),
            positions(&[(0.0, -1.0, -1.0), (100.0, -1.0, -1.0)]),
        ] {
            let mut progress = Vec::new();
            let result = analyze(
                &display,
                &cursor,
                0.0,
                &AtomicBool::new(false),
                &|| panic!("nothing to pause"),
                &mut |p| progress.push(p),
            );
            assert_eq!(result, Ok(Some(Vec::new())));
            assert_eq!(progress, [1.0]);
        }
        assert!(!directory.path().join(CACHE_FILE).exists());
        assert!(!OPENED_FOR_TEST.lock().unwrap().contains(&display));
    }

    #[test]
    fn a_video_without_a_readable_picture_ends_only_the_analysis() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let display = directory.path().join("display.mp4");
        cap_enc_ffmpeg::standin::write_black_standin(
            &display,
            640,
            360,
            30,
            std::time::Duration::from_secs(1),
            &["libx264"],
        )
        .unwrap();
        let cursor = positions(&[(0.0, 0.5, 0.5)]);
        let found = || {
            analyze(
                &display,
                &cursor,
                0.0,
                &AtomicBool::new(false),
                &|| false,
                &mut |_| {},
            )
        };
        assert_eq!(found(), Ok(Some(Vec::new())));

        let mut file = std::fs::read(&display).unwrap();
        let (mut at, mut blanked) = (0, false);
        while at + 8 <= file.len() {
            let size = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            assert!(size >= 8, "box size {size}");
            if &file[at + 4..at + 8] == b"mdat" {
                file[at + 8..at + size].fill(0);
                blanked = true;
            }
            at += size;
        }
        assert!(blanked);
        std::fs::write(&display, file).unwrap();
        assert_eq!(found(), Err("video has no known pixel format".to_string()));
    }

    #[test]
    fn cancellation_takes_precedence_over_empty_analysis() {
        let result = analyze(
            Path::new("missing.mp4"),
            &CursorEvents::default(),
            0.0,
            &AtomicBool::new(true),
            &|| false,
            &mut |_| panic!("cancelled"),
        );
        assert_eq!(result, Ok(None));
    }

    #[test]
    fn stationary_and_reentering_pointers_still_need_analysis() {
        assert!(has_pointer_position(&positions(&[(0.0, 0.5, 0.5)])));
        assert!(has_pointer_position(&positions(&[
            (0.0, -1.0, -1.0),
            (100.0, 0.5, 0.5),
        ])));
        let crossing = positions(&[(0.0, -0.5, 0.5), (40.0, 1.5, 0.5)]);
        assert!(has_pointer_position(&crossing));
        assert_eq!(
            PointerTrack::new(&crossing).position(20.0),
            Some((0.5, 0.5))
        );
    }

    #[test]
    fn invalid_pointer_positions_do_not_start_analysis() {
        let invalid = positions(&[(0.0, f64::NAN, 0.5), (100.0, 0.5, f64::INFINITY)]);
        assert!(!has_pointer_position(&invalid));
    }

    #[test]
    fn cursor_visibility_break_excludes_hover_probes_until_reentry() {
        let track = PointerTrack::new(&positions(&[
            (995.0, 0.999, 0.8),
            (1000.0, -1.0, -1.0),
            (1010.0, 0.1, 0.2),
        ]));
        assert_eq!(track.position(999.0), Some((0.999, 0.8)));
        assert_eq!(track.position(1000.0), None);
        assert_eq!(track.position(1009.0), None);
        assert_eq!(track.position(1010.0), Some((0.1, 0.2)));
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

    #[test]
    fn mean_difference_below_matches_exact_mean_difference() {
        let det = HoverDetector::new(W, H);
        let mut a = vec![0u8; W * H];
        let mut b = vec![0u8; W * H];
        for y in 0..H {
            for x in 0..W {
                a[y * W + x] = ((x * 13 + y * 29) & 0xff) as u8;
                b[y * W + x] = ((x * 7 + y * 31 + 17) & 0xff) as u8;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        let use_avx2 = std::arch::is_x86_feature_detected!("avx2");
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        let use_avx2 = false;

        for (cx, cy) in [(0, 0), (W - 1, H - 1), (W / 2, H / 2), (5, H - 3)] {
            let bounds = det.probe_bounds(cx, cy);
            for (dx, dy) in [
                (0, 0),
                (0, 5),
                (0, -12),
                (9, 0),
                (-18, 0),
                (0, H as i32),
                (W as i32, 0),
            ] {
                let exact = det.mean_difference(&a, &b, cx, cy, dx, dy);
                for threshold in [0.0, 1.0, exact - 1e-4, exact, exact + 1e-4, 255.0] {
                    if !threshold.is_finite() {
                        continue;
                    }
                    let expected = exact < threshold;
                    assert_eq!(
                        det.mean_difference_below(&a, &b, bounds, (dx, dy), threshold),
                        expected,
                        "mismatch at ({cx},{cy}) shift ({dx},{dy}) exact={exact} threshold={threshold}"
                    );
                    if let Some(span) = det.shifted_span(bounds, dx, dy) {
                        let count = (span.row_len * span.num_rows) as u64;
                        let raw_limit = (f64::from(threshold) * count as f64).ceil();
                        if raw_limit > 0.0 {
                            let mut limit_sum = raw_limit as u64;
                            while (limit_sum as f32 / count as f32) < threshold {
                                limit_sum += 1;
                            }
                            let scalar = rect_sad_below_scalar(&a, &b, span, limit_sum)
                                .is_some_and(|s| (s as f32 / count as f32) < threshold);
                            assert_eq!(
                                scalar, expected,
                                "scalar mismatch at ({cx},{cy}) shift ({dx},{dy}) exact={exact} threshold={threshold}"
                            );
                            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
                            if use_avx2 {
                                // SAFETY: `avx2` support was verified above.
                                let avx2 = unsafe { rect_sad_below_avx2(&a, &b, span, limit_sum) }
                                    .is_some_and(|s| (s as f32 / count as f32) < threshold);
                                assert_eq!(
                                    avx2, expected,
                                    "avx2 mismatch at ({cx},{cy}) shift ({dx},{dy}) exact={exact} threshold={threshold}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    #[test]
    fn avx2_kernels_match_scalar_across_lengths_and_thresholds() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        for len in 0..=129 {
            let a: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
            let b: Vec<u8> = (0..len)
                .map(|i| {
                    let base = ((i * 37 + 11) & 0xff) as u8;
                    match i % 5 {
                        0 => base,
                        1 => base.saturating_add(PIXEL_THRESHOLD),
                        2 => base.saturating_add(PIXEL_THRESHOLD + 1),
                        3 => base.saturating_sub(PIXEL_THRESHOLD),
                        _ => base.wrapping_add(127),
                    }
                })
                .collect();
            // SAFETY: `avx2` support was verified at the start of the test.
            let sad_avx2 = unsafe { row_sad_avx2(&a, &b) };
            let changed_avx2 = unsafe { count_changed_row_avx2(&a, &b) };
            assert_eq!(sad_avx2, row_sad_scalar(&a, &b), "sad mismatch len={len}");
            assert_eq!(
                changed_avx2,
                count_changed_row_scalar(&a, &b),
                "changed mismatch len={len}"
            );
        }
    }

    #[test]
    fn recycled_luma_buffer_is_reused_after_ring_fills() {
        let mut det = HoverDetector::new(W, H);
        let mut first_ptr = std::ptr::null();
        for i in 0..RING_FRAMES {
            let mut buf = det.take_luma_buffer();
            buf.resize(W * H, 0);
            if i == 0 {
                first_ptr = buf.as_ptr();
            }
            det.push(i as f64 * 33.0, buf, Some((60, 40)), false);
        }
        assert!(det.spare_luma.is_none());
        let mut extra = det.take_luma_buffer();
        extra.resize(W * H, 0);
        det.push(RING_FRAMES as f64 * 33.0, extra, Some((60, 40)), false);
        assert!(det.spare_luma.is_some());
        let recycled = det.take_luma_buffer();
        assert_eq!(recycled.as_ptr(), first_ptr);
        assert!(recycled.capacity() >= W * H);
        assert!(recycled.is_empty());
        assert!(det.spare_luma.is_none());
    }
}
