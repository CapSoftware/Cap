use std::collections::VecDeque;

use cap_media_info::AudioInfo;
use ffmpeg::software::resampling;

/// Consumes audio frames, resmaples them, buffers the results,
/// and allows retrieving new frames of any size.
/// When retrieving new frames via `get_frame`, silence will be accounted
/// for if the requested frame size is larger than the latest buffered frame,
/// ensuring that the resulting frame's PTS is always accurate.
pub struct BufferedResampler {
    resampler: ffmpeg::software::resampling::Context,
    buffer: VecDeque<(ffmpeg::frame::Audio, i64)>,
    sample_index: usize,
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

        Ok(Self {
            resampler,
            buffer: VecDeque::new(),
            sample_index: 0,
            last_buffered_end: None,
            min_next_pts: None,
        })
    }

    fn remaining_samples(&self) -> usize {
        let (mut pts, mut remaining_samples) = if let Some(front) = self.buffer.front() {
            (
                front.1 + front.0.samples() as i64,
                front.0.samples() - self.sample_index,
            )
        } else {
            return 0;
        };

        for buffer in self.buffer.iter().skip(1) {
            // Fill in gaps between buffered frames. Non-integer rate ratios
            // (44.1k -> 48k) can round consecutive pts to overlap by a sample,
            // making the difference negative; that is an overlap, not a gap.
            remaining_samples += (buffer.1 - pts).max(0) as usize;
            remaining_samples += buffer.0.samples();
            pts = pts.max(buffer.1) + buffer.0.samples() as i64;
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

    fn push_resampled_frame(&mut self, frame: ffmpeg::frame::Audio, pts: i64) {
        let skip = self
            .last_buffered_end
            .map_or(0, |end| end.saturating_sub(pts).max(0) as usize)
            .min(frame.samples());
        if skip == frame.samples() {
            return;
        }

        let pts = pts + skip as i64;
        let frame = if skip == 0 {
            frame
        } else {
            let samples = frame.samples() - skip;
            let mut trimmed =
                ffmpeg::frame::Audio::new(frame.format(), samples, frame.channel_layout());
            trimmed.set_rate(frame.rate());
            let packed = frame.format().is_packed();
            let planes = if packed { 1 } else { frame.channels() as usize };
            let sample_bytes =
                frame.format().bytes() * if packed { frame.channels() as usize } else { 1 };
            for plane in 0..planes {
                let start = skip * sample_bytes;
                let end = start + samples * sample_bytes;
                trimmed.data_mut(plane)[..samples * sample_bytes]
                    .copy_from_slice(&frame.data(plane)[start..end]);
            }
            trimmed
        };

        self.last_buffered_end = Some(pts + frame.samples() as i64);
        self.buffer.push_back((frame, pts));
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
        let input = *self.resampler.input();
        let output = *self.resampler.output();
        if input.format == output.format
            && input.channel_layout == output.channel_layout
            && input.rate == output.rate
            && self.resampler.delay().is_none()
        {
            let samples = frame.samples();
            self.push_resampled_frame(frame, pts);
            self.min_next_pts = Some(pts + samples as i64);
            return;
        }

        let mut resampled_frame = ffmpeg::frame::Audio::empty();

        if let Err(error) = self.resampler.run(&frame, &mut resampled_frame) {
            tracing::warn!(?error, "Dropping an audio frame the resampler rejected");
            return;
        }

        let resampled_pts =
            (pts as f64 * (resampled_frame.rate() as f64 / frame.rate() as f64)) as i64;

        let mut next_pts = resampled_pts + resampled_frame.samples() as i64;

        self.push_resampled_frame(resampled_frame, resampled_pts);

        while self.resampler.delay().is_some() {
            let mut resampled_frame = ffmpeg::frame::Audio::new(
                self.resampler.output().format,
                0,
                self.resampler.output().channel_layout,
            );
            self.resampler.flush(&mut resampled_frame).unwrap();
            let samples = resampled_frame.samples();
            if samples == 0 {
                break;
            }

            self.push_resampled_frame(resampled_frame, next_pts);

            next_pts += samples as i64;
        }

        self.min_next_pts = Some(pts + frame.samples() as i64);
    }

    fn get_frame_inner(&mut self, samples: usize) -> Option<ffmpeg::frame::Audio> {
        if self.sample_index == 0
            && self
                .buffer
                .front()
                .is_some_and(|(frame, _)| frame.samples() == samples)
        {
            let (mut frame, pts) = self.buffer.pop_front().unwrap();
            frame.set_pts(Some(pts));
            return Some(frame);
        }

        let output = self.output();

        let mut out_frame =
            ffmpeg::frame::Audio::new(output.format, samples, output.channel_layout);

        let mut samples_already_written = 0;
        let mut current_pts = 0;

        if output.format.is_packed() {
            let bytes_per_sample =
                output.format.bytes() * output.channel_layout.channels() as usize;

            while let Some((frame, pts)) = self.buffer.pop_front() {
                if out_frame.pts().is_none() {
                    current_pts = pts + self.sample_index as i64;
                    out_frame.set_pts(Some(current_pts));
                }

                if pts >= current_pts + samples as i64 {
                    self.buffer.push_front((frame, pts));

                    let dest_range_start_samples = samples_already_written;
                    let dest_range_end_samples =
                        dest_range_start_samples + (samples - samples_already_written);
                    out_frame.data_mut(0)[dest_range_start_samples * bytes_per_sample
                        ..dest_range_end_samples * bytes_per_sample]
                        .fill(0);

                    break;
                }

                if current_pts < pts {
                    let silence_needed =
                        ((pts - current_pts) as usize).min(samples - samples_already_written);

                    out_frame.data_mut(0)[samples_already_written * bytes_per_sample
                        ..(samples_already_written + silence_needed) * bytes_per_sample]
                        .fill(0);

                    samples_already_written += silence_needed;
                    current_pts += silence_needed as i64;

                    if samples_already_written >= samples {
                        self.buffer.push_front((frame, pts));
                        break;
                    }
                }

                let sample_index = self.sample_index;

                let src_samples_remaining = frame.samples() - sample_index;

                let samples_to_write =
                    usize::min(src_samples_remaining, samples - samples_already_written);

                let dest_range_start = samples_already_written * bytes_per_sample;
                let dest_range_end = dest_range_start + samples_to_write * bytes_per_sample;

                let src_range_start = sample_index * bytes_per_sample;
                let src_range_end = src_range_start + samples_to_write * bytes_per_sample;

                out_frame.data_mut(0)[dest_range_start..dest_range_end]
                    .copy_from_slice(&frame.data(0)[src_range_start..src_range_end]);

                samples_already_written += samples_to_write;

                self.sample_index += samples_to_write;

                current_pts += samples_to_write as i64;

                if samples_to_write < src_samples_remaining {
                    self.buffer.push_front((frame, pts));
                    break;
                } else if samples_to_write >= src_samples_remaining {
                    self.sample_index -= frame.samples();
                }
            }
        } else {
            let channels = output.channel_layout.channels() as usize;
            let bytes_per_sample = output.format.bytes();

            while let Some((frame, pts)) = self.buffer.pop_front() {
                if out_frame.pts().is_none() {
                    current_pts = pts + self.sample_index as i64;
                    out_frame.set_pts(Some(current_pts));
                }

                if pts >= current_pts + samples as i64 {
                    self.buffer.push_front((frame, pts));

                    for i in 0..channels {
                        let dest_range_start_samples = samples_already_written;
                        let dest_range_end_samples =
                            dest_range_start_samples + (samples - samples_already_written);
                        out_frame.data_mut(i)[dest_range_start_samples * bytes_per_sample
                            ..dest_range_end_samples * bytes_per_sample]
                            .fill(0);
                    }

                    break;
                }

                if current_pts < pts {
                    let silence_needed =
                        ((pts - current_pts) as usize).min(samples - samples_already_written);

                    for i in 0..channels {
                        out_frame.data_mut(i)[samples_already_written * bytes_per_sample
                            ..(samples_already_written + silence_needed) * bytes_per_sample]
                            .fill(0);
                    }

                    samples_already_written += silence_needed;
                    current_pts += silence_needed as i64;

                    if samples_already_written >= samples {
                        self.buffer.push_front((frame, pts));
                        break;
                    }
                }

                let sample_index = self.sample_index;

                let src_samples_remaining = frame.samples() - sample_index;

                let samples_to_write =
                    usize::min(src_samples_remaining, samples - samples_already_written);

                let dest_range_start = samples_already_written * bytes_per_sample;
                let dest_range_end = dest_range_start + samples_to_write * bytes_per_sample;

                let src_range_start = sample_index * bytes_per_sample;
                let src_range_end = src_range_start + samples_to_write * bytes_per_sample;

                for i in 0..channels {
                    out_frame.data_mut(i)[dest_range_start..dest_range_end]
                        .copy_from_slice(&frame.data(i)[src_range_start..src_range_end]);
                }

                samples_already_written += samples_to_write;

                self.sample_index += samples_to_write;

                current_pts += samples_to_write as i64;

                if samples_to_write < src_samples_remaining {
                    self.buffer.push_front((frame, pts));
                    break;
                } else if samples_to_write >= src_samples_remaining {
                    self.sample_index -= frame.samples();
                }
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
    use ffmpeg::{ChannelLayout, format};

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

            let sample_sum = bufferer.buffer.iter().map(|f| f.0.samples()).sum::<usize>();
            assert_eq!(sample_sum, 400);

            let first = bufferer.buffer.front().unwrap();
            assert_eq!(first.1, 0);

            let last = bufferer.buffer.back().unwrap();
            assert_eq!(last.1 + last.0.samples() as i64, 400);
        }

        #[test]
        fn start_gap() {
            let mut bufferer = create_resampler(200);

            bufferer.add_frame(make_input_frame(100, 100));
            bufferer.add_frame(make_input_frame(100, 200));

            let first = bufferer.buffer.front().unwrap();
            assert_eq!(first.1, 200);

            let last = bufferer.buffer.back().unwrap();
            assert_eq!(last.1 + last.0.samples() as i64, 600);
        }

        #[test]
        fn middle_gap() {
            let mut bufferer = create_resampler(200);

            bufferer.add_frame(make_input_frame(100, 0));
            bufferer.add_frame(make_input_frame(100, 200));

            let first = bufferer.buffer.front().unwrap();
            assert_eq!(first.1, 0);

            let last = bufferer.buffer.back().unwrap();
            assert_eq!(last.1 + last.0.samples() as i64, 600);
        }

        #[test]
        fn overlapping_resampled_pts_do_not_duplicate_samples() {
            let mut bufferer = create_resampler(IN_RATE);

            bufferer.push_resampled_frame(make_input_frame(100, 0), 0);
            bufferer.push_resampled_frame(make_input_frame(100, 0), 99);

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
            bufferer.push_resampled_frame(first, 0);

            let mut second = ffmpeg::frame::Audio::new(sample_format, 4, ChannelLayout::STEREO);
            second.data_mut(0)[..4].copy_from_slice(&[4, 5, 6, 7]);
            second.data_mut(1)[..4].copy_from_slice(&[14, 15, 16, 17]);
            bufferer.push_resampled_frame(second, 3);

            let (frame, pts) = bufferer.buffer.back().unwrap();
            assert_eq!(*pts, 4);
            assert_eq!(frame.samples(), 3);
            assert_eq!(&frame.data(0)[..3], &[5, 6, 7]);
            assert_eq!(&frame.data(1)[..3], &[15, 16, 17]);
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
            let samples = bufferer.buffer.iter().map(|f| f.0.samples()).sum::<usize>();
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

            let (last, pts) = bufferer
                .buffer
                .iter()
                .rev()
                .find(|(frame, _)| frame.samples() > 0)
                .unwrap();
            let end_secs = (*pts as f64 + last.samples() as f64) / 48_000.0;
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

            let samples = bufferer.buffer.iter().map(|f| f.0.samples()).sum::<usize>();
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
            assert_eq!(bufferer.sample_index, 50);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 75);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(75);
            assert!(out_frame.is_none());

            let out_frame = bufferer.get_frame(25);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 25);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 25);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_none());

            let out_frame = bufferer.get_frame(75);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 75);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 50);
            assert_eq!(out_frame.pts(), Some(100));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 0);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 0);
            assert_eq!(out_frame.pts(), Some(0));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 0);
            assert_eq!(out_frame.pts(), Some(25));

            let out_frame = bufferer.get_frame(100);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 100);
            assert_eq!(bufferer.sample_index, 0);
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
            assert_eq!(bufferer.sample_index, 50);
            assert_eq!(out_frame.pts(), Some(75));

            let out_frame = bufferer.get_frame(50);
            assert!(out_frame.is_some());
            let out_frame = out_frame.unwrap();

            assert_eq!(out_frame.samples(), 50);
            assert_eq!(bufferer.sample_index, 0);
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
                assert_eq!(bufferer.sample_index, ((i as usize + 1) % 4) * 25 % 100);
            }
        }

        fn make_f32_stereo_frame(
            sample_format: format::Sample,
            rate: u32,
            samples: usize,
            pts: i64,
            seed: usize,
        ) -> ffmpeg::frame::Audio {
            let mut frame =
                ffmpeg::frame::Audio::new(sample_format, samples, ChannelLayout::STEREO);
            frame.set_rate(rate);
            frame.set_pts(Some(pts));
            if sample_format.is_packed() {
                let bytes = &mut frame.data_mut(0)[..samples * 2 * size_of::<f32>()];
                for (i, pair) in bytes.chunks_exact_mut(2 * size_of::<f32>()).enumerate() {
                    let left = ((seed + i) as f32 * 0.013).sin();
                    let right = ((seed + i) as f32 * 0.029).cos();
                    pair[..4].copy_from_slice(&left.to_ne_bytes());
                    pair[4..].copy_from_slice(&right.to_ne_bytes());
                }
            } else {
                for ch in 0..2 {
                    let bytes = &mut frame.data_mut(ch)[..samples * size_of::<f32>()];
                    for (i, slot) in bytes.chunks_exact_mut(size_of::<f32>()).enumerate() {
                        let value = if ch == 0 {
                            ((seed + i) as f32 * 0.013).sin()
                        } else {
                            ((seed + i) as f32 * 0.029).cos()
                        };
                        slot.copy_from_slice(&value.to_ne_bytes());
                    }
                }
            }
            frame
        }

        fn assert_frames_match(actual: &ffmpeg::frame::Audio, expected: &ffmpeg::frame::Audio) {
            assert_eq!(actual.format(), expected.format());
            assert_eq!(actual.channel_layout(), expected.channel_layout());
            assert_eq!(actual.samples(), expected.samples());
            if actual.format().is_packed() {
                let len = actual.samples() * actual.channels() as usize * actual.format().bytes();
                assert_eq!(&actual.data(0)[..len], &expected.data(0)[..len]);
            } else {
                let len = actual.samples() * actual.format().bytes();
                for plane in 0..actual.channels() as usize {
                    assert_eq!(&actual.data(plane)[..len], &expected.data(plane)[..len]);
                }
            }
        }

        fn channel_bits(frame: &ffmpeg::frame::Audio) -> Vec<Vec<u32>> {
            let channels = frame.channels() as usize;
            let samples = frame.samples();
            (0..channels)
                .map(|channel| {
                    (0..samples)
                        .map(|index| {
                            let (plane, offset) = if frame.format().is_packed() {
                                (0, (index * channels + channel) * size_of::<f32>())
                            } else {
                                (channel, index * size_of::<f32>())
                            };
                            let bytes = &frame.data(plane)[offset..offset + size_of::<f32>()];
                            u32::from_ne_bytes(bytes.try_into().unwrap())
                        })
                        .collect()
                })
                .collect()
        }

        #[test]
        fn same_format_passthrough_matches_swr_convert_exact_and_rechunked() {
            for sample_format in [
                format::Sample::F32(cap_media_info::Type::Planar),
                format::Sample::F32(cap_media_info::Type::Packed),
            ] {
                let info = AudioInfo::new_raw(sample_format, 48_000, 2);
                let mut passthrough = BufferedResampler::new(info, info).unwrap();
                let mut swr = ffmpeg::software::resampler(
                    (info.sample_format, info.channel_layout(), info.sample_rate),
                    (info.sample_format, info.channel_layout(), info.sample_rate),
                )
                .unwrap();

                for i in 0..4usize {
                    let pts = (i * 480) as i64;
                    let input = make_f32_stereo_frame(sample_format, 48_000, 480, pts, i * 480);
                    let mut swr_out = ffmpeg::frame::Audio::empty();
                    swr.run(&input, &mut swr_out).unwrap();

                    passthrough.add_frame(input);
                    let out = passthrough.get_frame(480).unwrap();
                    assert_eq!(out.pts(), Some(pts));
                    assert_frames_match(&out, &swr_out);
                    assert_eq!(passthrough.sample_index, 0);
                }

                let mut rechunked = BufferedResampler::new(info, info).unwrap();
                let mut reference = Vec::new();
                for (i, pts) in [0i64, 480, 1_060].into_iter().enumerate() {
                    let input = make_f32_stereo_frame(sample_format, 48_000, 480, pts, i * 480);
                    let mut swr_out = ffmpeg::frame::Audio::empty();
                    swr.run(&input, &mut swr_out).unwrap();
                    reference.push((swr_out, pts));
                    rechunked.add_frame(input);
                }

                let mut timeline = vec![Vec::new(); 2];
                for (index, (frame, _)) in reference.iter().enumerate() {
                    if index == 2 {
                        for channel in &mut timeline {
                            channel.extend(std::iter::repeat_n(0.0f32.to_bits(), 100));
                        }
                    }
                    for (channel, bits) in timeline.iter_mut().zip(channel_bits(frame)) {
                        channel.extend(bits);
                    }
                }
                let expected = |range: std::ops::Range<usize>| -> Vec<Vec<u32>> {
                    timeline
                        .iter()
                        .map(|channel| channel[range.clone()].to_vec())
                        .collect()
                };

                let first = rechunked.get_frame(300).unwrap();
                assert_eq!(first.pts(), Some(0));
                assert_eq!(first.samples(), 300);
                assert_eq!(channel_bits(&first), expected(0..300));

                let second = rechunked.get_frame(760).unwrap();
                assert_eq!(second.pts(), Some(300));
                assert_eq!(second.samples(), 760);
                assert_eq!(channel_bits(&second), expected(300..1_060));

                let tail = rechunked.flush(1_024).unwrap();
                assert_eq!(tail.pts(), Some(1_060));
                assert_frames_match(&tail, &reference[2].0);
                assert_eq!(channel_bits(&tail), expected(1_060..1_540));
                assert!(rechunked.flush(1_024).is_none());
            }
        }

        #[test]
        fn passthrough_handles_overlapping_pts_and_mid_stream_format_switch() {
            let planar = format::Sample::F32(cap_media_info::Type::Planar);
            let packed = format::Sample::F32(cap_media_info::Type::Packed);
            let info = AudioInfo::new_raw(planar, 48_000, 2);
            let mut bufferer = BufferedResampler::new(info, info).unwrap();

            bufferer.add_frame(make_f32_stereo_frame(planar, 48_000, 480, 0, 0));
            bufferer.add_frame(make_f32_stereo_frame(planar, 48_000, 480, 400, 480));

            let first = bufferer.get_frame(480).unwrap();
            assert_eq!(first.pts(), Some(0));
            let second = bufferer.get_frame(480).unwrap();
            assert_eq!(second.pts(), Some(480));

            bufferer.add_frame(make_f32_stereo_frame(packed, 48_000, 480, 960, 960));
            let third = bufferer.get_frame(480).unwrap();
            assert_eq!(third.format(), planar);
            assert_eq!(third.pts(), Some(960));

            let fourth_input = make_f32_stereo_frame(planar, 48_000, 480, 1_440, 1_440);
            let mut expected = ffmpeg::frame::Audio::new(planar, 480, ChannelLayout::STEREO);
            expected.clone_from(&fourth_input);
            bufferer.add_frame(fourth_input);
            let fourth = bufferer.get_frame(480).unwrap();
            assert_eq!(fourth.pts(), Some(1_440));
            assert_frames_match(&fourth, &expected);
        }
    }
}
