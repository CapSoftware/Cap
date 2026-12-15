use std::collections::VecDeque;

use cap_media_info::AudioInfo;
use ffmpeg::software::resampling;

fn plane_layout(format: ffmpeg::format::Sample, channels: usize) -> (usize, usize) {
    if format.is_packed() {
        (1, format.bytes() * channels)
    } else {
        (channels, format.bytes())
    }
}

fn fill_silence(
    frame: &mut ffmpeg::frame::Audio,
    planes: usize,
    start_sample: usize,
    end_sample: usize,
    bytes_per_sample: usize,
) {
    let start = start_sample * bytes_per_sample;
    let end = end_sample * bytes_per_sample;
    for plane in 0..planes {
        frame.data_mut(plane)[start..end].fill(0);
    }
}

/// Consumes audio frames, resmaples them, buffers the results,
/// and allows retrieving new frames of any size.
/// When retrieving new frames via `get_frame`, silence will be accounted
/// for if the requested frame size is larger than the latest buffered frame,
/// ensuring that the resulting frame's PTS is always accurate.
pub struct BufferedResampler {
    resampler: ffmpeg::software::resampling::Context,
    spans: VecDeque<(i64, usize)>,
    planes: Vec<VecDeque<u8>>,
    scratch_resampled: ffmpeg::frame::Audio,
    last_buffered_end: Option<i64>,
    // used to account for cases where pts is rounded down instead of up
    min_next_pts: Option<i64>,
}

impl BufferedResampler {
    pub fn new(from: AudioInfo, to: AudioInfo) -> Result<Self, ffmpeg::Error> {
        let resampler = ffmpeg::software::resampler(
            (from.sample_format, from.channel_layout(), from.sample_rate),
            (to.sample_format, to.channel_layout(), to.sample_rate),
        )?;

        let (plane_count, bytes_per_sample) =
            plane_layout(to.sample_format, to.channel_layout().channels() as usize);
        let initial_plane_bytes = (to.sample_rate as usize / 4).max(1024) * bytes_per_sample;
        let planes = (0..plane_count)
            .map(|_| VecDeque::with_capacity(initial_plane_bytes))
            .collect();

        Ok(Self {
            resampler,
            spans: VecDeque::with_capacity(8),
            planes,
            scratch_resampled: ffmpeg::frame::Audio::empty(),
            last_buffered_end: None,
            min_next_pts: None,
        })
    }

    fn remaining_samples(&self) -> usize {
        let Some(&(first_pts, first_samples)) = self.spans.front() else {
            return 0;
        };
        let mut pts = first_pts + first_samples as i64;
        let mut remaining_samples = first_samples;

        for &(span_pts, span_samples) in self.spans.iter().skip(1) {
            // Fill in gaps between buffered frames. Non-integer rate ratios
            // (44.1k -> 48k) can round consecutive pts to overlap by a sample,
            // making the difference negative; that is an overlap, not a gap.
            remaining_samples += (span_pts - pts).max(0) as usize;
            remaining_samples += span_samples;
            pts = pts.max(span_pts) + span_samples as i64;
        }

        remaining_samples
    }

    pub fn output(&self) -> resampling::context::Definition {
        *self.resampler.output()
    }

    pub fn input(&self) -> resampling::context::Definition {
        *self.resampler.input()
    }

    fn accepts(&self, frame: &ffmpeg::frame::Audio) -> bool {
        let input = self.resampler.input();
        frame.format() == input.format
            && frame.channel_layout() == input.channel_layout
            && frame.rate() == input.rate
    }

    // A source can change format mid-stream (a device reopening with another
    // config); swr rejects any frame that differs from the input it was built
    // for, so rebuild it for the new input and keep the same output.
    fn rebuild_for(&mut self, frame: &ffmpeg::frame::Audio) -> bool {
        let output = self.output();
        match ffmpeg::software::resampler(
            (frame.format(), frame.channel_layout(), frame.rate()),
            (output.format, output.channel_layout, output.rate),
        ) {
            Ok(resampler) => {
                let previous_rate = self.resampler.input().rate;
                if previous_rate > 0 && frame.rate() > 0 {
                    self.min_next_pts = self.min_next_pts.map(|pts| {
                        (pts as f64 * f64::from(frame.rate()) / f64::from(previous_rate)).round()
                            as i64
                    });
                }
                self.resampler = resampler;
                true
            }
            Err(error) => {
                tracing::warn!(
                    ?error,
                    format = ?frame.format(),
                    channels = frame.channels(),
                    rate = frame.rate(),
                    "Dropping an audio frame no resampler accepts"
                );
                false
            }
        }
    }

    fn push_resampled_frame(&mut self, frame: &ffmpeg::frame::Audio, pts: i64) {
        let skip = self
            .last_buffered_end
            .map_or(0, |end| end.saturating_sub(pts).max(0) as usize)
            .min(frame.samples());
        if skip == frame.samples() {
            return;
        }

        let pts = pts + skip as i64;
        let samples = frame.samples() - skip;
        let (planes, sample_bytes) = plane_layout(frame.format(), frame.channels() as usize);
        let start = skip * sample_bytes;
        let end = start + samples * sample_bytes;

        if self.planes.len() < planes {
            self.planes.resize_with(planes, VecDeque::new);
        }
        for (plane_idx, ring) in self.planes.iter_mut().enumerate().take(planes) {
            ring.extend(&frame.data(plane_idx)[start..end]);
        }

        if let Some((last_pts, last_samples)) = self.spans.back_mut()
            && *last_pts + *last_samples as i64 == pts
        {
            *last_samples += samples;
        } else {
            self.spans.push_back((pts, samples));
        }

        self.last_buffered_end = Some(pts + samples as i64);
    }

    pub fn add_frame(&mut self, mut frame: ffmpeg::frame::Audio) {
        if !self.accepts(&frame) && !self.rebuild_for(&frame) {
            return;
        }

        if let Some(min_next_pts) = self.min_next_pts
            && let Some(pts) = frame.pts()
        {
            frame.set_pts(Some(pts.max(min_next_pts)));
        }

        let pts = frame.pts().unwrap();

        let mut resampled_frame =
            std::mem::replace(&mut self.scratch_resampled, ffmpeg::frame::Audio::empty());

        if let Err(error) = self.resampler.run(&frame, &mut resampled_frame) {
            self.scratch_resampled = resampled_frame;
            tracing::warn!(?error, "Dropping an audio frame the resampler rejected");
            return;
        }

        let resampled_pts =
            (pts as f64 * (resampled_frame.rate() as f64 / frame.rate() as f64)) as i64;

        let mut next_pts = resampled_pts + resampled_frame.samples() as i64;

        self.push_resampled_frame(&resampled_frame, resampled_pts);

        while self.resampler.delay().is_some() {
            resampled_frame.set_samples(0);
            self.resampler.flush(&mut resampled_frame).unwrap();
            let samples = resampled_frame.samples();
            if samples == 0 {
                break;
            }

            self.push_resampled_frame(&resampled_frame, next_pts);

            next_pts += samples as i64;
        }

        self.scratch_resampled = resampled_frame;
        self.min_next_pts = Some(pts + frame.samples() as i64);
    }

    fn read_plane_bytes(ring: &mut VecDeque<u8>, dst: &mut [u8]) {
        let len = dst.len();
        let (first, second) = ring.as_slices();
        let first_len = first.len().min(len);
        dst[..first_len].copy_from_slice(&first[..first_len]);
        if first_len < len {
            let rem = len - first_len;
            dst[first_len..].copy_from_slice(&second[..rem]);
        }
        ring.drain(..len);
    }

    fn get_frame_inner(&mut self, samples: usize) -> Option<ffmpeg::frame::Audio> {
        let output = self.output();

        let mut out_frame =
            ffmpeg::frame::Audio::new(output.format, samples, output.channel_layout);

        let mut samples_already_written = 0;
        let mut current_pts = 0;

        let (planes, bytes_per_sample) =
            plane_layout(output.format, output.channel_layout.channels() as usize);

        while let Some((span_pts, span_samples)) = self.spans.pop_front() {
            if out_frame.pts().is_none() {
                current_pts = span_pts;
                out_frame.set_pts(Some(current_pts));
            }

            if span_pts >= current_pts + samples as i64 {
                self.spans.push_front((span_pts, span_samples));
                fill_silence(
                    &mut out_frame,
                    planes,
                    samples_already_written,
                    samples,
                    bytes_per_sample,
                );
                break;
            }

            if current_pts < span_pts {
                let silence_needed =
                    ((span_pts - current_pts) as usize).min(samples - samples_already_written);

                fill_silence(
                    &mut out_frame,
                    planes,
                    samples_already_written,
                    samples_already_written + silence_needed,
                    bytes_per_sample,
                );

                samples_already_written += silence_needed;
                current_pts += silence_needed as i64;

                if samples_already_written >= samples {
                    self.spans.push_front((span_pts, span_samples));
                    break;
                }
            }

            let samples_to_write = usize::min(span_samples, samples - samples_already_written);
            let dest_start = samples_already_written * bytes_per_sample;
            let dest_end = dest_start + samples_to_write * bytes_per_sample;

            for plane in 0..planes {
                Self::read_plane_bytes(
                    &mut self.planes[plane],
                    &mut out_frame.data_mut(plane)[dest_start..dest_end],
                );
            }

            samples_already_written += samples_to_write;
            current_pts += samples_to_write as i64;

            if samples_to_write < span_samples {
                self.spans.push_front((
                    span_pts + samples_to_write as i64,
                    span_samples - samples_to_write,
                ));
                break;
            }
        }

        Some(out_frame)
    }

    pub fn get_frame(&mut self, samples: usize) -> Option<ffmpeg::frame::Audio> {
        if self.remaining_samples() < samples {
            return None;
        }

        self.get_frame_inner(samples)
    }

    pub fn flush(&mut self, max_samples: usize) -> Option<ffmpeg::frame::Audio> {
        let remaining_samples = self.remaining_samples();
        if remaining_samples == 0 {
            return None;
        }

        self.get_frame_inner(remaining_samples.min(max_samples))
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use ffmpeg::{format, ChannelLayout};

    const IN_RATE: u32 = 100;

    fn create_resampler(out_rate: u32) -> BufferedResampler {
        BufferedResampler::new(
            AudioInfo::new_raw(format::Sample::U8(cap_media_info::Type::Packed), IN_RATE, 1),
            AudioInfo::new_raw(
                format::Sample::U8(cap_media_info::Type::Packed),
                out_rate,
                1,
            ),
        )
        .unwrap()
    }

    fn make_input_frame(samples: usize, pts: i64) -> ffmpeg::frame::Audio {
        let mut frame = ffmpeg::frame::Audio::new(
            cap_media_info::Sample::U8(cap_media_info::Type::Packed),
            samples,
            ChannelLayout::MONO,
        );

        frame.data_mut(0).fill(69);

        frame.set_rate(IN_RATE);
        frame.set_pts(Some(pts));
        frame
    }

    mod resampler {
        use super::*;

        #[test]
        fn sequential_frames() {
            let mut bufferer = create_resampler(200);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 100));

            let sample_sum = bufferer.spans.iter().map(|s| s.1).sum::<usize>();
            assert_eq!(sample_sum, 400);

            let first = bufferer.spans.front().unwrap();
            assert_eq!(first.0, 0);

            let last = bufferer.spans.back().unwrap();
            assert_eq!(last.0 + last.1 as i64, 400);
        }

        #[test]
        fn start_gap() {
            let mut bufferer = create_resampler(200);

            bufferer.add_frame(make_input_frame(100, 100));
            bufferer.add_frame(make_input_frame(100, 200));

            let first = bufferer.spans.front().unwrap();
            assert_eq!(first.0, 200);

            let last = bufferer.spans.back().unwrap();
            assert_eq!(last.0 + last.1 as i64, 600);
        }

        #[test]
        fn middle_gap() {
            let mut bufferer = create_resampler(200);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            let first = bufferer.spans.front().unwrap();
            assert_eq!(first.0, 0);

            let last = bufferer.spans.back().unwrap();
            assert_eq!(last.0 + last.1 as i64, 600);
        }

        #[test]
        fn overlapping_resampled_pts_do_not_duplicate_samples() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.push_resampled_frame(&make_input_frame(100, 0), 0);
            bufferer.push_resampled_frame(&make_input_frame(100, 0), 99);

            assert_eq!(bufferer.remaining_samples(), 199);

            let out_frame = bufferer.get_frame(199).expect("both frames are buffered");
            assert_eq!(out_frame.samples(), 199);
            assert_eq!(out_frame.pts(), Some(0));
        }

        #[test]
        fn overlapping_planar_frames_trim_each_channel() {
            let sample_format = format::Sample::U8(cap_media_info::Type::Planar);
            let info = AudioInfo::new_raw(sample_format, IN_RATE, 2);
            let mut bufferer = BufferedResampler::new(info, info).unwrap();
            let mut first = ffmpeg::frame::Audio::new(sample_format, 4, ChannelLayout::STEREO);
            first.data_mut(0)[..4].copy_from_slice(&[1, 2, 3, 4]);
            first.data_mut(1)[..4].copy_from_slice(&[11, 12, 13, 14]);
            bufferer.push_resampled_frame(&first, 0);

            let mut second = ffmpeg::frame::Audio::new(sample_format, 4, ChannelLayout::STEREO);
            second.data_mut(0)[..4].copy_from_slice(&[4, 5, 6, 7]);
            second.data_mut(1)[..4].copy_from_slice(&[14, 15, 16, 17]);
            bufferer.push_resampled_frame(&second, 3);

            let out = bufferer.get_frame(7).unwrap();
            assert_eq!(out.pts(), Some(0));
            assert_eq!(out.samples(), 7);
            assert_eq!(&out.data(0)[..7], &[1, 2, 3, 4, 5, 6, 7]);
            assert_eq!(&out.data(1)[..7], &[11, 12, 13, 14, 15, 16, 17]);
        }

        #[test]
        fn non_integer_ratio_stream_preserves_duration() {
            // Real-world 44.1k -> 48k with device-sized buffers: pts rounding
            // must neither panic nor lose samples over a sustained stream.
            let mut bufferer = BufferedResampler::new(
                AudioInfo::new_raw(format::Sample::U8(cap_media_info::Type::Packed), 44_100, 1),
                AudioInfo::new_raw(format::Sample::U8(cap_media_info::Type::Packed), 48_000, 1),
            )
            .unwrap();

            let mut total = 0usize;
            let mut next_pts = None;
            for k in 0..64i64 {
                let mut frame = ffmpeg::frame::Audio::new(
                    cap_media_info::Sample::U8(cap_media_info::Type::Packed),
                    1024,
                    ChannelLayout::MONO,
                );
                frame.data_mut(0).fill(69);
                frame.set_rate(44_100);
                frame.set_pts(Some(k * 1024));
                bufferer.add_frame(frame);
                while let Some(out) = bufferer.get_frame(960) {
                    if let Some(expected) = next_pts {
                        assert!(out.pts().unwrap() >= expected);
                    }
                    next_pts = Some(out.pts().unwrap() + out.samples() as i64);
                    total += out.samples();
                }
            }
            while let Some(out) = bufferer.flush(960) {
                if let Some(expected) = next_pts {
                    assert!(out.pts().unwrap() >= expected);
                }
                next_pts = Some(out.pts().unwrap() + out.samples() as i64);
                total += out.samples();
            }

            let expected = (64.0 * 1024.0 * 48_000.0 / 44_100.0) as isize;
            assert!(
                ((total as isize) - expected).abs() < 4,
                "drained {total} output samples, expected about {expected}"
            );
        }
    }

    mod input_changes {
        use super::*;

        fn frame(
            format: format::Sample,
            channels: i32,
            rate: u32,
            samples: usize,
            pts: i64,
        ) -> ffmpeg::frame::Audio {
            let mut frame =
                ffmpeg::frame::Audio::new(format, samples, ChannelLayout::default(channels));
            frame.set_rate(rate);
            frame.set_pts(Some(pts));
            frame
        }

        #[test]
        fn a_new_input_format_rebuilds_the_resampler_and_keeps_the_output() {
            let packed_u8 = format::Sample::U8(cap_media_info::Type::Packed);
            let mut bufferer = create_resampler(IN_RATE);
            let output = bufferer.output();

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(frame(
                format::Sample::I16(cap_media_info::Type::Packed),
                2,
                200,
                200,
                100,
            ));
            bufferer.add_frame(frame(
                format::Sample::F32(cap_media_info::Type::Planar),
                3,
                IN_RATE,
                100,
                200,
            ));
            bufferer.add_frame(frame(packed_u8, 8, IN_RATE, 100, 300));

            let output_after = bufferer.output();
            assert_eq!(output_after.format, output.format);
            assert_eq!(output_after.channel_layout, output.channel_layout);
            assert_eq!(output_after.rate, output.rate);
            let samples = bufferer.spans.iter().map(|s| s.1).sum::<usize>();
            assert_eq!(samples, 400);
        }

        #[test]
        fn a_rate_change_keeps_the_timeline_continuous() {
            let packed_u8 = format::Sample::U8(cap_media_info::Type::Packed);
            let mut bufferer = BufferedResampler::new(
                AudioInfo::new_raw(packed_u8, 48_000, 1),
                AudioInfo::new_raw(packed_u8, 48_000, 1),
            )
            .unwrap();
            for k in 0..100i64 {
                bufferer.add_frame(frame(packed_u8, 1, 48_000, 4_800, k * 4_800));
            }
            bufferer.add_frame(frame(packed_u8, 1, 8_000, 800, 80_000));

            let (pts, samples) = bufferer
                .spans
                .iter()
                .rev()
                .find(|(_, samples)| *samples > 0)
                .unwrap();
            let end_secs = (*pts as f64 + *samples as f64) / 48_000.0;
            assert!(
                (10.0..10.3).contains(&end_secs),
                "the 8 kHz frame ends at {end_secs} s, not right after the 10 s at 48 kHz"
            );
        }

        #[test]
        fn frames_no_resampler_accepts_are_dropped() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(frame(
                format::Sample::U8(cap_media_info::Type::Packed),
                1,
                0,
                100,
                100,
            ));
            bufferer.add_frame(make_input_frame(100, 200));

            let samples = bufferer.spans.iter().map(|s| s.1).sum::<usize>();
            assert_eq!(samples, 200);
        }
    }

    mod get_frame {
        use super::*;

        #[test]
        fn gap_is_not_counted_again_for_following_frames() {
            let mut bufferer = create_resampler(IN_RATE);
            for pts in [0, 200, 300] {
                bufferer.add_frame(make_input_frame(100, pts));
            }

            assert!(bufferer.get_frame(401).is_none());

            let frame = bufferer.get_frame(400).unwrap();
            assert_eq!(frame.pts(), Some(0));
            assert_eq!(&frame.data(0)[..100], &[69; 100]);
            assert_eq!(&frame.data(0)[100..200], &[0; 100]);
            assert_eq!(&frame.data(0)[200..400], &[69; 200]);
            assert!(bufferer.flush(400).is_none());
        }

        #[test]
        fn flush_counts_multiple_gaps_once_after_partial_read() {
            let mut bufferer = create_resampler(IN_RATE);
            for pts in [0, 200, 400] {
                bufferer.add_frame(make_input_frame(100, pts));
            }
            assert_eq!(bufferer.get_frame(25).unwrap().pts(), Some(0));

            let frame = bufferer.flush(1_000).unwrap();
            assert_eq!(frame.samples(), 475);
            assert_eq!(frame.pts(), Some(25));
            assert_eq!(&frame.data(0)[..75], &[69; 75]);
            assert_eq!(&frame.data(0)[75..175], &[0; 100]);
            assert_eq!(&frame.data(0)[175..275], &[69; 100]);
            assert_eq!(&frame.data(0)[275..375], &[0; 100]);
            assert_eq!(&frame.data(0)[375..475], &[69; 100]);
            assert!(bufferer.flush(1_000).is_none());
        }

        #[test]
        fn same_format() {
            // Tests getting 50 then 50 then 50

            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.remaining_samples(), 50);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(50));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_none());

            // Tests getting 75 then 75 (should fail) then 25 (should succeed)

            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));

            let out_frame = bufferer.get_frame(75);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 75);
            assert_eq!(bufferer.remaining_samples(), 25);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(75);
            assert!(out_frame.is_none());

            let out_frame = bufferer.get_frame(25);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 25);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(75));
        }

        #[test]
        fn different_format() {
            let mut bufferer = create_resampler(200);

            bufferer.add_frame(make_input_frame(100, 0));

            let out_frame = bufferer.get_frame(125);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 125);
            assert_eq!(bufferer.remaining_samples(), 75);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_none());

            let out_frame = bufferer.get_frame(75);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 75);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(125));
        }

        // start gap will never have silence
        #[test]
        fn start_gap() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 100));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.remaining_samples(), 50);
            assert_eq!(out_frame.pts(), Some(100));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(150));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_none());
        }

        #[test]
        fn middle_gap_no_silence() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.remaining_samples(), 200);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(200));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_none());
        }

        #[test]
        fn middle_gap_expect_silence() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            let out_frame = bufferer.get_frame(150);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 150);
            assert_eq!(bufferer.remaining_samples(), 100);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(200));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_none());
        }

        #[test]
        fn middle_gap_start_offset() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            let out_frame = bufferer.get_frame(25);
            assert!(out_frame.is_some());

            let out_frame = bufferer.get_frame(175);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 175);
            assert_eq!(bufferer.remaining_samples(), 100);
            assert_eq!(out_frame.pts(), Some(25));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(200));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_none());
        }

        #[test]
        fn middle_gap_overlap() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            let out_frame = bufferer.get_frame(75);
            assert!(out_frame.is_some());

            let out_frame = bufferer.get_frame(175);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 175);
            assert_eq!(bufferer.remaining_samples(), 50);
            assert_eq!(out_frame.pts(), Some(75));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.remaining_samples(), 0);
            assert_eq!(out_frame.pts(), Some(250));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_none());
        }

        #[test]
        fn many_small_frames() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            for i in 0..8 {
                let out_frame = bufferer.get_frame(25);
                assert!(out_frame.is_some());
                let out_frame = out_frame.unwrap();

                assert_eq!(out_frame.samples(), 25);
                assert_eq!(out_frame.pts(), Some(i % 4 * 25 + 200 * (i / 4)));
            }
            assert_eq!(bufferer.remaining_samples(), 0);
        }

        #[test]
        fn benchmark_buffered_resampler_throughput() {
            let in_info =
                AudioInfo::new_raw(format::Sample::F32(cap_media_info::Type::Planar), 44_100, 2);
            let out_info =
                AudioInfo::new_raw(format::Sample::F32(cap_media_info::Type::Planar), 48_000, 2);
            let mut bufferer = BufferedResampler::new(in_info, out_info).unwrap();
            let frames = 1000i64;
            let mut total_out = 0usize;

            let start = std::time::Instant::now();
            for k in 0..frames {
                let mut frame = ffmpeg::frame::Audio::new(
                    format::Sample::F32(cap_media_info::Type::Planar),
                    1024,
                    ChannelLayout::STEREO,
                );
                frame.set_rate(44_100);
                frame.set_pts(Some(k * 1024));
                bufferer.add_frame(frame);
                while let Some(out) = bufferer.get_frame(960) {
                    total_out += out.samples();
                }
            }
            while let Some(out) = bufferer.flush(960) {
                total_out += out.samples();
            }
            let elapsed = start.elapsed();
            println!(
                "BufferedResampler 44.1k->48k stereo x{frames} frames ({total_out} out samples): {:?}",
                elapsed
            );
            assert!(total_out > 1_000_000);
        }
    }
}
