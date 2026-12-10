#![allow(dead_code)]

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tracing::{info, warn};

use super::{DecodedFrame, DecoderInitResult, DecoderType, FRAME_CACHE_SIZE, VideoDecoderMessage};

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
            let mut requests = FrameRequests::new(readahead_frames);
            let mut track_last_frame = None::<Option<u32>>;
            let mut no_frame_warned = false;
            let mut answer = |reply: Reply, sample: Option<(cap_video_decode::NV12Data, f64)>| {
                send_answer(
                    name,
                    reply,
                    sample.map(|(data, presentation_secs)| {
                        DecodedFrame::new_nv12_with_arc(
                            data.data,
                            video_width,
                            video_height,
                            data.y_stride,
                            data.uv_stride,
                        )
                        .with_matrix(matrix)
                        .with_presentation_secs(presentation_secs)
                    }),
                    video_width,
                    video_height,
                    &mut no_frame_warned,
                );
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
                    let reply = Reply {
                        frame,
                        export: request.exact.is_some(),
                        sender,
                    };
                    match requests.request(frame, reply) {
                        Some((reply, cached)) => answer(reply, cached),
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
                    .retain(|(_, reply)| !reply.sender.is_closed());

                let answers = match requests.next_step() {
                    Step::Wait => Vec::new(),
                    Step::Seek(frame) => match decoder.seek(frame_to_100ns(frame, fps)) {
                        Ok(()) => {
                            requests.seeked(frame);
                            for (retired, _) in requests.take_retired() {
                                decoder.recycle_nv12_buffer(retired.data);
                            }
                            Vec::new()
                        }
                        Err(e) => {
                            warn!("MediaFoundation seek failed: {e}");
                            requests.seek_failed(frame, || {
                                *track_last_frame
                                    .get_or_insert_with(|| last_sample_frame(&path, fps))
                            })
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
                                    (sample.data, sample.pts as f64 / 10_000_000.0),
                                    bytes,
                                );
                                for (retired, _) in requests.take_retired() {
                                    decoder.recycle_nv12_buffer(retired.data);
                                }
                                answers
                            }
                            Ok(None) => requests.end_of_stream(|| {
                                *track_last_frame
                                    .get_or_insert_with(|| last_sample_frame(&path, fps))
                            }),
                            Err(e) => {
                                health.record_error();
                                warn!(
                                    consecutive_errors = health.consecutive_errors,
                                    "MediaFoundation read error: {e}"
                                );
                                requests.read_failed(|| {
                                    *track_last_frame
                                        .get_or_insert_with(|| last_sample_frame(&path, fps))
                                })
                            }
                        }
                    }
                };
                for (reply, cached) in answers {
                    answer(reply, cached);
                }
            }
        });

        Ok(())
    }
}

struct Reply {
    frame: u32,
    /// Sent by an export, which takes no blank frame in place of a missing one.
    export: bool,
    sender: oneshot::Sender<DecodedFrame>,
}

/// Sends `frame` to the request. With no sample to show, playback and
/// previews get a blank frame and an export request is left unanswered (see
/// [`super::stand_in_frame`]).
fn send_answer(
    name: &str,
    reply: Reply,
    frame: Option<DecodedFrame>,
    width: u32,
    height: u32,
    no_frame_warned: &mut bool,
) {
    let frame = frame.or_else(|| {
        super::stand_in_frame(
            "MediaFoundation",
            name,
            reply.frame,
            reply.export,
            width,
            height,
            no_frame_warned,
        )
    });
    if let Some(frame) = frame {
        let _ = reply.sender.send(frame);
    }
}

const MAX_TAIL_PACKETS: usize = 4096;

// The frame of the last sample in the container, from the packets after its last keyframe.
// `None` when the container does not say where it ends or the seek lands far from the end.
fn last_sample_frame(path: &std::path::Path, fps: u32) -> Option<u32> {
    let mut input = ::ffmpeg::format::input(path).ok()?;
    let (index, time_base) = {
        let stream = input.streams().best(::ffmpeg::media::Type::Video)?;
        (stream.index(), stream.time_base())
    };
    let end = input.duration();
    if end <= 0 {
        return None;
    }
    input.seek(end, ..end).ok()?;
    let mut last = None::<i64>;
    for (read, (stream, packet)) in input.packets().enumerate() {
        if read >= MAX_TAIL_PACKETS {
            return None;
        }
        if stream.index() == index {
            last = last.max(packet.pts());
        }
    }
    last.map(|pts| super::pts_to_frame(pts, time_base, fps))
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
    // The last read returned no sample and none has been decoded since, so the newest sample is
    // the last one the decoder can read. Recordings can end in a stream error instead of the
    // end-of-stream flag, so both count.
    read_dry: bool,
    // That sample and its frame, kept when a seek sends the decoder on from there. Once the
    // stream reports its end at the seek position, the request lies past the last sample of the
    // track, where the video still shows this one. An error after the seek proves nothing about
    // the track by itself (see `read_failed`).
    last: Option<(u32, T)>,
    to_track_end: ToTrackEnd,
    // The frame of the container's last sample, known once the reader has refused a seek past
    // it: Media Foundation fails such a seek instead of reporting the end of the stream. A
    // request past that frame is a request for that sample, which the video shows until the
    // timeline ends, so the decoder never seeks further than it.
    track_end: Option<u32>,
}

enum NoSample {
    EndOfStream,
    ReadError,
    SeekError,
}

// A seek past the end of a track the decoder has not read to its end finds no sample and
// leaves none to hold. The video still shows the track's last sample there, so the decoder
// goes to that sample (the container says where it is) and reads on to the end.
#[derive(Clone, Copy, PartialEq)]
enum ToTrackEnd {
    No,
    Seek(u32),
    Read,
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
            read_dry: false,
            last: None,
            to_track_end: ToTrackEnd::No,
            track_end: None,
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
        if self.waiting.is_empty() {
            self.to_track_end = ToTrackEnd::No;
        }
        if self.read_dry
            && let Some(end) = self.track_end
            && frame > end
            && let Some((&newest, (sample, _))) = self.cache.last_key_value()
            && newest.saturating_add(1) >= end
        {
            return Some((reply, Some(sample.clone())));
        }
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
        let target = self.track_end.map_or(target, |end| target.min(end));
        match self.to_track_end {
            ToTrackEnd::Seek(end) => return Step::Seek(end),
            ToTrackEnd::Read if self.position().is_none_or(|position| target > position) => {
                return Step::Decode;
            }
            _ => {}
        }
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

    fn seeked(&mut self, frame: u32) {
        self.to_track_end = if self.to_track_end == ToTrackEnd::Seek(frame) {
            ToTrackEnd::Read
        } else {
            ToTrackEnd::No
        };
        if !self.read_dry {
            self.last = None;
        } else if let Some((&number, (sample, _))) = self.cache.last_key_value() {
            self.last = Some((number, sample.clone()));
        }
        self.retired.extend(
            std::mem::take(&mut self.cache)
                .into_values()
                .map(|(sample, _)| sample),
        );
        self.cache_bytes = 0;
        self.seeked_to = Some(frame);
    }

    fn take_retired(&mut self) -> Vec<T> {
        std::mem::take(&mut self.retired)
    }

    // A waiting frame the decoder jumped past has no sample at or below it since the seek, so
    // it gets the first one after.
    fn decoded(&mut self, frame: u32, sample: T, bytes: usize) -> Vec<Answer<T, R>> {
        self.read_dry = false;
        self.last = None;
        // The container scan and the reader can number the last samples differently. A sample
        // past the scanned end moves the end, or the clamped target would sit below the newest
        // sample and send the decoder back to seek for it without end.
        if self.track_end.is_some_and(|end| frame > end) {
            self.track_end = Some(frame);
        }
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

    // Recordings can end in a stream error where others report the end of the stream, and they
    // answer a read after a seek past their last sample the same way. Such an error is the end
    // of the track when the sample kept from before the seek is the last one in the container,
    // give or take the rounding of its time. Anywhere else it is a failed read.
    fn read_failed(&mut self, track_last_frame: impl FnOnce() -> Option<u32>) -> Vec<Answer<T, R>> {
        let ended = self.last.as_ref().is_some_and(|(kept, _)| {
            track_last_frame().is_some_and(|last| kept.saturating_add(1) >= last)
        });
        self.stopped(if ended {
            NoSample::EndOfStream
        } else {
            NoSample::ReadError
        })
    }

    fn seek_failed(
        &mut self,
        frame: u32,
        track_last_frame: impl FnOnce() -> Option<u32>,
    ) -> Vec<Answer<T, R>> {
        if self.track_end.is_none()
            && let Some(end) = track_last_frame().filter(|&end| end < frame)
        {
            self.track_end = Some(end);
            return Vec::new();
        }
        self.stopped(NoSample::SeekError)
    }

    fn end_of_stream(
        &mut self,
        track_last_frame: impl FnOnce() -> Option<u32>,
    ) -> Vec<Answer<T, R>> {
        if self.cache.is_empty()
            && self.last.is_none()
            && !self.waiting.is_empty()
            && let Some(seeked_to) = self.seeked_to
            && let Some(end) = track_last_frame().filter(|&end| end < seeked_to)
        {
            self.to_track_end = ToTrackEnd::Seek(end);
            return Vec::new();
        }
        self.stopped(NoSample::EndOfStream)
    }

    // No sample came, so nothing reads again until the next request.
    fn stopped(&mut self, why: NoSample) -> Vec<Answer<T, R>> {
        self.latest_request = None;
        self.to_track_end = ToTrackEnd::No;
        if !matches!(why, NoSample::SeekError) {
            self.read_dry = true;
        }
        let last = self
            .last
            .as_ref()
            .filter(|_| matches!(why, NoSample::EndOfStream));
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(frame, reply)| {
                let nearest = self
                    .newest_at(frame)
                    .or_else(|| {
                        self.cache
                            .range(frame..)
                            .next()
                            .map(|(_, (sample, _))| sample)
                    })
                    .or_else(|| {
                        last.filter(|(number, _)| *number <= frame)
                            .map(|(_, sample)| sample)
                    });
                (reply, nearest.cloned())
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
        requests.decoded(0, 1, 1);
        requests.decoded(0, 2, 1);
        assert_eq!(requests.take_retired(), [1]);

        requests.decoded(1, 3, MAX_FRAME_CACHE_BYTES);
        assert_eq!(requests.take_retired(), [2]);

        requests.seeked(10);
        assert_eq!(requests.take_retired(), [3]);
    }

    fn reply(export: bool) -> (Reply, oneshot::Receiver<DecodedFrame>) {
        let (sender, receiver) = oneshot::channel();
        (
            Reply {
                frame: 5,
                export,
                sender,
            },
            receiver,
        )
    }

    // A seek that reads nothing leaves no sample to answer with.
    #[test]
    fn an_export_request_with_no_sample_is_left_unanswered() {
        let mut requests = FrameRequests::<usize, Reply>::new(0);
        let (export, mut export_answer) = reply(true);
        let (preview, mut preview_answer) = reply(false);
        assert!(requests.request(5, export).is_none());
        assert!(requests.request(5, preview).is_none());
        requests.seeked(5);
        let mut warned = false;
        for (reply, sample) in requests.stopped(NoSample::EndOfStream) {
            assert_eq!(sample, None);
            send_answer("display", reply, None, 4, 2, &mut warned);
        }
        assert!(warned);

        assert!(matches!(
            export_answer.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        let blank = preview_answer
            .try_recv()
            .expect("playback and previews keep the blank frame");
        assert_eq!((blank.width(), blank.height()), (4, 2));
        assert_eq!(blank.data().len(), 32);
        assert!(blank.data().iter().all(|&byte| byte == 0));
    }

    #[test]
    fn a_decoded_sample_answers_exports_and_previews_alike() {
        for export in [true, false] {
            let (request, mut answer) = reply(export);
            let sample = DecodedFrame::new(vec![7; 32], 4, 2);
            send_answer("display", request, Some(sample), 4, 2, &mut false);
            assert_eq!(answer.try_recv().expect("frame").data()[0], 7);
        }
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
        // A seek past the last sample reads nothing, instead of landing on the keyframe
        // before it.
        seek_past_end_reads_nothing: bool,
        // Reads past the last sample fail instead of reporting the end of the stream.
        end_reads_as_an_error: bool,
        // A seek past the last sample is refused and leaves the reader where it was, as the
        // real reader does.
        seek_past_end_fails: bool,
        fail_next_seek: bool,
        track_last_frame: Option<u32>,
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
                seek_past_end_reads_nothing: false,
                end_reads_as_an_error: false,
                seek_past_end_fails: false,
                fail_next_seek: false,
                track_last_frame: None,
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
                    let past_end = self.frames.last().is_none_or(|&last| frame > last);
                    if std::mem::take(&mut self.fail_next_seek)
                        || (past_end && self.seek_past_end_fails)
                    {
                        self.seeks += 1;
                        assert!(self.seeks < 100, "seek loop");
                        return Some(requests.seek_failed(frame, || self.track_last_frame));
                    }
                    self.next = if past_end && self.seek_past_end_reads_nothing {
                        self.frames.len()
                    } else {
                        at - at % self.keyframe_every
                    };
                    self.seeks += 1;
                    assert!(self.seeks < 100, "seek loop");
                    requests.seeked(frame);
                    Some(Vec::new())
                }
                Step::Decode => {
                    self.reads += 1;
                    let fails = std::mem::take(&mut self.fail_next_read)
                        || (self.end_reads_as_an_error && self.next >= self.frames.len());
                    Some(if fails {
                        requests.read_failed(|| self.track_last_frame)
                    } else if let Some(&frame) = self.frames.get(self.next) {
                        self.next += 1;
                        requests.decoded(frame, self.next - 1, self.bytes)
                    } else {
                        requests.end_of_stream(|| self.track_last_frame)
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

    // A track of 10 samples on a timeline that runs on for 15 s at 30 fps, read front to back
    // as an export does.
    #[test]
    fn requests_past_the_end_of_the_track_hold_its_last_sample() {
        for seek_past_end_reads_nothing in [false, true] {
            let mut requests = FrameRequests::new(0);
            let mut stream = FakeStream::new(0..10, 5);
            stream.seek_past_end_reads_nothing = seek_past_end_reads_nothing;
            for frame in 0..460u32 {
                let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
                answers.extend(stream.run(&mut requests));
                assert_eq!(
                    answers,
                    [(0, Some(frame.min(9) as usize))],
                    "frame {frame}, seek past the end reads nothing: {seek_past_end_reads_nothing}"
                );
            }
        }
    }

    // Some recordings end in a stream error where others report the end of the stream.
    #[test]
    fn a_track_ending_in_a_read_error_holds_its_last_sample() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        requests.request(8, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(8))]);
        requests.request(9, 1);
        stream.fail_next_read = true;
        assert_eq!(stream.run(&mut requests), [(1, Some(9))]);
        requests.request(200, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(9))]);
    }

    #[test]
    fn a_track_whose_end_reads_as_an_error_holds_its_last_sample_past_a_seek() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        stream.end_reads_as_an_error = true;
        stream.track_last_frame = Some(9);
        for frame in 0..460u32 {
            let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
            answers.extend(stream.run(&mut requests));
            assert_eq!(answers, [(0, Some(frame.min(9) as usize))], "frame {frame}");
        }
    }

    // The reader stops decoding at sample 9 of a longer track, as when its device is lost.
    #[test]
    fn read_errors_before_the_end_of_the_track_are_not_answered_with_an_older_sample() {
        for track_last_frame in [None, Some(40)] {
            let mut requests = FrameRequests::new(0);
            let mut stream = FakeStream::new(0..10, 5);
            stream.seek_past_end_reads_nothing = true;
            stream.end_reads_as_an_error = true;
            stream.track_last_frame = track_last_frame;
            requests.request(9, 0);
            assert_eq!(stream.run(&mut requests), [(0, Some(9))]);
            requests.request(10, 1);
            assert_eq!(stream.run(&mut requests), [(1, Some(9))]);
            requests.request(200, 2);
            assert_eq!(
                stream.run(&mut requests),
                [(2, None)],
                "container ends at {track_last_frame:?}"
            );
        }
    }

    #[test]
    fn the_container_scan_finds_the_last_sample() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../video-decode/tests/fixtures/h264-decoder-lifecycle.mp4");
        let mut input = ::ffmpeg::format::input(&path).unwrap();
        let (index, time_base) = {
            let stream = input.streams().best(::ffmpeg::media::Type::Video).unwrap();
            (stream.index(), stream.time_base())
        };
        let last = input
            .packets()
            .filter(|(stream, _)| stream.index() == index)
            .filter_map(|(_, packet)| packet.pts())
            .max()
            .unwrap();
        assert_eq!(
            last_sample_frame(&path, 30),
            Some(crate::decoder::pts_to_frame(last, time_base, 30))
        );
    }

    #[test]
    fn a_read_error_after_a_seek_past_the_end_is_not_answered_with_the_last_sample() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        requests.request(9, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(9))]);
        requests.request(200, 1);
        assert!(
            stream
                .step(&mut requests)
                .is_some_and(|seek| seek.is_empty())
        );
        stream.fail_next_read = true;
        assert_eq!(stream.run(&mut requests), [(1, None)]);
        requests.request(201, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(9))]);
    }

    // An export that starts past the end of the track, then one that jumps there from inside it.
    #[test]
    fn a_seek_past_the_end_of_a_track_not_read_to_its_end_holds_its_last_sample() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        stream.track_last_frame = Some(9);
        requests.request(200, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(9))]);
        for frame in 201..400u32 {
            let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
            answers.extend(stream.run(&mut requests));
            assert_eq!(answers, [(0, Some(9))], "frame {frame}");
        }

        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        stream.track_last_frame = Some(9);
        requests.request(3, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(3))]);
        requests.request(200, 1);
        assert_eq!(stream.run(&mut requests), [(1, Some(9))]);
        requests.request(4, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(4))]);
    }

    // A track of 45 samples read the way the hardware reader reads a recording: a read past the
    // last sample fails with a stream error, and a seek past it is refused.
    fn refusing_stream() -> FakeStream {
        let mut stream = FakeStream::new(0..45, 15);
        stream.seek_past_end_fails = true;
        stream.end_reads_as_an_error = true;
        stream.track_last_frame = Some(44);
        stream
    }

    #[test]
    fn reading_on_past_the_end_of_the_track_holds_its_last_sample() {
        let mut requests = FrameRequests::new(0);
        let mut stream = refusing_stream();
        for frame in 0..460u32 {
            let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
            answers.extend(stream.run(&mut requests));
            assert_eq!(
                answers,
                [(0, Some(frame.min(44) as usize))],
                "frame {frame}"
            );
        }
        assert_eq!(
            stream.seeks, 2,
            "the first request and the one refused seek"
        );
    }

    #[test]
    fn an_export_that_starts_past_the_end_of_the_track_gets_its_last_sample() {
        for start in [150u32, 1000] {
            let mut requests = FrameRequests::new(0);
            let mut stream = refusing_stream();
            requests.request(start, 0);
            assert_eq!(stream.run(&mut requests), [(0, Some(44))], "from {start}");
            assert_eq!(stream.seeks, 2, "one refused, one to the last sample");
            let reads = stream.reads;
            for frame in start + 1..start + 200 {
                let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
                answers.extend(stream.run(&mut requests));
                assert_eq!(answers, [(0, Some(44))], "frame {frame}");
            }
            assert_eq!((stream.seeks, stream.reads), (2, reads));
        }
    }

    #[test]
    fn a_cut_to_past_the_end_of_the_track_gets_its_last_sample() {
        let mut requests = FrameRequests::new(0);
        let mut stream = refusing_stream();
        requests.request(10, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(10))]);
        requests.request(150, 1);
        assert_eq!(stream.run(&mut requests), [(1, Some(44))]);
        assert_eq!(requests.request(151, 2), Some((2, Some(44))));
        assert_eq!(requests.request(20, 3), Some((3, Some(20))));
        requests.request(44, 4);
        assert_eq!(stream.run(&mut requests), [(4, Some(44))]);
    }

    #[test]
    fn samples_past_the_scanned_end_of_the_track_move_the_end() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..47, 15);
        stream.seek_past_end_fails = true;
        stream.end_reads_as_an_error = true;
        stream.track_last_frame = Some(44);
        requests.request(150, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(46))]);
        assert_eq!(stream.seeks, 2, "one refused, one to the scanned end");
        let reads = stream.reads;
        for frame in 151..300u32 {
            let mut answers: Vec<_> = requests.request(frame, 0).into_iter().collect();
            answers.extend(stream.run(&mut requests));
            assert_eq!(answers, [(0, Some(46))], "frame {frame}");
        }
        assert_eq!((stream.seeks, stream.reads), (2, reads));
    }

    #[test]
    fn a_refused_seek_to_the_end_of_the_track_answers_from_the_cache() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..200, 30);
        stream.seek_past_end_fails = true;
        stream.end_reads_as_an_error = true;
        stream.track_last_frame = Some(199);
        requests.request(10, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(10))]);
        requests.request(500, 1);
        assert!(
            stream
                .step(&mut requests)
                .is_some_and(|refused| refused.is_empty())
        );
        stream.fail_next_seek = true;
        assert_eq!(stream.run(&mut requests), [(1, Some(11))]);
        assert_eq!(stream.seeks, 3);
        requests.request(501, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(199))]);
        assert_eq!(stream.seeks, 4);
    }

    #[test]
    fn a_refused_seek_without_a_container_end_answers_from_the_cache() {
        let mut requests = FrameRequests::new(0);
        let mut stream = refusing_stream();
        stream.track_last_frame = None;
        requests.request(150, 0);
        assert_eq!(stream.run(&mut requests), [(0, None)]);
        requests.request(10, 1);
        assert_eq!(stream.run(&mut requests), [(1, Some(10))]);
        requests.request(150, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(11))]);
    }

    #[test]
    fn a_failed_seek_inside_the_track_answers_from_the_cache() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..400, 30);
        stream.track_last_frame = Some(399);
        requests.request(10, 0);
        assert_eq!(stream.run(&mut requests), [(0, Some(10))]);
        requests.request(300, 1);
        stream.fail_next_seek = true;
        assert_eq!(stream.run(&mut requests), [(1, Some(11))]);
        requests.request(300, 2);
        assert_eq!(stream.run(&mut requests), [(2, Some(300))]);
    }

    #[test]
    fn a_seek_that_reads_nothing_is_not_answered_when_the_container_has_no_end() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        requests.request(200, 0);
        assert_eq!(stream.run(&mut requests), [(0, None)]);
        assert_eq!(stream.seeks, 1);
    }

    // The seek to the container's last sample reads nothing either.
    #[test]
    fn a_container_end_the_decoder_cannot_read_is_tried_once() {
        let mut requests = FrameRequests::new(0);
        let mut stream = FakeStream::new(0..10, 5);
        stream.seek_past_end_reads_nothing = true;
        stream.track_last_frame = Some(50);
        requests.request(200, 0);
        assert_eq!(stream.run(&mut requests), [(0, None)]);
        assert_eq!(stream.seeks, 2);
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
}
