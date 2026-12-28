#![allow(dead_code)]

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tracing::{info, warn};

use super::{
    DecodedFrame, DecoderInitResult, DecoderType, FRAME_CACHE_SIZE, VideoDecoderMessage,
    in_requested_cell, presented_by,
};

const MAX_FRAME_CACHE_BYTES: usize = 128 * 1024 * 1024;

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
            let mut requests =
                FrameRequests::new(readahead_frames).marking_clip_answers(|mut sample: Sample| {
                    sample.verified_clip = true;
                    sample
                });
            let answer = |sender: oneshot::Sender<DecodedFrame>, frame: Option<Sample>| {
                let _ = sender.send(frame.map_or_else(
                    || {
                        DecodedFrame::new(
                            vec![0u8; (video_width * video_height * 4) as usize],
                            video_width,
                            video_height,
                        )
                    },
                    |Sample {
                         nv12,
                         verified_clip,
                     }| {
                        let data = nv12.data;
                        let frame = DecodedFrame::new_nv12_with_arc(
                            data.data,
                            video_width,
                            video_height,
                            data.y_stride,
                            data.uv_stride,
                        )
                        .with_matrix(matrix)
                        .with_presentation_secs(nv12.pts as f64 / 10_000_000.0)
                        .with_sample_duration(nv12.duration_100ns as f64 / 10_000_000.0);
                        if verified_clip {
                            frame.with_verified_clip()
                        } else {
                            frame
                        }
                    },
                ));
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

                    let frame = super::request_frame(time, fps);
                    let clip = request
                        .exact
                        .and_then(|exact| exact.clip_end)
                        .filter(|_| fps > 0)
                        .map(|end| ClipTime { time, end, fps });
                    let answered = match clip {
                        Some(clip) => requests.request_clip(frame, clip, sender),
                        None => requests.request(frame, sender),
                    };
                    match answered {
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
                requests
                    .waiting
                    .retain(|waiting| !waiting.reply.is_closed());

                let answers = match requests.next_step() {
                    Step::Wait => Vec::new(),
                    Step::Seek(frame) => match decoder.seek(frame_to_100ns(frame, fps)) {
                        Ok(()) => {
                            requests.seeked(frame);
                            for retired in requests.take_retired() {
                                decoder.recycle_nv12_buffer(retired.nv12.data.data);
                            }
                            Vec::new()
                        }
                        Err(e) => {
                            warn!("MediaFoundation seek failed: {e}");
                            requests.stopped(false)
                        }
                    },
                    Step::Decode => {
                        let decode_start = Instant::now();
                        match decoder.read_nv12() {
                            Ok(Some(nv12)) => {
                                health.record_success(decode_start.elapsed());
                                let bytes = nv12.data.data.len();
                                let answers = requests.decoded(
                                    pts_100ns_to_frame(nv12.pts, fps),
                                    nv12.pts as f64 / 10_000_000.0,
                                    Sample {
                                        nv12,
                                        verified_clip: false,
                                    },
                                    bytes,
                                );
                                for retired in requests.take_retired() {
                                    decoder.recycle_nv12_buffer(retired.nv12.data.data);
                                }
                                answers
                            }
                            Ok(None) => requests.stopped(true),
                            Err(e) => {
                                health.record_error();
                                warn!(
                                    consecutive_errors = health.consecutive_errors,
                                    "MediaFoundation read error: {e}"
                                );
                                requests.stopped(false)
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

const SAMPLE_TICK_SECS: f64 = 1e-7;

// Media Foundation truncates sample times to 100 ns ticks, so a sample read at `secs` can be up
// to a tick later in the container, which is the time the FFmpeg reader sees. `None` when
// `test` can come out differently within that tick.
fn within_tick(secs: f64, test: impl Fn(f64) -> bool) -> Option<bool> {
    let low = test(secs);
    (low == test(secs + SAMPLE_TICK_SECS)).then_some(low)
}

// Three-valued `and` and `or`, with `None` for unknown.
fn all(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn any(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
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

#[derive(Clone)]
struct Sample {
    nv12: cap_video_decode::NV12Sample,
    verified_clip: bool,
}

// An export's request for the sample on screen at `time` in a clip that ends at `end`, both on
// the decoder's timeline.
#[derive(Clone, Copy)]
struct ClipTime {
    time: f32,
    end: f64,
    fps: u32,
}

impl ClipTime {
    fn includes(self, secs: f64) -> bool {
        secs < self.end && presented_by(secs, self.time, self.fps)
    }
}

struct Cached<T> {
    secs: f64,
    sample: T,
    bytes: usize,
}

struct Waiting<R> {
    frame: u32,
    // The frame `next_step` decodes towards. A clip request whose frame the decoder already
    // reached still waits for the first sample after its time, which is ahead, not behind.
    reach: u32,
    clip: Option<ClipTime>,
    reply: R,
}

enum ClipAnswer<T> {
    NotYet,
    Verified(T),
    Unproven,
}

// The decoder thread's request policy, kept apart from Media Foundation so tests can drive
// it. A request is answered with the newest sample at or below its frame once the decoder
// has moved past that frame: a VFR stream can still have a later sample rounding to the same
// frame, so answering earlier would make the choice depend on request timing. Once the
// decoder is past a frame the stream has no sample for, the one before it is the hold the
// video really shows.
//
// A clip request is answered by sample time instead, with the rule the FFmpeg reader's
// `ClipSamples` applies, and marked as verified: two samples that round to one frame are
// both kept, so the pick does not need a second decode to confirm it.
struct FrameRequests<T, R> {
    // Every sample since the last seek minus the oldest evicted, in presentation order, so
    // the newest entry at or below a frame is the stream's newest sample there.
    cache: BTreeMap<(u32, u64), Cached<T>>,
    cache_bytes: usize,
    next_sequence: u64,
    // The stream's first sample, which is on screen for any time before it.
    opening: Option<u64>,
    opening_pending: bool,
    // A failed read can drop a sample, so the cache may no longer hold every sample between
    // two entries. Clip answers stay unverified until a seek starts a new run.
    gap: bool,
    retired: Vec<T>,
    waiting: Vec<Waiting<R>>,
    seeked_to: Option<u32>,
    readahead_frames: u32,
    latest_request: Option<u32>,
    mark_clip_answer: fn(T) -> T,
}

impl<T: Clone, R> FrameRequests<T, R> {
    fn new(readahead_frames: u32) -> Self {
        Self {
            cache: BTreeMap::new(),
            cache_bytes: 0,
            next_sequence: 0,
            opening: None,
            opening_pending: false,
            gap: false,
            retired: Vec::new(),
            waiting: Vec::new(),
            seeked_to: None,
            readahead_frames,
            latest_request: None,
            mark_clip_answer: std::convert::identity,
        }
    }

    fn marking_clip_answers(mut self, mark: fn(T) -> T) -> Self {
        self.mark_clip_answer = mark;
        self
    }

    fn newest(&self) -> Option<u32> {
        self.cache.last_key_value().map(|(&(frame, _), _)| frame)
    }

    fn newest_at(&self, frame: u32) -> Option<&T> {
        self.cache
            .range(..=(frame, u64::MAX))
            .next_back()
            .map(|(_, cached)| &cached.sample)
    }

    // A seek lands on the keyframe before its target, which can be any distance below it.
    fn position(&self) -> Option<u32> {
        self.newest().max(self.seeked_to)
    }

    // `pending` is a sample past the clip time that is not in the cache yet. Without a sample
    // past the time, the newest one is only known to be the answer once the stream `ended`.
    fn clip_answer(
        &self,
        clip: ClipTime,
        pending: Option<(f64, &T, bool)>,
        ended: bool,
    ) -> ClipAnswer<T> {
        match self.clip_pick(clip, pending, ended) {
            ClipAnswer::Verified(_) if self.gap => ClipAnswer::Unproven,
            answer => answer,
        }
    }

    fn clip_pick(
        &self,
        clip: ClipTime,
        pending: Option<(f64, &T, bool)>,
        ended: bool,
    ) -> ClipAnswer<T> {
        let mut previous = None;
        let mut current = None;
        let mut next = pending;
        for (&(_, sequence), cached) in &self.cache {
            let opening = Some(sequence) == self.opening;
            if clip.includes(cached.secs) {
                previous = current.replace((cached, opening));
            } else {
                next = Some((cached.secs, &cached.sample, opening));
                break;
            }
        }
        if next.is_none() && !ended {
            return ClipAnswer::NotYet;
        }
        // A cell boundary or the clip end inside a sample's tick leaves the pick unproven when
        // it depends on which side the sample really is.
        let in_cell = |secs| within_tick(secs, |secs| in_requested_cell(secs, clip.time, clip.fps));
        let in_earlier_cell = |secs| in_cell(secs).map(|in_cell| !in_cell);
        let before_end = |secs| within_tick(secs, |secs| secs < clip.end);
        let Some((current, current_opening)) = current else {
            // An opening sample outside the requested cell is a substitute that exact previews
            // only take with `verified_start`, which the FFmpeg reader alone can prove.
            return match next {
                Some((secs, sample, true))
                    if all(before_end(secs), in_cell(secs)) == Some(true) =>
                {
                    ClipAnswer::Verified(sample.clone())
                }
                _ => ClipAnswer::Unproven,
            };
        };
        let takes_next = next.map_or(Some(false), |(secs, _, _)| {
            all(
                all(before_end(secs), in_cell(secs)),
                in_earlier_cell(current.secs),
            )
        });
        // When the tick can put `current` past the request, it is still the pick as the first
        // sample of the requested cell. Samples on a whole frame near the start of a recording
        // depend on this, where the request's slack is shorter than a tick.
        let current_holds = any(
            within_tick(current.secs, |secs| clip.includes(secs)),
            all(
                all(before_end(current.secs), in_cell(current.secs)),
                any(
                    Some(current_opening),
                    previous.map_or(Some(false), |(previous, _)| in_earlier_cell(previous.secs)),
                ),
            ),
        );
        match (takes_next, current_holds, next) {
            (Some(false), Some(true), _) => ClipAnswer::Verified(current.sample.clone()),
            (Some(true), _, Some((_, sample, _)))
                if within_tick(current.secs, |secs| clip.includes(secs)) == Some(true) =>
            {
                ClipAnswer::Verified(sample.clone())
            }
            _ => ClipAnswer::Unproven,
        }
    }

    fn request(&mut self, frame: u32, reply: R) -> Option<Answer<T, R>> {
        self.latest_request = Some(frame);
        if self.newest().is_some_and(|newest| newest > frame)
            && let Some(sample) = self.newest_at(frame)
        {
            return Some((reply, Some(sample.clone())));
        }
        self.waiting.push(Waiting {
            frame,
            reach: frame,
            clip: None,
            reply,
        });
        None
    }

    fn request_clip(&mut self, frame: u32, clip: ClipTime, reply: R) -> Option<Answer<T, R>> {
        if self.gap && self.newest().is_some_and(|newest| newest > frame) {
            return self.request(frame, reply);
        }
        self.latest_request = Some(frame);
        let reach = match self.clip_answer(clip, None, false) {
            ClipAnswer::Verified(sample) => {
                return Some((reply, Some((self.mark_clip_answer)(sample))));
            }
            ClipAnswer::NotYet => frame.max(self.newest().unwrap_or(frame)),
            // Seeking back cannot settle a pick that a tick leaves open.
            ClipAnswer::Unproven if self.holds_sample_for(clip) => {
                return self.request(frame, reply);
            }
            ClipAnswer::Unproven => frame,
        };
        self.waiting.push(Waiting {
            frame,
            reach,
            clip: Some(clip),
            reply,
        });
        None
    }

    fn holds_sample_for(&self, clip: ClipTime) -> bool {
        self.cache
            .first_key_value()
            .is_some_and(|(_, cached)| clip.includes(cached.secs))
    }

    // The lowest waiting frame goes first, so each request gets its own sample instead of
    // whatever a seek for a later one lands on. Decoding forward only reaches frames from the
    // newest sample on, so one below it seeks back.
    fn next_step(&self) -> Step {
        let Some(target) = self.waiting.iter().map(|waiting| waiting.reach).min() else {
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
        let full = self.cache.last_key_value().is_some_and(|(_, cached)| {
            self.cache.len() >= FRAME_CACHE_SIZE
                || self.cache_bytes + cached.bytes > MAX_FRAME_CACHE_BYTES
        });
        let evicts_shown = full && self.cache.range(..=(latest, u64::MAX)).nth(1).is_none();
        position < latest.saturating_add(self.readahead_frames) && !evicts_shown
    }

    fn seeked(&mut self, frame: u32) {
        self.retired.extend(
            std::mem::take(&mut self.cache)
                .into_values()
                .map(|cached| cached.sample),
        );
        self.cache_bytes = 0;
        self.seeked_to = Some(frame);
        self.opening = None;
        self.opening_pending = frame == 0;
        self.gap = false;
    }

    fn take_retired(&mut self) -> Vec<T> {
        std::mem::take(&mut self.retired)
    }

    // A waiting frame the decoder jumped past has no sample at or below it since the seek, so
    // it gets the first one after.
    fn decoded(&mut self, frame: u32, secs: f64, sample: T, bytes: usize) -> Vec<Answer<T, R>> {
        let opening = std::mem::take(&mut self.opening_pending);
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        if opening {
            self.opening = Some(sequence);
        }

        let mut answers = Vec::new();
        let mut waiting = Vec::new();
        for mut request in std::mem::take(&mut self.waiting) {
            let passed = match request.clip {
                Some(clip) => !clip.includes(secs),
                None => request.frame < frame,
            };
            if !passed {
                request.reach = request.reach.max(frame);
                waiting.push(request);
                continue;
            }
            let verified = request.clip.and_then(|clip| {
                match self.clip_answer(clip, Some((secs, &sample, opening)), false) {
                    ClipAnswer::Verified(sample) => Some((self.mark_clip_answer)(sample)),
                    ClipAnswer::NotYet | ClipAnswer::Unproven => None,
                }
            });
            let held = verified
                .unwrap_or_else(|| self.newest_at(request.frame).unwrap_or(&sample).clone());
            answers.push((request.reply, Some(held)));
        }
        self.waiting = waiting;

        while !self.cache.is_empty()
            && (self.cache.len() >= FRAME_CACHE_SIZE
                || self.cache_bytes + bytes > MAX_FRAME_CACHE_BYTES)
        {
            if let Some((_, evicted)) = self.cache.pop_first() {
                self.retired.push(evicted.sample);
                self.cache_bytes -= evicted.bytes;
            }
        }
        self.cache.insert(
            (frame, sequence),
            Cached {
                secs,
                sample,
                bytes,
            },
        );
        self.cache_bytes += bytes;
        answers
    }

    // No sample came (the stream `ended`, or a read error), so nothing reads again until the
    // next request.
    fn stopped(&mut self, ended: bool) -> Vec<Answer<T, R>> {
        self.latest_request = None;
        self.gap |= !ended;
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|request| {
                let verified = request.clip.filter(|_| ended).and_then(|clip| {
                    match self.clip_answer(clip, None, true) {
                        ClipAnswer::Verified(sample) => Some((self.mark_clip_answer)(sample)),
                        ClipAnswer::NotYet | ClipAnswer::Unproven => None,
                    }
                });
                let nearest = verified.or_else(|| {
                    self.newest_at(request.frame)
                        .or_else(|| {
                            self.cache
                                .range((request.frame, 0)..)
                                .next()
                                .map(|(_, cached)| &cached.sample)
                        })
                        .cloned()
                });
                (request.reply, nearest)
            })
            .collect()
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
        requests.decoded(0, 0.0, 1, 1);
        requests.decoded(0, 0.01, 2, 1);
        assert!(requests.take_retired().is_empty());

        requests.decoded(1, 0.03, 3, MAX_FRAME_CACHE_BYTES);
        assert_eq!(requests.take_retired(), [1, 2]);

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
        secs: Option<Vec<f64>>,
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
                secs: None,
            }
        }

        fn timed(secs: &[f64], fps: u32) -> Self {
            let frames = secs
                .iter()
                .map(|secs| (secs * f64::from(fps)).round() as u32);
            Self {
                secs: Some(secs.to_vec()),
                ..Self::new(frames, 100)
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
                        requests.stopped(false)
                    } else if let Some(&frame) = self.frames.get(self.next) {
                        self.next += 1;
                        let index = self.next - 1;
                        let secs = self
                            .secs
                            .as_ref()
                            .map_or(f64::from(frame) / 30.0, |secs| secs[index]);
                        requests.decoded(frame, secs, index, self.bytes)
                    } else {
                        requests.stopped(true)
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

    const VERIFIED: usize = 1000;

    fn clip_requests(readahead_frames: u32) -> FrameRequests<usize, usize> {
        FrameRequests::new(readahead_frames).marking_clip_answers(|sample| sample + VERIFIED)
    }

    fn clip_at(cell: f64, fps: u32) -> (u32, ClipTime) {
        let time = (cell / f64::from(fps)) as f32;
        (
            crate::decoder::request_frame(time, fps),
            ClipTime {
                time,
                end: f64::MAX,
                fps,
            },
        )
    }

    #[test]
    fn a_clip_request_gets_the_sample_a_colliding_one_replaced() {
        let secs = [84.55, 85.51, 86.499, 87.6].map(|cell| cell / 30.0);
        let (frame, clip) = clip_at(85.81, 30);
        assert_eq!(frame, 85);

        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 30);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED + 1))]);

        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 30);
        assert!(requests.request(frame, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(0))]);
    }

    #[test]
    fn a_clip_request_holds_the_sample_on_screen_over_a_later_one_in_its_cell() {
        let secs = [131.6, 132.4, 133.4].map(|cell| cell / 60.0);
        let (frame, clip) = clip_at(132.07, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED))]);
    }

    #[test]
    fn a_clip_request_takes_the_first_sample_of_its_cell_when_none_is_on_screen() {
        let secs = [131.3, 132.4, 133.4].map(|cell| cell / 60.0);
        let (frame, clip) = clip_at(132.07, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED + 1))]);
    }

    #[test]
    fn a_clip_request_before_a_late_opening_sample_gets_it_unverified() {
        let secs = [3.0, 4.0, 5.0].map(|cell| cell / 60.0);
        let (frame, clip) = clip_at(0.0, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(0))]);

        let (frame, clip) = clip_at(1.0, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(0))]);
    }

    #[test]
    fn a_clip_request_verifies_an_opening_sample_in_its_cell() {
        let secs = [0.3, 1.3, 2.3].map(|cell| cell / 60.0);
        let (frame, clip) = clip_at(0.0, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED))]);
    }

    #[test]
    fn a_clip_request_never_takes_a_sample_from_the_next_clip() {
        let secs = [0.0, 30.0, 31.0].map(|cell| cell / 60.0);
        let (frame, mut clip) = clip_at(30.2, 60);
        clip.end = 0.5;
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED))]);
    }

    // The sample time Media Foundation reports for a container time.
    fn truncated_to_tick(secs: f64) -> f64 {
        (secs * 10_000_000.0).floor() / 10_000_000.0
    }

    #[test]
    fn a_shifted_start_clip_leaves_picks_a_truncated_half_frame_could_flip_unverified() {
        // A 60 fps stream that starts half a frame late, so every sample is on a cell boundary.
        let secs: Vec<f64> = (0..8)
            .map(|index| truncated_to_tick(f64::from(2 * index + 1) / 120.0))
            .collect();

        // 5/120 s is cell 3's first instant, so the FFmpeg reader answers cell 3 with that
        // sample, not with the 7/120 s one after it. Both truncate into the cell below, which
        // made the 7/120 s sample look like the first of cell 3 and verified it.
        let (frame, clip) = clip_at(3.0, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(2))]);
        assert!(requests.request_clip(frame, clip, 1).is_none());
        assert_eq!(stream.run(&mut requests), [(1, Some(3))]);

        // 3/120 s is a whole number of ticks, so that sample is known to be cell 2's first and
        // the pick stays verified, whichever cell the truncated 5/120 s one is in.
        let (frame, clip) = clip_at(2.0, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED + 1))]);
    }

    #[test]
    fn a_clip_request_leaves_a_sample_truncated_below_the_clip_end_unverified() {
        let end = 3.2 / 60.0;
        let secs = [2.0 / 60.0, truncated_to_tick(end), 4.0 / 60.0];
        let (frame, mut clip) = clip_at(3.0, 60);
        clip.end = end;
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(0))]);
    }

    #[test]
    fn a_clip_request_leaves_a_held_sample_truncated_below_the_clip_end_unverified() {
        let (frame, mut clip) = clip_at(3.4, 60);
        clip.end = 3.2 / 60.0;
        let secs = [2.0 / 60.0, truncated_to_tick(clip.end), 4.0 / 60.0];
        for samples in [&secs[..], &secs[..2]] {
            let mut requests = clip_requests(0);
            let mut stream = FakeStream::timed(samples, 60);
            assert!(requests.request_clip(frame, clip, 0).is_none());
            assert_eq!(stream.run(&mut requests), [(0, Some(1))]);
        }
    }

    #[test]
    fn a_clip_request_leaves_a_held_sample_truncated_to_the_request_time_unverified() {
        let (frame, clip) = clip_at(3.2, 60);
        let shown_by = f64::from(clip.time)
            + crate::decoder::request_slack_frames(clip.time, clip.fps) / f64::from(clip.fps);
        let held = truncated_to_tick(shown_by);
        assert!(clip.includes(held) && !clip.includes(held + SAMPLE_TICK_SECS));
        let secs = [2.6 / 60.0, held, 4.0 / 60.0];
        for samples in [&secs[..], &secs[..2]] {
            let mut requests = clip_requests(0);
            let mut stream = FakeStream::timed(samples, 60);
            assert!(requests.request_clip(frame, clip, 0).is_none());
            assert_eq!(stream.run(&mut requests), [(0, Some(1))]);
        }
    }

    #[test]
    fn clip_requests_on_whole_frames_stay_verified_after_truncation() {
        for fps in [24, 30, 60] {
            let secs: Vec<f64> = (0..200)
                .map(|index| truncated_to_tick(f64::from(index) / f64::from(fps)))
                .collect();
            let mut requests = clip_requests(0);
            let mut stream = FakeStream::timed(&secs, fps);
            for index in 0..200_usize {
                let (frame, clip) = clip_at(index as f64, fps);
                let mut answers = Vec::from_iter(requests.request_clip(frame, clip, index));
                answers.extend(stream.run(&mut requests));
                assert_eq!(answers, [(index, Some(VERIFIED + index))], "{fps} fps");
            }
            assert_eq!(stream.seeks, 1);
        }
    }

    #[test]
    fn clip_requests_a_tick_leaves_unverified_do_not_seek_back() {
        let secs: Vec<f64> = (0..60)
            .map(|index| truncated_to_tick(f64::from(2 * index + 1) / 120.0))
            .collect();
        let mut requests = clip_requests(8);
        let mut stream = FakeStream::timed(&secs, 60);
        let mut unverified = 0;
        for index in 1..40_usize {
            let (frame, clip) = clip_at(index as f64, 60);
            let mut answers = Vec::from_iter(requests.request_clip(frame, clip, index));
            answers.extend(stream.run(&mut requests));
            assert_eq!(answers.len(), 1);
            unverified += usize::from(answers[0].1.is_some_and(|sample| sample < VERIFIED));
        }
        assert!(unverified > 10);
        assert_eq!(stream.seeks, 1);
    }

    #[test]
    fn a_clip_request_past_the_end_of_the_stream_holds_its_last_sample() {
        let secs = [0.0, 1.0, 2.0].map(|cell| cell / 60.0);
        let (frame, clip) = clip_at(40.0, 60);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED + 2))]);
    }

    #[test]
    fn a_read_error_leaves_a_clip_request_unverified() {
        let secs = [0.0, 1.0, 2.0, 3.0].map(|cell| cell / 60.0);
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        let (frame, clip) = clip_at(0.0, 60);
        requests.request_clip(frame, clip, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED))]);
        let (frame, clip) = clip_at(2.0, 60);
        assert!(requests.request_clip(frame, clip, 1).is_none());
        stream.fail_next_read = true;
        assert_eq!(stream.run(&mut requests), [(1, Some(1))]);
    }

    #[test]
    fn clip_requests_after_a_read_error_stay_unverified_until_a_seek() {
        let secs: Vec<f64> = (0..400).map(|index| f64::from(index) / 60.0).collect();
        let mut requests = clip_requests(0);
        let mut stream = FakeStream::timed(&secs, 60);
        stream.keyframe_every = 30;
        let (frame, clip) = clip_at(0.0, 60);
        requests.request_clip(frame, clip, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED))]);

        let (frame, clip) = clip_at(2.0, 60);
        requests.request_clip(frame, clip, 1);
        stream.fail_next_read = true;
        assert_eq!(stream.run(&mut requests), [(1, Some(1))]);
        stream.next += 1;

        let (frame, clip) = clip_at(4.0, 60);
        assert!(requests.request_clip(frame, clip, 2).is_none());
        assert_eq!(stream.run(&mut requests), [(2, Some(4))]);
        let (frame, clip) = clip_at(2.0, 60);
        assert_eq!(requests.request_clip(frame, clip, 3), Some((3, Some(1))));
        assert_eq!(stream.seeks, 1);

        let (frame, clip) = clip_at(300.0, 60);
        assert!(requests.request_clip(frame, clip, 4).is_none());
        assert_eq!(stream.run(&mut requests), [(4, Some(VERIFIED + 300))]);
        assert_eq!(stream.seeks, 2);
    }

    #[test]
    fn clip_requests_behind_the_readahead_are_answered_from_the_cache() {
        let secs: Vec<f64> = (0..60)
            .map(|index| (f64::from(index) + 0.4) / 60.0)
            .collect();
        let mut requests = clip_requests(8);
        let mut stream = FakeStream::timed(&secs, 60);
        let (frame, clip) = clip_at(1.0, 60);
        assert!(requests.request_clip(frame, clip, 0).is_none());
        assert_eq!(stream.run(&mut requests), [(0, Some(VERIFIED + 1))]);
        for index in 2..40_usize {
            let (frame, clip) = clip_at(index as f64, 60);
            assert_eq!(
                requests.request_clip(frame, clip, index),
                Some((index, Some(VERIFIED + index)))
            );
            assert!(stream.run(&mut requests).is_empty());
        }
        assert_eq!(stream.seeks, 1);
    }
}
