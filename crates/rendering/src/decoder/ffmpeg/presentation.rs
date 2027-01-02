use super::{
    CachedFrame, DecoderInput, FRAME_CACHE_SIZE, FrameConverter, MAX_FRAME_CACHE_BYTES,
    OutputFrame, restart_for_exact_frame,
};
use crate::decoder::{
    DecodedFrame, matches_presentation_time, prefer_next_clip_sample, presented_by, pts_secs,
};
use cap_video_decode::FFmpegDecoder;
use std::collections::VecDeque;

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

// A rounded frame number is not a sample identity. Keep a contiguous run of
// samples in presentation order so a repeat can select either side of a cut.
#[derive(Default)]
pub(super) struct ClipSamples {
    frames: VecDeque<ClipSample>,
    opening_secs: Option<f64>,
    cut: Option<f64>,
    at_start: bool,
    eof: bool,
    active: bool,
    needs_seek: bool,
}

impl ClipSamples {
    pub fn new(first: Option<&OutputFrame>, cached: Option<&CachedFrame>) -> Self {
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
            ..Self::default()
        }
    }

    pub fn leave(&mut self) -> bool {
        let was_active = self.active;
        self.frames.clear();
        self.needs_seek = true;
        self.active = false;
        was_active
    }

    pub fn read(
        &mut self,
        name: &str,
        input: &DecoderInput,
        decoder: &mut FFmpegDecoder,
        converter: &mut FrameConverter,
        request: ClipRequest,
    ) -> Result<DecodedFrame, String> {
        self.active = true;
        let mut seek_time = request.seek_time();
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
                        (f64::from(seek_time) - secs) * f64::from(request.fps)
                            > FRAME_CACHE_SIZE as f64
                    }))
        {
            self.seek(decoder, seek_time)?;
        }

        let mut result = self.advance(decoder, request);
        // MP4 seeks can land on a keyframe whose decode time precedes the
        // request but whose presentation time follows it. Retry once with
        // a second of preroll so we can decode the preceding picture.
        if result.is_ok()
            && seek_time > 0.0
            && self
                .frames
                .front()
                .is_some_and(|sample| !sample.verified_start && !request.includes(sample.secs))
        {
            seek_time = (seek_time - 1.0).max(0.0);
            self.seek(decoder, seek_time)?;
            result = self.advance(decoder, request);
        }

        if let Err(error) = result {
            tracing::warn!(name, %error, "Retrying clip sample after decode failure");
            self.begin_seek();
            let mut hardware = decoder.is_hardware_accelerated();
            restart_for_exact_frame(name, input, None, decoder, &mut hardware, seek_time)?;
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
        Ok(answer)
    }

    fn seek(&mut self, decoder: &mut FFmpegDecoder, time: f32) -> Result<(), String> {
        self.begin_seek();
        decoder.reset(time).map_err(|error| error.to_string())?;
        self.needs_seek = false;
        Ok(())
    }

    fn begin_seek(&mut self) {
        self.frames.clear();
        self.at_start = false;
        self.cut = None;
        self.eof = false;
        self.needs_seek = true;
    }

    fn advance(&mut self, decoder: &mut FFmpegDecoder, request: ClipRequest) -> Result<(), String> {
        // The software codec can reset its time base to 0/1 after the first packet.
        let time_base = request.time_base;
        let mut iter = decoder.frames();
        if let Some(end) = self.cut {
            iter.stop_before(time_base, end);
        }
        while !self.eof {
            if let Some(last) = self.frames.back().map(|sample| sample.secs)
                && (!request.includes(last)
                    || matches_presentation_time(last, request.time, request.fps))
            {
                break;
            }
            let Some(next) = iter.next() else {
                self.eof = true;
                break;
            };
            let frame = next.map_err(|error| error.to_string())?;
            let pts = frame.pts().ok_or("Missing video sample timestamp")?;
            let mut secs = pts_secs(pts, time_base);
            if frame.is_corrupt() || !secs.is_finite() {
                return Err("Corrupt or out-of-order video sample".to_string());
            }
            if let Some(prev) = self.frames.back().map(|sample| sample.secs)
                && prev > secs
            {
                if !is_tick_reorder(prev - secs, time_base, request.fps) {
                    return Err("Corrupt or out-of-order video sample".to_string());
                }
                // Keep `frames` sorted for the partition_point lookup in `read`.
                secs = prev;
            }
            self.frames.push_back(ClipSample {
                secs,
                verified_start: self.frames.is_empty() && Some(secs) == self.opening_secs,
                frame: CachedFrame::Raw {
                    frame,
                    number: (secs * f64::from(request.fps)).round() as u32,
                    presentation_secs: secs,
                },
            });
            while self.frames.len() > 2
                && (self.frames.len() > 8
                    || self
                        .frames
                        .iter()
                        .map(|sample| sample.frame.estimated_bytes())
                        .sum::<usize>()
                        > MAX_FRAME_CACHE_BYTES)
            {
                self.frames.pop_front();
                self.at_start = false;
            }
        }
        Ok(())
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

    #[test]
    fn seek_before_a_keyframe_with_a_composition_offset_reads_the_previous_picture() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../video-decode/tests/fixtures/h264-varying-composition-offset.mp4");
        let mut decoder = FFmpegDecoder::new(fixture.clone(), None).unwrap();
        let request = ClipRequest {
            time: 59.0 / 30.0,
            end: 2.0,
            fps: 30,
            time_base: decoder.decoder().time_base(),
        };
        let input = DecoderInput::Ordinary(fixture);
        let mut converter = FrameConverter::new();
        let mut clips = ClipSamples::default();
        let expected = clips
            .read("screen", &input, &mut decoder, &mut converter, request)
            .unwrap();

        // The next keyframe decodes at 1.5s but is only presented at the cut (2s).
        clips.leave();
        let actual = clips
            .read("screen", &input, &mut decoder, &mut converter, request)
            .unwrap();
        assert_eq!(actual.presentation_secs(), expected.presentation_secs());
        assert_eq!(y_rows(&actual), y_rows(&expected));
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
}
