use super::{
    CachedFrame, DecoderInput, FRAME_CACHE_SIZE, FrameConverter, MAX_FRAME_CACHE_BYTES,
    OutputFrame, restart_for_exact_frame,
};
use crate::decoder::{
    DecodedFrame, in_requested_cell, matches_presentation_time, presented_by, pts_secs,
    pts_to_frame,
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
    moved_backwards: bool,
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
        let before_cache = !self.at_start
            && self
                .frames
                .front()
                .is_some_and(|sample| !request.includes(sample.secs));
        self.moved_backwards |= before_cache;
        if self.needs_seek
            || self.cut.is_some_and(|end| request.end > end)
            || before_cache
            || (!self.eof
                && self
                    .frames
                    .back()
                    .map(|sample| sample.secs)
                    .is_some_and(|secs| {
                        (f64::from(request.seek_time()) - secs) * f64::from(request.fps)
                            > FRAME_CACHE_SIZE as f64
                    }))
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
                None,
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
        // Keep the first picture assigned to a grid cell unless a picture
        // from that cell is already on screen. Never round across a cut.
        let index = if self.frames.get(next).is_some_and(|sample| {
            sample.secs < request.end
                && (sample.verified_start
                    || (in_requested_cell(sample.secs, request.time, request.fps)
                        && current.is_some_and(|index| {
                            !in_requested_cell(self.frames[index].secs, request.time, request.fps)
                        })))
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
            // Forward reads need only the current picture and its successor. A repeat
            // behind that pair restores the longer history for subsequent passes.
            if !self.moved_backwards && self.frames.len() == 2 {
                self.frames.pop_front();
                self.at_start = false;
            }
            let Some(next) = iter.next() else {
                self.eof = true;
                break;
            };
            let frame = next.map_err(|error| error.to_string())?;
            let pts = frame.pts().ok_or("Missing video sample timestamp")?;
            let secs = pts_secs(pts, time_base);
            if frame.is_corrupt()
                || !secs.is_finite()
                || self
                    .frames
                    .back()
                    .map(|sample| sample.secs)
                    .is_some_and(|prev| prev > secs)
            {
                return Err("Corrupt or out-of-order video sample".to_string());
            }
            self.frames.push_back(ClipSample {
                secs,
                verified_start: self.frames.is_empty() && Some(secs) == self.opening_secs,
                frame: CachedFrame::Raw {
                    frame,
                    number: pts_to_frame(pts, time_base, request.fps),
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
