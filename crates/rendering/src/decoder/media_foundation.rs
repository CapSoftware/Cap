#![allow(dead_code)]

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tracing::{info, warn};

use super::{
    DecodedFrame, DecoderInitResult, DecoderType, FRAME_CACHE_SIZE, VideoDecoderMessage,
    in_requested_cell, matches_presentation_time, presented_by,
};

const MAX_FRAME_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// Container timescale rounding tolerance when verifying that two consecutive
/// MediaFoundation samples have no missing/dropped frame gap between them (1 ms).
const CONTIGUOUS_TOLERANCE_100NS: i64 = 10_000;

struct DecoderHealthMonitor {
    consecutive_errors: u32,
    total_frames_decoded: u64,
    total_errors: u64,
    last_successful_decode: Instant,
    last_request_time: Instant,
    last_unhealthy_warning: Option<Instant>,
    frame_decode_times: [Duration; 32],
    frame_decode_index: usize,
    slow_frame_count: u32,
}

impl DecoderHealthMonitor {
    fn new() -> Self {
        Self {
            consecutive_errors: 0,
            total_frames_decoded: 0,
            total_errors: 0,
            last_successful_decode: Instant::now(),
            last_request_time: Instant::now(),
            last_unhealthy_warning: None,
            frame_decode_times: [Duration::ZERO; 32],
            frame_decode_index: 0,
            slow_frame_count: 0,
        }
    }

    fn record_request(&mut self) {
        self.last_request_time = Instant::now();
    }

    fn record_success(&mut self, decode_time: Duration) {
        self.consecutive_errors = 0;
        self.total_frames_decoded += 1;
        self.last_successful_decode = Instant::now();

        self.frame_decode_times[self.frame_decode_index] = decode_time;
        self.frame_decode_index = (self.frame_decode_index + 1) % 32;

        const SLOW_FRAME_THRESHOLD: Duration = Duration::from_millis(100);
        if decode_time > SLOW_FRAME_THRESHOLD {
            self.slow_frame_count += 1;
        }
    }

    fn record_error(&mut self) {
        self.consecutive_errors += 1;
        self.total_errors += 1;
    }

    fn is_healthy(&self) -> bool {
        const MAX_CONSECUTIVE_ERRORS: u32 = 10;
        const MAX_TIME_SINCE_SUCCESS: Duration = Duration::from_secs(5);

        if self.consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
            return false;
        }

        let idle_duration = self.last_request_time.elapsed();
        if idle_duration > Duration::from_secs(2) {
            return true;
        }

        self.last_successful_decode.elapsed() < MAX_TIME_SINCE_SUCCESS
    }

    fn should_warn_unhealthy(&mut self) -> bool {
        if self.is_healthy() {
            return false;
        }

        let should_warn = self
            .last_unhealthy_warning
            .is_none_or(|last| last.elapsed() > Duration::from_secs(5));

        if should_warn {
            self.last_unhealthy_warning = Some(Instant::now());
        }

        should_warn
    }

    #[allow(dead_code)]
    fn average_decode_time(&self) -> Duration {
        let sum: Duration = self.frame_decode_times.iter().sum();
        sum / 32
    }

    #[allow(dead_code)]
    fn get_health_summary(&self) -> (u64, u64, u32) {
        (
            self.total_frames_decoded,
            self.total_errors,
            self.slow_frame_count,
        )
    }
}

pub struct MFDecoder;

impl MFDecoder {
    pub fn spawn(
        name: &'static str,
        path: PathBuf,
        fps: u32,
        rx: mpsc::Receiver<VideoDecoderMessage>,
        ready_tx: oneshot::Sender<Result<DecoderInitResult, String>>,
    ) -> Result<(), String> {
        std::thread::spawn(move || {
            let (matrix, chroma_is_420) = super::probe_yuv_layout(&path);
            // Media Foundation hands back NV12, so a source with fuller chroma
            // (an import that kept a 4:4:4 stream) goes to the FFmpeg decoder.
            if chroma_is_420 == Some(false) {
                let _ = ready_tx.send(Err("Source chroma is not 4:2:0".to_string()));
                return;
            }
            let mut decoder = match cap_video_decode::MediaFoundationDecoder::new(&path) {
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
                Ok(v) => {
                    let width = v.width();
                    let height = v.height();
                    let caps = v.capabilities();

                    let exceeds_hw_limits = width > caps.max_width || height > caps.max_height;

                    if exceeds_hw_limits {
                        warn!(
                            "Video '{}' dimensions {}x{} exceed hardware decoder limits ({}x{})",
                            name, width, height, caps.max_width, caps.max_height
                        );
                        let _ = ready_tx.send(Err(format!(
                            "Video dimensions {}x{} exceed hardware decoder limits {}x{}",
                            width, height, caps.max_width, caps.max_height
                        )));
                        return;
                    }

                    info!(
                        "MediaFoundation decoder created for '{}': {}x{} @ {:?}fps (hw max: {}x{})",
                        name,
                        width,
                        height,
                        v.frame_rate(),
                        caps.max_width,
                        caps.max_height
                    );
                    v
                }
            };

            let video_width = decoder.width();
            let video_height = decoder.height();

            let mut health = DecoderHealthMonitor::new();

            let init_result = DecoderInitResult {
                width: video_width,
                height: video_height,
                decoder_type: DecoderType::MediaFoundation,
            };
            let _ = ready_tx.send(Ok(init_result));

            let pixel_count = (video_width as u64) * (video_height as u64);
            let readahead_frames = if pixel_count > 4_000_000 {
                8
            } else if pixel_count > 2_000_000 {
                15
            } else {
                30
            };
            let mut requests = FrameRequests::<
                cap_video_decode::NV12Sample,
                oneshot::Sender<DecodedFrame>,
            >::new(readahead_frames);
            let mut clips = MfClipSamples::<cap_video_decode::NV12Sample>::new();
            let make_nv12_frame = |sample: cap_video_decode::NV12Sample| {
                let data = sample.data;
                DecodedFrame::new_nv12_with_arc(
                    data.data,
                    video_width,
                    video_height,
                    data.y_stride,
                    data.uv_stride,
                )
                .with_matrix(matrix)
                .with_presentation_secs(sample.pts as f64 / 10_000_000.0)
                .with_sample_duration(sample.duration_100ns as f64 / 10_000_000.0)
            };
            let make_black_frame = || {
                DecodedFrame::new(
                    vec![0u8; (video_width * video_height * 4) as usize],
                    video_width,
                    video_height,
                )
            };
            let answer = |sender: oneshot::Sender<DecodedFrame>,
                          frame: Option<cap_video_decode::NV12Sample>| {
                let _ = sender.send(frame.map_or_else(make_black_frame, make_nv12_frame));
            };

            loop {
                loop {
                    let message = match requests.next_step() {
                        Step::Wait => rx.recv().ok(),
                        _ => match rx.try_recv() {
                            Err(mpsc::TryRecvError::Empty) => break,
                            message => message.ok(),
                        },
                    };
                    // Each request borrows a decoder handle, which owns the sender, so once the
                    // channel is gone nobody is waiting for an answer.
                    let Some(message) = message else {
                        return;
                    };
                    let VideoDecoderMessage::GetFrame(time, request, sender) = message;
                    if sender.is_closed() {
                        continue;
                    }

                    if let Some(end) = request.exact.as_ref().and_then(|exact| exact.clip_end) {
                        if !clips.active {
                            requests.reset_position();
                            for retired in requests.take_retired() {
                                decoder.recycle_nv12_buffer(retired.data.data);
                            }
                        }

                        health.record_request();
                        let mut source = LiveClipSource {
                            decoder: &mut decoder,
                            health: &mut health,
                        };
                        let clip_answer = clips.read(time, end, fps, &mut source);
                        let frame = match clip_answer {
                            Some(ans) => {
                                let mut frame = make_nv12_frame(ans.sample);
                                if ans.verified_start {
                                    frame = frame.with_verified_start();
                                }
                                if ans.verified_clip {
                                    frame = frame.with_verified_clip();
                                }
                                frame
                            }
                            None => make_black_frame(),
                        };
                        let _ = sender.send(frame);
                        continue;
                    }

                    if clips.leave(&mut LiveClipSource {
                        decoder: &mut decoder,
                        health: &mut health,
                    }) {
                        requests.reset_position();
                    }

                    let frame = super::request_frame(time, fps);
                    match requests.request(frame, sender) {
                        Some((sender, cached)) => answer(sender, cached),
                        None => {
                            health.record_request();
                            if health.should_warn_unhealthy() {
                                warn!(
                                    name = name,
                                    consecutive_errors = health.consecutive_errors,
                                    total_decoded = health.total_frames_decoded,
                                    "MediaFoundation decoder unhealthy, performance may degrade"
                                );
                            }
                        }
                    }
                }
                requests.waiting.retain(|(_, sender)| !sender.is_closed());

                if clips.active && !matches!(requests.next_step(), Step::Wait) {
                    clips.leave(&mut LiveClipSource {
                        decoder: &mut decoder,
                        health: &mut health,
                    });
                    requests.reset_position();
                }

                let answers = match requests.next_step() {
                    Step::Wait => Vec::new(),
                    Step::Seek(frame) => match decoder.seek(frame_to_100ns(frame, fps)) {
                        Ok(()) => {
                            requests.seeked(frame);
                            for retired in requests.take_retired() {
                                decoder.recycle_nv12_buffer(retired.data.data);
                            }
                            Vec::new()
                        }
                        Err(e) => {
                            warn!("MediaFoundation seek failed: {e}");
                            requests.stopped()
                        }
                    },
                    Step::Decode => {
                        let decode_start = Instant::now();
                        match decoder.read_nv12() {
                            Ok(Some(sample)) => {
                                health.record_success(decode_start.elapsed());
                                let bytes = sample.data.data.len();
                                let answers = requests.decoded(
                                    pts_100ns_to_frame(sample.pts, fps),
                                    sample,
                                    bytes,
                                );
                                for retired in requests.take_retired() {
                                    decoder.recycle_nv12_buffer(retired.data.data);
                                }
                                answers
                            }
                            Ok(None) => requests.stopped(),
                            Err(e) => {
                                health.record_error();
                                warn!(
                                    consecutive_errors = health.consecutive_errors,
                                    "MediaFoundation read error: {e}"
                                );
                                requests.stopped()
                            }
                        }
                    }
                };
                for (sender, cached) in answers {
                    answer(sender, cached);
                }
            }
        });

        Ok(())
    }
}

fn frame_to_100ns(frame: u32, fps: u32) -> i64 {
    ((frame as i64) * 10_000_000) / (fps as i64)
}

// Rounds like the FFmpeg decoder's `pts_to_frame`: sample times are 100 ns
// ticks, so 1/30 s is stored as 333_333 and truncating it lands on frame 0,
// colliding with the real frame 0 and losing one of them from the cache.
fn pts_100ns_to_frame(pts_100ns: i64, fps: u32) -> u32 {
    super::pts_to_frame(pts_100ns, ::ffmpeg::Rational::new(1, 10_000_000), fps)
}

enum Step {
    Seek(u32),
    Decode,
    Wait,
}

type Answer<T, R> = (R, Option<T>);

// The decoder thread's request policy, kept apart from Media Foundation so tests can drive
// it. A request is answered with the newest sample at or below its frame once the decoder
// has moved past that frame: a VFR stream can still have a later sample rounding to the same
// frame (which replaces it), so answering earlier would make the choice depend on request
// timing. Once the decoder is past a frame the stream has no sample for, the one before it is
// the hold the video really shows.
struct FrameRequests<T, R> {
    // Every sample since the last seek minus the oldest evicted, so the newest entry at or
    // below a frame is the stream's newest sample there.
    cache: BTreeMap<u32, (T, usize)>,
    cache_bytes: usize,
    retired: Vec<T>,
    waiting: Vec<(u32, R)>,
    seeked_to: Option<u32>,
    readahead_frames: u32,
    latest_request: Option<u32>,
}

impl<T: Clone, R> FrameRequests<T, R> {
    fn new(readahead_frames: u32) -> Self {
        Self {
            cache: BTreeMap::new(),
            cache_bytes: 0,
            retired: Vec::new(),
            waiting: Vec::new(),
            seeked_to: None,
            readahead_frames,
            latest_request: None,
        }
    }

    fn newest(&self) -> Option<u32> {
        self.cache.last_key_value().map(|(&frame, _)| frame)
    }

    fn newest_at(&self, frame: u32) -> Option<&T> {
        self.cache
            .range(..=frame)
            .next_back()
            .map(|(_, (sample, _))| sample)
    }

    // A seek lands on the keyframe before its target, which can be any distance below it.
    fn position(&self) -> Option<u32> {
        self.newest().max(self.seeked_to)
    }

    fn request(&mut self, frame: u32, reply: R) -> Option<Answer<T, R>> {
        self.latest_request = Some(frame);
        if self.newest().is_some_and(|newest| newest > frame)
            && let Some(sample) = self.newest_at(frame)
        {
            return Some((reply, Some(sample.clone())));
        }
        self.waiting.push((frame, reply));
        None
    }

    // The lowest waiting frame goes first, so each request gets its own sample instead of
    // whatever a seek for a later one lands on. Decoding forward only reaches frames from the
    // newest sample on, so one below it seeks back.
    fn next_step(&self) -> Step {
        let Some(target) = self.waiting.iter().map(|(frame, _)| *frame).min() else {
            return if self.wants_readahead() {
                Step::Decode
            } else {
                Step::Wait
            };
        };
        let reachable = self
            .newest()
            .or(self.seeked_to)
            .zip(self.position())
            .is_some_and(|(from, position)| {
                (from..=position.saturating_add(FRAME_CACHE_SIZE as u32)).contains(&target)
            });
        if reachable {
            Step::Decode
        } else {
            Step::Seek(target)
        }
    }

    // Readahead stops before the next sample would evict the one answering the latest
    // request: with frames too big for the cache budget, that would send every request back
    // to a seek.
    fn wants_readahead(&self) -> bool {
        let (Some(position), Some(latest)) = (self.position(), self.latest_request) else {
            return false;
        };
        let full = self.cache.last_key_value().is_some_and(|(_, (_, bytes))| {
            self.cache.len() >= FRAME_CACHE_SIZE || self.cache_bytes + bytes > MAX_FRAME_CACHE_BYTES
        });
        let evicts_shown = full && self.cache.range(..=latest).nth(1).is_none();
        position < latest.saturating_add(self.readahead_frames) && !evicts_shown
    }

    fn clear_cache(&mut self) {
        self.retired.extend(
            std::mem::take(&mut self.cache)
                .into_values()
                .map(|(sample, _)| sample),
        );
        self.cache_bytes = 0;
    }

    fn seeked(&mut self, frame: u32) {
        self.clear_cache();
        self.seeked_to = Some(frame);
    }

    fn take_retired(&mut self) -> Vec<T> {
        std::mem::take(&mut self.retired)
    }

    fn reset_position(&mut self) {
        self.clear_cache();
        self.seeked_to = None;
        self.latest_request = None;
    }

    // A waiting frame the decoder jumped past has no sample at or below it since the seek, so
    // it gets the first one after.
    fn decoded(&mut self, frame: u32, sample: T, bytes: usize) -> Vec<Answer<T, R>> {
        let (passed, waiting): (Vec<_>, _) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(requested, _)| *requested < frame);
        self.waiting = waiting;
        let answers = passed
            .into_iter()
            .map(|(requested, reply)| {
                let held = self.newest_at(requested).unwrap_or(&sample);
                (reply, Some(held.clone()))
            })
            .collect();

        if let Some((replaced, bytes)) = self.cache.remove(&frame) {
            self.retired.push(replaced);
            self.cache_bytes -= bytes;
        }
        while !self.cache.is_empty()
            && (self.cache.len() >= FRAME_CACHE_SIZE
                || self.cache_bytes + bytes > MAX_FRAME_CACHE_BYTES)
        {
            if let Some((_, (evicted, bytes))) = self.cache.pop_first() {
                self.retired.push(evicted);
                self.cache_bytes -= bytes;
            }
        }
        self.cache.insert(frame, (sample, bytes));
        self.cache_bytes += bytes;
        answers
    }

    // No sample came (end of stream or a read error), so nothing reads again until the next
    // request.
    fn stopped(&mut self) -> Vec<Answer<T, R>> {
        self.latest_request = None;
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(frame, reply)| {
                let nearest = self.newest_at(frame).or_else(|| {
                    self.cache
                        .range(frame..)
                        .next()
                        .map(|(_, (sample, _))| sample)
                });
                (reply, nearest.cloned())
            })
            .collect()
    }
}

trait ClipSource<T> {
    fn seek(&mut self, target_100ns: i64) -> Result<(), String>;
    fn read_next(&mut self) -> Result<Option<(i64, i64, usize, T)>, String>;
    fn recycle(&mut self, sample: T);
}

struct LiveClipSource<'a> {
    decoder: &'a mut cap_video_decode::MediaFoundationDecoder,
    health: &'a mut DecoderHealthMonitor,
}

impl ClipSource<cap_video_decode::NV12Sample> for LiveClipSource<'_> {
    fn seek(&mut self, target_100ns: i64) -> Result<(), String> {
        self.decoder.seek(target_100ns)
    }

    fn read_next(
        &mut self,
    ) -> Result<Option<(i64, i64, usize, cap_video_decode::NV12Sample)>, String> {
        let decode_start = Instant::now();
        match self.decoder.read_nv12() {
            Ok(Some(sample)) => {
                self.health.record_success(decode_start.elapsed());
                let pts = sample.pts;
                let dur = sample.duration_100ns;
                let bytes = sample.data.data.len();
                Ok(Some((pts, dur, bytes, sample)))
            }
            Ok(None) => Ok(None),
            Err(e) => {
                self.health.record_error();
                warn!(
                    consecutive_errors = self.health.consecutive_errors,
                    "MediaFoundation clip read error: {e}"
                );
                Err(e)
            }
        }
    }

    fn recycle(&mut self, sample: cap_video_decode::NV12Sample) {
        self.decoder.recycle_nv12_buffer(sample.data.data);
    }
}

struct ClipSample<T> {
    pts_100ns: i64,
    duration_100ns: i64,
    secs: f64,
    verified_start: bool,
    contiguous_from_prev: bool,
    bytes: usize,
    sample: T,
}

struct ClipAnswer<T> {
    sample: T,
    verified_clip: bool,
    verified_start: bool,
}

/// Presentation-order sample buffer for `FrameDeadline::Clip` requests on
/// MediaFoundation. Mirrors `ffmpeg::presentation::ClipSamples` so exports and
/// exact previews select the same frame without falling through to a second
/// software FFmpeg decode on every frame, while leaving `verified_clip` false
/// whenever a non-contiguous timestamp gap, premature EOF hold, or read error
/// requires FFmpeg verification.
struct MfClipSamples<T> {
    frames: VecDeque<ClipSample<T>>,
    opening_secs: Option<f64>,
    at_start: bool,
    eof: bool,
    active: bool,
    needs_seek: bool,
    saw_error: bool,
}

impl<T: Clone> MfClipSamples<T> {
    fn new() -> Self {
        Self {
            frames: VecDeque::new(),
            opening_secs: None,
            at_start: true,
            eof: false,
            active: false,
            needs_seek: false,
            saw_error: false,
        }
    }
    fn leave(&mut self, source: &mut impl ClipSource<T>) -> bool {
        self.begin_seek(source);
        std::mem::take(&mut self.active)
    }

    fn begin_seek(&mut self, source: &mut impl ClipSource<T>) {
        for entry in self.frames.drain(..) {
            source.recycle(entry.sample);
        }
        self.at_start = false;
        self.eof = false;
        self.saw_error = false;
        self.needs_seek = true;
    }

    fn includes(secs: f64, time: f32, end: f64, fps: u32) -> bool {
        secs < end && presented_by(secs, time, fps)
    }

    fn read(
        &mut self,
        time: f32,
        end: f64,
        fps: u32,
        source: &mut impl ClipSource<T>,
    ) -> Option<ClipAnswer<T>> {
        self.active = true;
        let seek_time = time.min(end as f32).max(0.0);
        let far_from_start = self.frames.is_empty()
            && self.at_start
            && fps > 0
            && f64::from(seek_time) * f64::from(fps) > FRAME_CACHE_SIZE as f64;
        let below_window = !self.at_start
            && self
                .frames
                .front()
                .is_some_and(|sample| !Self::includes(sample.secs, time, end, fps));
        let far_ahead = !self.eof
            && fps > 0
            && self.frames.back().is_some_and(|sample| {
                (f64::from(seek_time) - sample.secs) * f64::from(fps) > FRAME_CACHE_SIZE as f64
            });

        if self.needs_seek || self.saw_error || far_from_start || below_window || far_ahead {
            self.begin_seek(source);
            let seek_100ns = (f64::from(seek_time) * 10_000_000.0).floor() as i64;
            if let Err(error) = source.seek(seek_100ns) {
                warn!("MediaFoundation clip seek failed: {error}");
                self.saw_error = true;
                return None;
            }
            self.needs_seek = false;
        }

        while !self.eof {
            if let Some(last) = self.frames.back().map(|sample| sample.secs)
                && (!Self::includes(last, time, end, fps)
                    || matches_presentation_time(last, time, fps))
            {
                break;
            }
            match source.read_next() {
                Ok(Some((pts_100ns, duration_100ns, bytes, sample))) => {
                    let secs = pts_100ns as f64 / 10_000_000.0;
                    if !secs.is_finite() || self.frames.back().is_some_and(|prev| prev.secs > secs)
                    {
                        source.recycle(sample);
                        self.saw_error = true;
                        return None;
                    }
                    if self.at_start && self.opening_secs.is_none() {
                        self.opening_secs = Some(secs);
                    }
                    let contiguous_from_prev = match self.frames.back() {
                        Some(prev) => {
                            prev.duration_100ns > 0
                                && pts_100ns
                                    <= prev
                                        .pts_100ns
                                        .saturating_add(prev.duration_100ns)
                                        .saturating_add(CONTIGUOUS_TOLERANCE_100NS)
                        }
                        None => self.at_start,
                    };
                    let verified_start = self.frames.is_empty() && Some(secs) == self.opening_secs;
                    self.frames.push_back(ClipSample {
                        pts_100ns,
                        duration_100ns,
                        secs,
                        verified_start,
                        contiguous_from_prev,
                        bytes,
                        sample,
                    });
                    while self.frames.len() > 2
                        && (self.frames.len() > 8
                            || self.frames.iter().map(|entry| entry.bytes).sum::<usize>()
                                > MAX_FRAME_CACHE_BYTES)
                    {
                        if let Some(evicted) = self.frames.pop_front() {
                            source.recycle(evicted.sample);
                        }
                        self.at_start = false;
                    }
                }
                Ok(None) => {
                    self.eof = true;
                    break;
                }
                Err(_) => {
                    self.saw_error = true;
                    return None;
                }
            }
        }

        let next = self
            .frames
            .partition_point(|sample| Self::includes(sample.secs, time, end, fps));
        let current = next.checked_sub(1);
        let picked_next = self.frames.get(next).is_some_and(|sample| {
            sample.secs < end
                && (sample.verified_start
                    || (in_requested_cell(sample.secs, time, fps)
                        && current.is_some_and(|idx| {
                            !in_requested_cell(self.frames[idx].secs, time, fps)
                        })))
        });
        let index = if picked_next { next } else { current? };
        let selected = &self.frames[index];
        if !selected.secs.is_finite() || selected.secs >= end {
            return None;
        }

        let verified_clip = if picked_next {
            (selected.verified_start && in_requested_cell(selected.secs, time, fps))
                || (current.is_some() && selected.contiguous_from_prev)
        } else if matches_presentation_time(selected.secs, time, fps) {
            true
        } else if let Some(after) = self.frames.get(next) {
            after.contiguous_from_prev
        } else if selected.duration_100ns > 0 {
            let next_secs =
                selected.pts_100ns.saturating_add(selected.duration_100ns) as f64 / 10_000_000.0;
            !presented_by(next_secs, time, fps)
                && (in_requested_cell(selected.secs, time, fps)
                    || next_secs >= end
                    || !in_requested_cell(next_secs, time, fps))
        } else {
            false
        };

        Some(ClipAnswer {
            sample: selected.sample.clone(),
            verified_clip,
            verified_start: selected.verified_start,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_times_round_to_their_frame() {
        assert_eq!(pts_100ns_to_frame(0, 30), 0);
        assert_eq!(pts_100ns_to_frame(333_333, 30), 1);
        assert_eq!(pts_100ns_to_frame(666_666, 30), 2);
        assert_eq!(pts_100ns_to_frame(10_000_000, 30), 30);
    }

    #[test]
    fn cache_replacements_evictions_and_seeks_retire_samples() {
        let mut requests = FrameRequests::<usize, ()>::new(0);
        requests.decoded(0, 1, 1);
        requests.decoded(0, 2, 1);
        assert_eq!(requests.take_retired(), [1]);

        requests.decoded(1, 3, MAX_FRAME_CACHE_BYTES);
        assert_eq!(requests.take_retired(), [2]);

        requests.seeked(10);
        assert_eq!(requests.take_retired(), [3]);
    }

    // Samples are their index in `frames`, which holds the frame each one rounds to.
    struct FakeStream {
        frames: Vec<u32>,
        keyframe_every: usize,
        next: usize,
        reads: usize,
        seeks: usize,
        bytes: usize,
        fail_next_read: bool,
    }

    impl FakeStream {
        fn new(frames: impl IntoIterator<Item = u32>, keyframe_every: usize) -> Self {
            Self {
                frames: frames.into_iter().collect(),
                keyframe_every,
                next: 0,
                reads: 0,
                seeks: 0,
                bytes: 1,
                fail_next_read: false,
            }
        }

        fn step(
            &mut self,
            requests: &mut FrameRequests<usize, usize>,
        ) -> Option<Vec<Answer<usize, usize>>> {
            match requests.next_step() {
                Step::Wait => None,
                Step::Seek(frame) => {
                    let at = self.frames.iter().rposition(|&f| f <= frame).unwrap_or(0);
                    self.next = at - at % self.keyframe_every;
                    self.seeks += 1;
                    assert!(self.seeks < 100, "seek loop");
                    requests.seeked(frame);
                    Some(Vec::new())
                }
                Step::Decode => {
                    self.reads += 1;
                    Some(if std::mem::take(&mut self.fail_next_read) {
                        requests.stopped()
                    } else if let Some(&frame) = self.frames.get(self.next) {
                        self.next += 1;
                        requests.decoded(frame, self.next - 1, self.bytes)
                    } else {
                        requests.stopped()
                    })
                }
            }
        }

        fn run(&mut self, requests: &mut FrameRequests<usize, usize>) -> Vec<Answer<usize, usize>> {
            let mut answers = Vec::new();
            while let Some(step) = self.step(requests) {
                answers.extend(step);
            }
            answers
        }
    }

    #[test]
    fn a_frame_is_answered_once_the_decoder_moves_past_it() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..20, 1);
        assert!(requests.request(15, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(15))]);
        assert!(requests.request(16, 1).is_none());
        assert_eq!(requests.request(15, 2), Some((2, Some(15))));
        assert_eq!(stream.run(&mut requests), [(1, Some(16))]);
    }

    #[test]
    fn colliding_vfr_samples_answer_the_same_whenever_requested() {
        let frames = [0, 1, 1, 2, 3];

        let mut early = FrameRequests::new(0);
        let mut stream = FakeStream::new(frames, 10);
        early.request(1, 0);
        assert_eq!(stream.run(&mut early), [(0, Some(2))]);

        let mut late = FrameRequests::new(0);
        let mut stream = FakeStream::new(frames, 10);
        late.request(0, 0);
        assert_eq!(stream.run(&mut late), [(0, Some(0))]);
        assert!(late.request(1, 1).is_none());
        assert_eq!(stream.run(&mut late), [(1, Some(2))]);
    }

    #[test]
    fn a_frame_the_stream_skipped_holds_the_previous_one() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new([1, 4, 5], 10);
        requests.request(0, 0);
        requests.request(2, 1);
        requests.request(3, 2);
        assert_eq!(
            stream.run(&mut requests),
            [(0, Some(0)), (1, Some(0)), (2, Some(0))]
        );
    }

    #[test]
    fn readahead_slides_with_every_request() {
        let mut requests = FrameRequests::new(5);
        let mut stream = FakeStream::new(0..100, 30);
        requests.request(0, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(0))]);
        for frame in 1..40 {
            let sample = frame as usize;
            assert_eq!(
                requests.request(frame, sample),
                Some((sample, Some(sample)))
            );
            assert!(stream.run(&mut requests).is_empty());
            assert_eq!(requests.position(), Some(frame + 5));
        }
        assert_eq!(stream.seeks, 1);
    }

    #[test]
    fn readahead_never_evicts_a_frame_still_being_shown() {
        let frames: Vec<u32> = (0..=10).chain(50..=90).collect();
        let mut requests = FrameRequests::new(8);
        let mut stream = FakeStream::new(frames.clone(), 100);
        stream.bytes = MAX_FRAME_CACHE_BYTES / 2;
        for frame in 0..70 {
            let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
            answers.extend(stream.run(&mut requests));
            assert_eq!(answers, [(0, frames.iter().rposition(|&f| f <= frame))]);
        }
        assert_eq!(stream.seeks, 1);
    }

    #[test]
    fn every_waiting_request_gets_its_own_frame() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..400, 30);
        requests.request(300, 0);
        requests.request(30, 1);
        assert_eq!(stream.run(&mut requests), [(1, Some(30)), (0, Some(300))]);
        assert_eq!(stream.seeks, 2);
    }

    #[test]
    fn a_passed_frame_missing_from_the_cache_seeks_back() {
        let mut requests = FrameRequests::new(30);
        let mut stream = FakeStream::new(0..200, 10);
        requests.request(100, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(100))]);
        assert!(requests.request(90, 1).is_none());
        assert_eq!(stream.run(&mut requests), [(1, Some(90))]);
        assert_eq!(stream.seeks, 2);
    }

    #[test]
    fn far_requests_seek_and_near_ones_decode_through() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..400, 30);
        requests.request(10, 0);
        stream.run(&mut requests);
        requests.request(90, 1);
        assert_eq!(stream.run(&mut requests), [(1, Some(90))]);
        assert_eq!(stream.seeks, 1);
        requests.request(300, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(300))]);
        assert_eq!(stream.seeks, 2);
    }

    #[test]
    fn a_seek_decodes_through_a_long_gop_without_seeking_again() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..400, 200);
        requests.request(150, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(150))]);
        assert_eq!(stream.seeks, 1);
    }

    #[test]
    fn a_request_inside_a_seeks_preroll_decodes_through() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..400, 30);
        requests.request(310, 0);
        stream.step(&mut requests);
        stream.step(&mut requests);
        assert_eq!(requests.newest(), Some(300));
        requests.request(305, 1);
        assert_eq!(stream.run(&mut requests), [(1, Some(305)), (0, Some(310))]);
        assert_eq!(stream.seeks, 1);
    }

    #[test]
    fn the_end_of_the_stream_holds_its_last_frame() {
        let mut requests = FrameRequests::new(30);
        let mut stream = FakeStream::new(0..5, 10);
        requests.request(3, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(3))]);
        assert!(requests.request(4, 1).is_none());
        assert!(requests.request(60, 2).is_none());
        assert_eq!(stream.run(&mut requests), [(1, Some(4)), (2, Some(4))]);
    }

    #[test]
    fn a_read_error_answers_what_waits_and_the_next_request_retries() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 10);
        requests.request(0, 0);
        stream.run(&mut requests);
        requests.request(5, 1);
        stream.fail_next_read = true;
        assert_eq!(stream.run(&mut requests), [(1, Some(1))]);
        requests.request(5, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(5))]);
    }

    #[derive(Default)]
    struct FakeClipStream {
        seek_to_start: bool,
        samples: Vec<(i64, i64, usize)>,
        pos: usize,
        seeks: usize,
        live_buffers: usize,
        peak_live_buffers: usize,
        recycled: usize,
    }

    impl ClipSource<usize> for FakeClipStream {
        fn seek(&mut self, target_100ns: i64) -> Result<(), String> {
            self.seeks += 1;
            if self.seek_to_start {
                self.pos = 0;
                return Ok(());
            }
            self.pos = self
                .samples
                .iter()
                .rposition(|(pts, _, _)| *pts <= target_100ns)
                .unwrap_or(0);
            Ok(())
        }

        fn read_next(&mut self) -> Result<Option<(i64, i64, usize, usize)>, String> {
            let Some(&(pts, dur, id)) = self.samples.get(self.pos) else {
                return Ok(None);
            };
            self.pos += 1;
            self.live_buffers += 1;
            self.peak_live_buffers = self.peak_live_buffers.max(self.live_buffers);
            Ok(Some((pts, dur, 1, id)))
        }

        fn recycle(&mut self, _sample: usize) {
            self.recycled += 1;
            self.live_buffers = self.live_buffers.saturating_sub(1);
        }
    }

    impl FakeClipStream {
        fn new(samples: Vec<(i64, i64, usize)>) -> Self {
            Self {
                samples,
                ..Self::default()
            }
        }

        fn read_clip(
            &mut self,
            clips: &mut MfClipSamples<usize>,
            time: f32,
            end: f64,
            fps: u32,
        ) -> Option<ClipAnswer<usize>> {
            clips.read(time, end, fps, self)
        }
    }

    #[test]
    fn clip_samples_verify_camera_microsecond_jitter_and_multi_sample_cells() {
        let mut clips = MfClipSamples::new();
        let mut stream = FakeClipStream::new(vec![
            (0, 110, 0),
            (110, 110, 1),
            (220, 333_220, 2),
            (333_440, 333_220, 3),
            (666_667, 333_440, 4),
            (1_000_110, 333_440, 5),
        ]);

        let expected = [(0, 0), (1, 2), (2, 3), (3, 3), (4, 4)];
        for (frame, want_id) in expected {
            let time = frame as f32 / 60.0;
            let ans = stream.read_clip(&mut clips, time, 10.0, 60).unwrap();
            assert_eq!(ans.sample, want_id, "frame {frame}");
            assert!(ans.verified_clip, "frame {frame} should be verified");
        }
        assert_eq!(stream.seeks, 0);
    }

    #[test]
    fn clip_samples_verify_100ns_quantized_60fps_stream() {
        let mut clips = MfClipSamples::new();
        let samples = (0..10)
            .map(|i| {
                let pts = ((i as i64) * 10_000_000 + 30) / 60;
                let next = (((i + 1) as i64) * 10_000_000 + 30) / 60;
                (pts, next - pts, i)
            })
            .collect();
        let mut stream = FakeClipStream::new(samples);

        for frame in 0..9 {
            let ans = stream
                .read_clip(&mut clips, frame as f32 / 60.0, 10.0, 60)
                .unwrap();
            assert_eq!(ans.sample, frame);
            assert!(ans.verified_clip, "frame {frame} should be verified");
        }
    }

    #[test]
    fn clip_samples_reject_verification_across_dropped_gop_gap() {
        let mut clips = MfClipSamples::new();
        let mut stream = FakeClipStream::new(vec![
            (0, 333_333, 0),
            (333_333, 333_333, 1),
            // Simulated dropped frames: gap from 0.067s to 0.500s
            (5_000_000, 333_333, 15),
        ]);

        let ans0 = stream.read_clip(&mut clips, 0.0, 10.0, 30).unwrap();
        assert_eq!(ans0.sample, 0);
        assert!(ans0.verified_clip);

        let ans_gap = stream.read_clip(&mut clips, 0.2, 10.0, 30).unwrap();
        assert_eq!(ans_gap.sample, 1);
        assert!(
            !ans_gap.verified_clip,
            "non-contiguous gap must trigger FFmpeg verifier"
        );
    }

    #[test]
    fn clip_samples_reject_verification_past_eof_last_sample_duration() {
        let mut clips = MfClipSamples::new();
        let mut stream = FakeClipStream::new(vec![(0, 333_333, 0), (333_333, 333_333, 1)]);

        let inside = stream.read_clip(&mut clips, 0.05, 10.0, 30).unwrap();
        assert_eq!(inside.sample, 1);
        assert!(inside.verified_clip);

        let past_eof = stream.read_clip(&mut clips, 0.5, 10.0, 30).unwrap();
        assert_eq!(past_eof.sample, 1);
        assert!(
            !past_eof.verified_clip,
            "holding past last sample duration at EOF must trigger FFmpeg verifier"
        );
    }

    #[test]
    fn clip_samples_use_half_open_eof_duration_interval() {
        let mut clips = MfClipSamples::new();
        // Last sample covers [1.0s, 1.0 + 1/30s).
        let mut stream = FakeClipStream::new(vec![(10_000_000, 333_333, 0)]);

        let inside = stream
            .read_clip(&mut clips, 1.0 + 1.0 / 60.0, 10.0, 60)
            .unwrap();
        assert!(
            inside.verified_clip,
            "time strictly inside final sample duration should be verified"
        );

        let exact_end = stream
            .read_clip(&mut clips, 1.0 + 1.0 / 30.0, 10.0, 30)
            .unwrap();
        assert!(
            !exact_end.verified_clip,
            "time at exact expiration of final sample must remain unverified"
        );
    }

    #[test]
    fn clip_samples_recycle_evicted_buffers_during_long_gop_read() {
        let mut clips = MfClipSamples::new();
        let mut source =
            FakeClipStream::new((0..220).map(|i| (i as i64 * 333_333, 333_333, i)).collect());
        source.seek_to_start = true;
        let target_secs = 200.0f32 / 30.0;
        let ans = clips.read(target_secs, 10.0, 30, &mut source).unwrap();
        assert_eq!(ans.sample, 200);
        assert!(ans.verified_clip);
        assert!(
            source.peak_live_buffers <= 9,
            "evicted buffers must recycle during read(); peak live was {}",
            source.peak_live_buffers
        );
        assert!(source.recycled >= 190);
        clips.leave(&mut source);
        assert_eq!(source.live_buffers, 0);
    }

    #[test]
    fn mode_switch_reset_preserves_waiting_ordinary_requests() {
        let mut requests = FrameRequests::<usize, usize>::new(0);
        assert!(requests.request(100, 42).is_none());
        requests.reset_position();
        // Waiting ordinary request must remain queued and drive a fresh seek
        // instead of being prematurely answered with None or a stale frame.
        assert_eq!(requests.waiting.len(), 1);
        assert!(matches!(requests.next_step(), Step::Seek(100)));
    }
}
