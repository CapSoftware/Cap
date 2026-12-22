use super::{
    CachedFrame, DecoderInput, FRAME_CACHE_SIZE, FrameConverter, MAX_FRAME_CACHE_BYTES,
    ManagedVideoControl, OutputFrame, restart_for_exact_frame,
};
use crate::decoder::{
    DecodedFrame, matches_presentation_time, prefer_next_clip_sample, presented_by, pts_secs,
};
use cap_video_decode::FFmpegDecoder;
use std::{collections::VecDeque, sync::Arc, time::Duration};

pub(super) const DEFAULT_CLIP_READAHEAD_FRAMES: usize = 6;
const MAX_CLIP_READAHEAD_FRAMES: usize = 16;
pub(super) const CLIP_READAHEAD_MAX_BYTES: usize = 96 * 1024 * 1024;
pub(super) const CLIP_READAHEAD_IDLE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub(super) struct ClipReadaheadConfig {
    pub max_frames: usize,
    pub max_bytes: usize,
    pub idle_timeout: Duration,
}

impl Default for ClipReadaheadConfig {
    fn default() -> Self {
        Self {
            max_frames: DEFAULT_CLIP_READAHEAD_FRAMES,
            max_bytes: CLIP_READAHEAD_MAX_BYTES,
            idle_timeout: CLIP_READAHEAD_IDLE_TIMEOUT,
        }
    }
}

impl ClipReadaheadConfig {
    pub fn from_env() -> Self {
        let max_frames = std::env::var("CAP_CLIP_READAHEAD")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(DEFAULT_CLIP_READAHEAD_FRAMES)
            .min(MAX_CLIP_READAHEAD_FRAMES);
        Self {
            max_frames,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ClipRequest {
    pub time: f32,
    pub end: f64,
    pub fps: u32,
    pub time_base: ffmpeg::Rational,
}

impl ClipRequest {
    fn includes(self, secs: f64) -> bool {
        secs < self.end && presented_by(secs, self.time, self.fps)
    }

    /// Whether no sample after the one at `secs` can answer this request.
    fn ends_at(self, secs: f64) -> bool {
        !self.includes(secs) || matches_presentation_time(secs, self.time, self.fps)
    }

    fn seek_time(self) -> f32 {
        self.time.min(self.end as f32).max(0.0)
    }
}

/// A writer that repairs a non-increasing dts by one tick, and raises the pts
/// to match, gives each repaired packet one more tick than the last in decode
/// order. H.264 and HEVC reorder at most 16 pictures, so B-frames swapped
/// this way end up fewer than 16 ticks out of display order.
const MAX_REORDER_TICKS: i64 = 16;

/// Whether a sample `step` seconds before the one ahead of it is that kind of
/// swap, to be read as the same moment, rather than a damaged stream. A
/// coarse time base never stretches this to half a frame at the requested
/// rate.
fn is_tick_reorder(step: f64, time_base: ffmpeg::Rational, fps: u32) -> bool {
    let ticks = (step / pts_secs(1, time_base)).round();
    if !(0.0..=MAX_REORDER_TICKS as f64).contains(&ticks) {
        return false;
    }
    // Whole ticks against half a frame: ticks * num / den < 1 / (2 * fps).
    fps == 0
        || 2 * ticks as i128 * i128::from(time_base.numerator()) * i128::from(fps)
            < i128::from(time_base.denominator())
}

struct ClipSample {
    secs: f64,
    verified_start: bool,
    frame: CachedFrame,
}

struct PrefetchedClipSample {
    secs: f64,
    frame: CachedFrame,
}

// A rounded frame number is not a sample identity. Keep a contiguous run of
// samples in presentation order so a repeat can select either side of a cut.
// Speculative read-ahead stays staged in `readahead` and is consumed by
// `advance` in exact presentation order so sample selection is bit-identical
// to synchronous decoding.
pub(super) struct ClipSamples {
    frames: VecDeque<ClipSample>,
    readahead: VecDeque<PrefetchedClipSample>,
    opening_secs: Option<f64>,
    cut: Option<f64>,
    last_clip_end: Option<f64>,
    keep_from_index: usize,
    readahead_config: ClipReadaheadConfig,
    at_start: bool,
    eof: bool,
    readahead_eof: bool,
    readahead_error: Option<String>,
    active: bool,
    needs_seek: bool,
    readahead_paused: bool,
    decoder_diverged: bool,
}

impl Default for ClipSamples {
    fn default() -> Self {
        Self {
            frames: VecDeque::new(),
            readahead: VecDeque::new(),
            opening_secs: None,
            cut: None,
            last_clip_end: None,
            keep_from_index: 0,
            readahead_config: ClipReadaheadConfig::default(),
            at_start: false,
            eof: false,
            readahead_eof: false,
            readahead_error: None,
            active: false,
            needs_seek: false,
            readahead_paused: true,
            decoder_diverged: false,
        }
    }
}

impl ClipSamples {
    pub fn new(
        first: Option<&OutputFrame>,
        cached: Option<&CachedFrame>,
        readahead_config: ClipReadaheadConfig,
    ) -> Self {
        let sample = first
            .and_then(|first| first.frame.presentation)
            .zip(cached)
            .map(|(sample, frame)| ClipSample {
                secs: sample.secs,
                verified_start: sample.verified_start,
                frame: frame.clone(),
            });
        Self {
            opening_secs: sample
                .as_ref()
                .filter(|sample| sample.verified_start)
                .map(|sample| sample.secs),
            eof: sample.is_none(),
            frames: sample.into_iter().collect(),
            at_start: true,
            readahead_config,
            ..Self::default()
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn idle_timeout(&self) -> Duration {
        self.readahead_config.idle_timeout
    }

    pub fn has_readahead(&self) -> bool {
        !self.readahead.is_empty() || self.readahead_eof || self.readahead_error.is_some()
    }

    #[cfg(test)]
    pub(super) fn with_config(readahead_config: ClipReadaheadConfig) -> Self {
        Self {
            readahead_config,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn readahead_len(&self) -> usize {
        self.readahead.len()
    }

    #[cfg(test)]
    pub(super) fn frames_len(&self) -> usize {
        self.frames.len()
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        self.frames_bytes().saturating_add(self.readahead_bytes())
    }

    pub fn leave(&mut self) -> bool {
        let was_active = self.active;
        self.frames.clear();
        self.clear_readahead();
        self.last_clip_end = None;
        self.keep_from_index = 0;
        self.needs_seek = true;
        self.active = false;
        self.readahead_paused = true;
        self.decoder_diverged = false;
        was_active
    }

    pub fn drop_readahead_on_idle(&mut self) {
        if !self.readahead.is_empty() || self.readahead_error.is_some() {
            self.clear_readahead();
            self.decoder_diverged = true;
        } else if self.readahead_eof {
            // Logical cursor did not move past any unconsumed frames; keep EOF
            // so resuming past EOF still returns the retained last frame.
            self.eof = true;
            self.readahead_eof = false;
        }
        while self.keep_from_index > 0 && self.frames.len() > 1 {
            self.frames.pop_front();
            self.keep_from_index -= 1;
            self.at_start = false;
        }
        self.readahead_paused = true;
    }

    pub fn can_readahead(&self) -> bool {
        if !self.active
            || self.readahead_config.max_frames == 0
            || self.readahead_paused
            || self.needs_seek
            || self.decoder_diverged
            || self.eof
            || self.readahead_eof
            || self.readahead_error.is_some()
            || self.readahead.len() >= self.readahead_config.max_frames
        {
            return false;
        }
        let Some(clip_end) = self.last_clip_end else {
            return false;
        };
        if clip_end.is_nan() {
            return false;
        }
        let newest_secs = self
            .readahead
            .back()
            .map(|sample| sample.secs)
            .or_else(|| self.frames.back().map(|sample| sample.secs));
        if newest_secs.is_some_and(|secs| secs >= clip_end) {
            return false;
        }
        let min_bytes = self
            .retained_frames_bytes()
            .saturating_add(self.readahead_bytes())
            .saturating_add(self.estimated_next_frame_bytes());
        min_bytes <= self.readahead_config.max_bytes
    }

    pub fn readahead_one(
        &mut self,
        decoder: &mut FFmpegDecoder,
        converter: &mut FrameConverter,
        time_base: ffmpeg::Rational,
        fps: u32,
    ) {
        if !self.can_readahead() {
            return;
        }
        let est_next_bytes = self.estimated_next_frame_bytes();
        while self.keep_from_index > 0
            && self.frames.len() > 1
            && self
                .frames_bytes()
                .saturating_add(self.readahead_bytes())
                .saturating_add(est_next_bytes)
                > self.readahead_config.max_bytes
        {
            self.frames.pop_front();
            self.keep_from_index -= 1;
            self.at_start = false;
        }

        let mut iter = decoder.frames();
        if let Some(end) = self.cut {
            iter.stop_before(time_base, end);
        }
        let Some(next) = iter.next() else {
            self.readahead_eof = true;
            return;
        };
        let frame = match next {
            Ok(frame) => frame,
            Err(error) => {
                self.readahead_error = Some(error.to_string());
                return;
            }
        };
        let Some(pts) = frame.pts() else {
            self.readahead_error = Some("Missing video sample timestamp".to_string());
            return;
        };
        let secs = pts_secs(pts, time_base);
        if frame.is_corrupt() || !secs.is_finite() {
            self.readahead_error = Some("Corrupt or out-of-order video sample".to_string());
            return;
        }
        let can_preconvert = can_preconvert_cpu(&frame);
        let mut cache_frame = CachedFrame::Raw {
            frame,
            number: (secs * f64::from(fps)).round() as u32,
            presentation_secs: secs,
        };
        if can_preconvert {
            cache_frame.produce(converter);
        }
        let actual_bytes = cache_frame.estimated_bytes();
        while self.keep_from_index > 0
            && self.frames.len() > 1
            && self
                .frames_bytes()
                .saturating_add(self.readahead_bytes())
                .saturating_add(actual_bytes)
                > self.readahead_config.max_bytes
        {
            self.frames.pop_front();
            self.keep_from_index -= 1;
            self.at_start = false;
        }
        if self
            .frames_bytes()
            .saturating_add(self.readahead_bytes())
            .saturating_add(actual_bytes)
            > self.readahead_config.max_bytes
        {
            self.decoder_diverged = true;
            self.readahead_paused = true;
            return;
        }
        self.readahead.push_back(PrefetchedClipSample {
            secs,
            frame: cache_frame,
        });
    }

    pub fn read(
        &mut self,
        name: &str,
        input: &DecoderInput,
        decoder: &mut FFmpegDecoder,
        converter: &mut FrameConverter,
        managed: Option<&Arc<ManagedVideoControl>>,
        request: ClipRequest,
    ) -> Result<DecodedFrame, String> {
        self.active = true;
        self.readahead_paused = true;
        if self.needs_seek
            || self.cut.is_some_and(|end| request.end > end)
            || (!self.at_start
                && self
                    .frames
                    .front()
                    .map(|sample| sample.secs)
                    .is_some_and(|secs| !request.includes(secs)))
            || (!self.eof
                && self
                    .frames
                    .back()
                    .map(|sample| sample.secs)
                    .is_some_and(|secs| {
                        (f64::from(request.seek_time()) - secs) * f64::from(request.fps)
                            > FRAME_CACHE_SIZE as f64
                    }))
            || (self.decoder_diverged
                && !self.frames_satisfy(request)
                && !self.readahead_satisfies(request))
        {
            self.begin_seek();
            decoder
                .reset(request.seek_time())
                .map_err(|error| error.to_string())?;
            self.needs_seek = false;
        }

        if let Err(error) = self.advance(decoder, request) {
            tracing::warn!(name, %error, "Retrying clip sample after decode failure");
            self.begin_seek();
            let mut hardware = decoder.is_hardware_accelerated();
            restart_for_exact_frame(
                name,
                input,
                managed,
                decoder,
                &mut hardware,
                request.seek_time(),
            )?;
            self.cut = Some(request.end);
            if let Err(error) = self.advance(decoder, request) {
                // The usual seek margin can land inside a damaged GOP immediately before a clean keyframe.
                self.begin_seek();
                self.cut = Some(request.end);
                decoder
                    .retry_at_keyframe(request.seek_time())
                    .map_err(|error| error.to_string())?;
                self.advance(decoder, request)?;
                if !self.frames.iter().any(|sample| {
                    sample.secs < request.end
                        && matches_presentation_time(sample.secs, request.time, request.fps)
                }) {
                    return Err(error);
                }
            }
            self.needs_seek = false;
        }
        let next = self
            .frames
            .partition_point(|sample| request.includes(sample.secs));
        let current = next.checked_sub(1);
        let index = if self.frames.get(next).is_some_and(|sample| {
            (sample.verified_start && sample.secs < request.end)
                || prefer_next_clip_sample(
                    current.map(|index| self.frames[index].secs),
                    sample.secs,
                    request.time,
                    request.fps,
                    request.end,
                )
        }) {
            next
        } else {
            current.ok_or("No decoded sample at the requested time")?
        };
        let selected = &mut self.frames[index];
        let mut answer = selected.frame.produce(converter).frame;
        let sample = answer
            .presentation
            .as_mut()
            .ok_or("Missing video sample timestamp")?;
        if sample.damaged || !sample.secs.is_finite() {
            return Err("Invalid sample in clip".to_string());
        }
        sample.verified_start = selected.verified_start;
        sample.verified_clip = true;
        self.keep_from_index = current.unwrap_or(index);
        self.last_clip_end = Some(request.end);
        self.readahead_paused = false;
        Ok(answer)
    }

    fn clear_readahead(&mut self) {
        self.readahead.clear();
        self.readahead_eof = false;
        self.readahead_error = None;
    }

    fn begin_seek(&mut self) {
        self.frames.clear();
        self.clear_readahead();
        self.keep_from_index = 0;
        self.at_start = false;
        self.cut = None;
        self.eof = false;
        self.needs_seek = true;
        self.decoder_diverged = false;
    }

    fn frames_satisfy(&self, request: ClipRequest) -> bool {
        self.eof
            || self
                .frames
                .back()
                .is_some_and(|sample| request.ends_at(sample.secs))
    }

    fn readahead_satisfies(&self, request: ClipRequest) -> bool {
        self.readahead
            .iter()
            .any(|sample| request.ends_at(sample.secs))
    }

    fn frames_bytes(&self) -> usize {
        self.frames
            .iter()
            .map(|sample| sample.frame.estimated_bytes())
            .fold(0usize, usize::saturating_add)
    }

    fn retained_frames_bytes(&self) -> usize {
        self.frames
            .iter()
            .skip(self.keep_from_index)
            .map(|sample| sample.frame.estimated_bytes())
            .fold(0usize, usize::saturating_add)
    }

    fn readahead_bytes(&self) -> usize {
        self.readahead
            .iter()
            .map(|sample| sample.frame.estimated_bytes())
            .fold(0usize, usize::saturating_add)
    }

    fn estimated_next_frame_bytes(&self) -> usize {
        self.readahead
            .back()
            .map(|sample| sample.frame.estimated_bytes())
            .or_else(|| {
                self.frames
                    .back()
                    .map(|sample| sample.frame.estimated_bytes())
            })
            .unwrap_or(0)
    }

    fn push_sample(
        &mut self,
        mut secs: f64,
        mut cached_frame: CachedFrame,
        request: ClipRequest,
    ) -> Result<(), String> {
        if let Some(prev) = self.frames.back().map(|sample| sample.secs)
            && prev > secs
        {
            if !is_tick_reorder(prev - secs, request.time_base, request.fps) {
                return Err("Corrupt or out-of-order video sample".to_string());
            }
            // Keep `frames` sorted for the partition_point lookup in `read`.
            secs = prev;
            cached_frame.set_presentation((secs * f64::from(request.fps)).round() as u32, secs);
        }
        self.frames.push_back(ClipSample {
            secs,
            verified_start: self.frames.is_empty() && Some(secs) == self.opening_secs,
            frame: cached_frame,
        });
        while self.frames.len() > 2
            && (self.frames.len() > 8 || self.frames_bytes() > MAX_FRAME_CACHE_BYTES)
        {
            self.frames.pop_front();
            self.keep_from_index = self.keep_from_index.saturating_sub(1);
            self.at_start = false;
        }
        Ok(())
    }

    fn advance(&mut self, decoder: &mut FFmpegDecoder, request: ClipRequest) -> Result<(), String> {
        while !self.eof && !self.frames_satisfy(request) {
            if let Some(prefetched) = self.readahead.pop_front() {
                self.push_sample(prefetched.secs, prefetched.frame, request)?;
            } else if self.readahead_eof {
                self.readahead_eof = false;
                self.eof = true;
                return Ok(());
            } else if let Some(error) = self.readahead_error.take() {
                return Err(error);
            } else {
                break;
            }
        }
        if self.eof || self.frames_satisfy(request) {
            return Ok(());
        }
        if self.decoder_diverged {
            return Err("Clip read-ahead ended before the requested sample".to_string());
        }

        // The software codec can reset its time base to 0/1 after the first packet.
        let time_base = request.time_base;
        let mut iter = decoder.frames();
        if let Some(end) = self.cut {
            iter.stop_before(time_base, end);
        }
        while !self.eof && !self.frames_satisfy(request) {
            let Some(next) = iter.next() else {
                self.eof = true;
                break;
            };
            let frame = next.map_err(|error| error.to_string())?;
            let pts = frame.pts().ok_or("Missing video sample timestamp")?;
            let secs = pts_secs(pts, time_base);
            if frame.is_corrupt() || !secs.is_finite() {
                return Err("Corrupt or out-of-order video sample".to_string());
            }
            self.push_sample(
                secs,
                CachedFrame::Raw {
                    frame,
                    number: (secs * f64::from(request.fps)).round() as u32,
                    presentation_secs: secs,
                },
                request,
            )?;
        }
        Ok(())
    }
}

fn can_preconvert_cpu(frame: &ffmpeg::frame::Video) -> bool {
    let format = frame.format();
    if frame.width() == 0 || frame.height() == 0 || format == ffmpeg::format::Pixel::None {
        return false;
    }
    let raw_fmt: ffmpeg::ffi::AVPixelFormat = format.into();
    unsafe {
        let desc = ffmpeg::ffi::av_pix_fmt_desc_get(raw_fmt);
        if desc.is_null() || ((*desc).flags & (ffmpeg::ffi::AV_PIX_FMT_FLAG_HWACCEL as u64)) != 0 {
            return false;
        }
        ffmpeg::ffi::sws_isSupportedInput(raw_fmt) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn tick_reorders_are_a_few_ticks_and_under_half_a_frame() {
        let reorder = |den: i32, prev: i64, pts: i64, fps: u32| {
            let time_base = ffmpeg::Rational::new(1, den);
            is_tick_reorder(
                pts_secs(prev, time_base) - pts_secs(pts, time_base),
                time_base,
                fps,
            )
        };
        assert!(reorder(90_000, 9002, 9001, 30));
        assert!(reorder(90_000, 900_016, 900_000, 60));
        assert!(!reorder(90_000, 900_017, 900_000, 60));
        assert!(reorder(90_000, 9002, 9001, 0));
        assert!(!reorder(90_000, 9017, 9000, 0));
        // 16 ticks of 1/600 s pass half a 60 fps frame: the frame wins.
        assert!(reorder(600, 604, 600, 60));
        assert!(!reorder(600, 605, 600, 60));
        // One tick is half a frame, or a whole one: always damage.
        assert!(!reorder(60, 31, 30, 30));
        assert!(!reorder(30, 31, 30, 30));
    }

    // `push_sample` can raise a queued time by a few ticks after
    // `readahead_satisfies` accepted it; a later time must stay accepted.
    #[test]
    fn a_later_sample_still_ends_a_request() {
        for fps in [0, 24, 30, 60] {
            for step in (0..400).step_by(20) {
                let request = ClipRequest {
                    time: step as f32 * 0.0037,
                    end: 1.1,
                    fps,
                    time_base: ffmpeg::Rational::new(1, 90_000),
                };
                let mut ended = false;
                for ticks in 0..135_000 {
                    let ends = request.ends_at(pts_secs(ticks, request.time_base));
                    assert!(
                        ends || !ended,
                        "fps={fps} time={} pts={ticks}",
                        request.time
                    );
                    ended = ends;
                }
            }
        }
    }

    fn y_rows(frame: &DecodedFrame) -> Vec<u8> {
        let stride = frame.y_stride() as usize;
        let width = frame.width() as usize;
        frame
            .y_plane()
            .unwrap()
            .chunks(stride)
            .take(frame.height() as usize)
            .flat_map(|row| row[..width].iter().copied())
            .collect()
    }

    // Decoder output of the fixture, in 1/90000 ticks: 0, 9002, 9001, 19500,
    // 24000, then 3000 apart. The B-frame pair is laid out like the screen
    // track in #5771: pts = dts = last dts + 1, + 2 in decode order.
    #[test]
    fn a_b_frame_one_tick_out_of_order_still_reads_every_frame() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../video-decode/tests/fixtures/h264-one-tick-backward-pts.mp4");

        let mut reference = cap_video_decode::FFmpegDecoder::new(fixture.clone(), None).unwrap();
        let mut converter = FrameConverter::new();
        let expected: Vec<(i64, Vec<u8>)> = reference
            .frames()
            .map(Result::unwrap)
            .map(|frame| {
                let pts = frame.pts().unwrap();
                let decoded = CachedFrame::Raw {
                    frame,
                    number: 0,
                    presentation_secs: 0.0,
                }
                .produce(&mut converter)
                .frame;
                (pts, y_rows(&decoded))
            })
            .collect();
        let pts: Vec<i64> = expected.iter().take(5).map(|(pts, _)| *pts).collect();
        assert_eq!(pts, [0, 9002, 9001, 19500, 24000]);

        let input = DecoderInput::Ordinary(fixture.clone());
        let mut decoder = cap_video_decode::FFmpegDecoder::new(fixture, None).unwrap();
        let time_base = decoder.decoder().time_base();
        assert_eq!(time_base, ffmpeg::Rational::new(1, 90_000));
        let mut clips = ClipSamples::default();
        let fps = 30;
        let mut shown = Vec::new();
        for index in 0..34u32 {
            let time = index as f32 / fps as f32;
            let frame = clips
                .read(
                    "screen",
                    &input,
                    &mut decoder,
                    &mut converter,
                    None,
                    ClipRequest {
                        time,
                        end: 10.0,
                        fps,
                        time_base,
                    },
                )
                .unwrap_or_else(|error| panic!("frame {index}: {error}"));
            let secs = frame.presentation_secs().unwrap();
            let rows = y_rows(&frame);
            let source = expected
                .iter()
                .position(|(_, expected)| *expected == rows)
                .unwrap_or_else(|| panic!("frame {index} matches no decoded picture"));
            shown.push((secs, source));
        }

        assert!(shown.windows(2).all(|pair| pair[0].0 <= pair[1].0));
        assert!(shown.windows(2).all(|pair| pair[0].1 <= pair[1].1));
        // Both pictures of the swapped pair reach the screen, in display order.
        assert!(shown.iter().any(|(_, source)| *source == 1));
        assert!(shown.iter().any(|(_, source)| *source == 2));
        assert_eq!(shown.last().unwrap().1, expected.len() - 1);
    }

    #[test]
    fn a_discarded_sample_seeks_only_once_a_request_needs_it() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../video-decode/tests/fixtures/h264-one-tick-backward-pts.mp4");
        let input = DecoderInput::Ordinary(fixture.clone());
        let fps = 30;
        let queued = 3;

        let read_all = |discard_after_queue: bool| {
            let mut decoder = cap_video_decode::FFmpegDecoder::new(fixture.clone(), None).unwrap();
            let time_base = decoder.decoder().time_base();
            let mut converter = FrameConverter::new();
            let mut clips = ClipSamples::with_config(ClipReadaheadConfig {
                max_frames: queued,
                ..ClipReadaheadConfig::default()
            });
            // The fixture is evenly spaced from its fifth picture on.
            (10..24u32)
                .map(|index| {
                    let frame = clips
                        .read(
                            "screen",
                            &input,
                            &mut decoder,
                            &mut converter,
                            None,
                            ClipRequest {
                                time: index as f32 / fps as f32,
                                end: 10.0,
                                fps,
                                time_base,
                            },
                        )
                        .unwrap_or_else(|error| panic!("frame {index}: {error}"));
                    if discard_after_queue {
                        match index {
                            10 => {
                                while clips.can_readahead() {
                                    clips.readahead_one(
                                        &mut decoder,
                                        &mut converter,
                                        time_base,
                                        fps,
                                    );
                                }
                                assert_eq!(clips.readahead_len(), queued);
                                decoder.frames().next().unwrap().unwrap();
                                clips.decoder_diverged = true;
                            }
                            11..=13 => {
                                assert_eq!(clips.readahead_len(), 13 - index as usize);
                                assert!(clips.decoder_diverged, "frame {index} did not seek");
                            }
                            14 => assert!(!clips.decoder_diverged, "the lost sample seeks"),
                            _ => {}
                        }
                    }
                    (frame.presentation_secs().unwrap(), y_rows(&frame))
                })
                .collect::<Vec<_>>()
        };

        assert!(read_all(true) == read_all(false));
    }
}
