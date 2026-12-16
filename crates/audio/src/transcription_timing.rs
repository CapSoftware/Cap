use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptionAudioSource {
    pub samples: Vec<f32>,
    pub channels: usize,
    pub offset_secs: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptionAudioTake {
    pub display_duration_secs: f64,
    pub sources: Vec<TranscriptionAudioSource>,
}

fn sample_count(duration_secs: f64, sample_rate: u32, label: &str) -> Result<usize, String> {
    if !duration_secs.is_finite() || duration_secs < 0.0 {
        return Err(format!("{label} must be finite and non-negative"));
    }

    let count = duration_secs * f64::from(sample_rate);
    if !count.is_finite() || count > usize::MAX as f64 {
        return Err(format!("{label} is too large"));
    }

    Ok(count.round() as usize)
}

fn offset_samples(offset_secs: f64, sample_rate: u32) -> Result<isize, String> {
    if !offset_secs.is_finite() {
        return Err("Audio source offset must be finite".to_string());
    }

    let samples = offset_secs * f64::from(sample_rate);
    if !samples.is_finite() || samples < isize::MIN as f64 || samples > isize::MAX as f64 {
        return Err("Audio source offset is too large".to_string());
    }

    Ok(samples.round() as isize)
}

pub fn transcription_frame_count(duration_secs: f64, sample_rate: u32) -> Result<usize, String> {
    if sample_rate == 0 {
        return Err("Audio sample rate must be positive".to_string());
    }
    sample_count(duration_secs, sample_rate, "Display duration")
}

pub fn assemble_transcription_audio(
    takes: &[TranscriptionAudioTake],
    sample_rate: u32,
) -> Result<Vec<f32>, String> {
    let frames = takes.iter().fold(0_usize, |frames, take| {
        frames.saturating_add(
            sample_count(take.display_duration_secs, sample_rate, "Display duration").unwrap_or(0),
        )
    });
    let mut output = Vec::new();
    let _ = output.try_reserve_exact(frames);
    for take in takes {
        append_transcription_audio(&mut output, take, sample_rate)?;
    }
    Ok(output)
}

pub fn append_transcription_audio(
    output: &mut Vec<f32>,
    take: &TranscriptionAudioTake,
    sample_rate: u32,
) -> Result<(), String> {
    let frames = transcription_frame_count(take.display_duration_secs, sample_rate)?;
    let sources = take
        .sources
        .iter()
        .map(|source| {
            validate_source(source.samples.len(), source.channels)?;
            Ok(TranscriptionMixSource {
                samples: &source.samples,
                channels: source.channels,
                offset_frames: offset_samples(source.offset_secs, sample_rate)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    output
        .try_reserve(frames)
        .map_err(|_| "Transcription audio is too large".to_string())?;
    let start = output.len();
    output.resize(start + frames, 0.0);
    mix_transcription_sources(&mut output[start..], &sources).inspect_err(|_| {
        output.truncate(start);
    })
}

fn validate_source(samples: usize, channels: usize) -> Result<(), String> {
    if channels == 0 {
        return Err("Audio source must have at least one channel".to_string());
    }
    if samples % channels != 0 {
        return Err("Audio source samples are not channel aligned".to_string());
    }
    Ok(())
}

/// Interleaved samples whose frame `output frame + offset_frames` lands on
/// each output frame.
pub struct TranscriptionMixSource<'a> {
    pub samples: &'a [f32],
    pub channels: usize,
    pub offset_frames: isize,
}

/// Overwrites `output` with the mono average of every source covering each
/// frame, and silence where none does.
pub fn mix_transcription_sources(
    output: &mut [f32],
    sources: &[TranscriptionMixSource<'_>],
) -> Result<(), String> {
    for source in sources {
        validate_source(source.samples.len(), source.channels)?;
    }
    let mut boundaries = Vec::new();
    boundaries
        .try_reserve_exact(sources.len() * 2)
        .map_err(|_| "Transcription audio is too large".to_string())?;
    output.fill(0.0);
    let frames = output.len();
    let sums = output;

    for source in sources {
        let offset = source.offset_frames;
        let source_frames = source.samples.len() / source.channels;
        let first = (-(offset as i128)).clamp(0, frames as i128) as usize;
        let end = (source_frames as i128 - offset as i128).clamp(0, frames as i128) as usize;
        if first >= end {
            continue;
        }
        boundaries.push((first, true));
        boundaries.push((end, false));
        let source_start = (first as i128 + offset as i128) as usize;
        let samples = &source.samples[source_start * source.channels..];
        let output = &mut sums[first..end];
        match source.channels {
            1 => {
                for (sum, sample) in output.iter_mut().zip(samples) {
                    *sum += *sample;
                }
            }
            2 => {
                let (frames, _) = samples.as_chunks::<2>();
                for (sum, &[left, right]) in output.iter_mut().zip(frames) {
                    *sum += (left + right) / 2.0;
                }
            }
            channels => {
                for (sum, frame) in output.iter_mut().zip(samples.chunks_exact(channels)) {
                    *sum += frame.iter().copied().sum::<f32>() / channels as f32;
                }
            }
        }
    }

    // Each source covers one interval; its contribution count only changes at the ends.
    boundaries.sort_unstable_by_key(|(position, _)| *position);
    let mut count = 0_u32;
    let mut start = 0;
    for (end, starting) in boundaries {
        if count > 1 {
            for sample in &mut sums[start..end] {
                *sample /= count as f32;
            }
        }
        if starting {
            count += 1;
        } else {
            count -= 1;
        }
        start = end;
    }
    Ok(())
}

/// A source decoded on demand while a take is mixed window by window, so
/// only the frames near the current window are held. `read` appends the
/// next interleaved samples and returns whether more may follow.
pub struct TranscriptionSourceStream<R> {
    read: R,
    channels: usize,
    offset_frames: isize,
    buffered: Vec<f32>,
    buffered_start: usize,
    finished: bool,
}

impl<R> TranscriptionSourceStream<R>
where
    R: FnMut(&mut Vec<f32>) -> Result<bool, String>,
{
    /// Reads until the source yields its first samples (or ends) so a source
    /// that cannot be decoded fails here, before any of it is mixed.
    pub fn new(channels: usize, offset_frames: isize, read: R) -> Result<Self, String> {
        validate_source(0, channels)?;
        let mut stream = Self {
            read,
            channels,
            offset_frames,
            buffered: Vec::new(),
            buffered_start: 0,
            finished: false,
        };
        while stream.buffered.is_empty() && !stream.finished {
            stream.read_more()?;
        }
        Ok(stream)
    }

    fn read_more(&mut self) -> Result<(), String> {
        let result = (self.read)(&mut self.buffered);
        let aligned = self.buffered.len() - self.buffered.len() % self.channels;
        if aligned != self.buffered.len() {
            self.buffered.truncate(aligned);
            self.finished = true;
            return Err("Audio source samples are not channel aligned".to_string());
        }
        match result {
            Ok(more) => {
                self.finished = !more;
                Ok(())
            }
            Err(error) => {
                self.finished = true;
                Err(error)
            }
        }
    }

    fn source_frame(&self, take_frame: usize) -> i128 {
        take_frame as i128 + self.offset_frames as i128
    }

    fn buffered_frames(&self) -> usize {
        self.buffered.len() / self.channels
    }

    fn discard_before(&mut self, take_frame: usize) {
        let frames = (self.source_frame(take_frame) - self.buffered_start as i128)
            .clamp(0, self.buffered_frames() as i128) as usize;
        self.buffered.drain(..frames * self.channels);
        self.buffered_start += frames;
    }

    fn fill(&mut self, window: Range<usize>) {
        loop {
            self.discard_before(window.start);
            let buffered_end = (self.buffered_start + self.buffered_frames()) as i128;
            if self.finished || buffered_end >= self.source_frame(window.end) {
                return;
            }
            if let Err(error) = self.read_more() {
                tracing::warn!("Stopped reading a transcription audio source: {error}");
            }
        }
    }

    fn window_source(&self, take_frame: usize) -> TranscriptionMixSource<'_> {
        let offset = (self.source_frame(take_frame) - self.buffered_start as i128)
            .clamp(isize::MIN as i128, isize::MAX as i128) as isize;
        TranscriptionMixSource {
            samples: &self.buffered,
            channels: self.channels,
            offset_frames: offset,
        }
    }
}

/// Mixes `frames` of a take exactly as [`append_transcription_audio`] would,
/// handing `emit` at most `window_frames` at a time. A source that fails
/// part-way contributes what it decoded before the failure.
pub fn mix_transcription_take<R>(
    frames: usize,
    sources: &mut [TranscriptionSourceStream<R>],
    window_frames: usize,
    mut emit: impl FnMut(&[f32]) -> Result<(), String>,
) -> Result<(), String>
where
    R: FnMut(&mut Vec<f32>) -> Result<bool, String>,
{
    let window_frames = window_frames.max(1);
    let mut window = Vec::new();
    window
        .try_reserve_exact(window_frames.min(frames))
        .map_err(|_| "Transcription audio is too large".to_string())?;
    let mut start = 0;
    while start < frames {
        let end = start.saturating_add(window_frames).min(frames);
        for source in sources.iter_mut() {
            source.fill(start..end);
        }
        let inputs: Vec<_> = sources
            .iter()
            .map(|source| source.window_source(start))
            .collect();
        window.resize(end - start, 0.0);
        mix_transcription_sources(&mut window, &inputs)?;
        emit(&window)?;
        start = end;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        TranscriptionAudioSource, TranscriptionAudioTake, TranscriptionSourceStream,
        append_transcription_audio, assemble_transcription_audio, mix_transcription_take,
        offset_samples, sample_count,
    };
    use std::{cell::Cell, rc::Rc};

    fn take(duration: f64, sources: Vec<TranscriptionAudioSource>) -> TranscriptionAudioTake {
        TranscriptionAudioTake {
            display_duration_secs: duration,
            sources,
        }
    }

    fn source(samples: Vec<f32>, channels: usize, offset_secs: f64) -> TranscriptionAudioSource {
        TranscriptionAudioSource {
            samples,
            channels,
            offset_secs,
        }
    }

    #[test]
    fn silent_first_take_preserves_display_time() {
        let takes = [
            take(2.0, Vec::new()),
            take(1.0, vec![source(vec![1.0; 48_000], 1, 0.0)]),
        ];

        let output = assemble_transcription_audio(&takes, 48_000).unwrap();

        assert_eq!(output.len(), 144_000);
        assert!(output[..96_000].iter().all(|sample| *sample == 0.0));
        assert!(output[96_000..].iter().all(|sample| *sample == 1.0));
    }

    #[test]
    fn short_audio_is_padded_to_display_duration() {
        let takes = [take(2.0, vec![source(vec![1.0; 24_000], 1, 0.0)])];

        let output = assemble_transcription_audio(&takes, 48_000).unwrap();

        assert_eq!(output.len(), 96_000);
        assert!(output[..24_000].iter().all(|sample| *sample == 1.0));
        assert!(output[24_000..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn staggered_starts_trim_and_prepend() {
        let takes = [take(
            2.0,
            vec![
                source(vec![1.0; 96_000], 1, 0.5),
                source(vec![2.0; 48_000], 1, -0.5),
            ],
        )];

        let output = assemble_transcription_audio(&takes, 48_000).unwrap();

        assert!(output[..24_000].iter().all(|sample| *sample == 1.0));
        assert!(output[24_000..72_000].iter().all(|sample| *sample == 1.5));
        assert!(output[72_000..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn multitrack_mix_downmixes_and_averages_overlaps() {
        let takes = [take(
            1.0,
            vec![
                source(vec![1.0, 3.0, 1.0, 3.0], 2, 0.0),
                source(vec![0.5, 0.5], 1, 0.0),
            ],
        )];

        let output = assemble_transcription_audio(&takes, 2).unwrap();

        assert_eq!(output, vec![1.25, 1.25]);
    }

    #[test]
    fn appending_audio_preserves_previous_takes() {
        let mut output = vec![0.25, -0.5];
        let mixed = take(
            2.0,
            vec![
                source(vec![1.0, 3.0, 3.0, 5.0], 2, -0.5),
                source(vec![2.0, 4.0, 6.0], 1, 0.0),
            ],
        );

        append_transcription_audio(&mut output, &mixed, 2).unwrap();
        append_transcription_audio(&mut output, &take(1.0, Vec::new()), 2).unwrap();

        assert_eq!(output, vec![0.25, -0.5, 2.0, 3.0, 5.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn failed_append_preserves_existing_audio() {
        for (take, sample_rate) in [
            (take(1.0, Vec::new()), 0),
            (take(f64::NAN, Vec::new()), 2),
            (take(usize::MAX as f64, Vec::new()), 1),
            (take(1.0, vec![source(vec![1.0], 0, 0.0)]), 2),
            (take(1.0, vec![source(vec![1.0], 2, 0.0)]), 2),
            (take(1.0, vec![source(vec![1.0], 1, f64::INFINITY)]), 2),
        ] {
            let mut output = vec![0.25, -0.5];

            assert!(append_transcription_audio(&mut output, &take, sample_rate).is_err());
            assert_eq!(output, vec![0.25, -0.5]);
        }
    }

    #[test]
    fn invalid_timing_is_rejected_before_allocation() {
        let invalid_duration = [take(f64::NAN, Vec::new())];
        let invalid_offset = [take(1.0, vec![source(vec![1.0], 1, f64::INFINITY)])];

        assert!(assemble_transcription_audio(&invalid_duration, 48_000).is_err());
        assert!(assemble_transcription_audio(&invalid_offset, 48_000).is_err());
    }

    fn reference(take: &TranscriptionAudioTake, rate: u32) -> Vec<f32> {
        let frames = sample_count(take.display_duration_secs, rate, "Display duration").unwrap();
        let mut sums = vec![0.0_f32; frames];
        let mut counts = vec![0_u32; frames];
        for source in &take.sources {
            let offset = offset_samples(source.offset_secs, rate).unwrap();
            for source_frame in 0..source.samples.len() / source.channels {
                let destination = source_frame as i128 - offset as i128;
                if destination < 0 || destination >= frames as i128 {
                    continue;
                }
                let first = source_frame * source.channels;
                sums[destination as usize] += source.samples[first..first + source.channels]
                    .iter()
                    .copied()
                    .sum::<f32>()
                    / source.channels as f32;
                counts[destination as usize] += 1;
            }
        }
        sums.into_iter()
            .zip(counts)
            .map(|(sum, count)| if count == 0 { 0.0 } else { sum / count as f32 })
            .collect()
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|sample| sample.to_bits()).collect()
    }

    #[test]
    fn interval_counts_match_per_sample_counts_and_preserve_previous_takes() {
        let values = [
            0.0,
            -0.0,
            0.5,
            -0.25,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];
        for channels in [1, 2, 3, 6] {
            for frames in [0, 1, 9, 32] {
                for offset in [-2.0, -0.5, 0.0, 0.25, 1.0, 4.0] {
                    for source_count in 0..=3 {
                        let take = take(
                            frames as f64 / 8.0,
                            (0..source_count)
                                .map(|index| {
                                    source(
                                        (0..(frames + index) * channels)
                                            .map(|i| values[(i + index) % values.len()])
                                            .collect(),
                                        channels,
                                        offset + index as f64 / 8.0,
                                    )
                                })
                                .collect(),
                        );
                        let mut expected = vec![13.0, -0.0, f32::from_bits(0x7fc0_1234)];
                        let mut actual = expected.clone();
                        for _ in 0..3 {
                            expected.extend(reference(&take, 8));
                            append_transcription_audio(&mut actual, &take, 8).unwrap();
                            assert_eq!(actual.len(), expected.len());
                            assert_eq!(bits(&actual[..3]), bits(&expected[..3]));
                            for (actual, expected) in actual[3..].iter().zip(&expected[3..]) {
                                if expected.is_nan() {
                                    assert!(actual.is_nan());
                                } else {
                                    assert_eq!(actual.to_bits(), expected.to_bits());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn mixed_channel_counts_match_the_reference_across_unaligned_boundaries() {
        let mut state = 0x9793_fc13_u32;
        let mut samples = |len| {
            (0..len)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state as i32) as f32 / i32::MAX as f32
                })
                .collect()
        };
        for frames in [1, 7, 15, 16, 17, 479, 480, 481, 48_013] {
            let take = take(
                frames as f64 / 48_000.0,
                vec![
                    source(samples((frames + 11) * 2), 2, 7.0 / 48_000.0),
                    source(samples(frames), 1, -3.0 / 48_000.0),
                    source(samples((frames / 2) * 6), 6, 0.0),
                ],
            );
            let mut output = vec![0.5, -0.5, -0.0];
            append_transcription_audio(&mut output, &take, 48_000).unwrap();
            assert_eq!(bits(&output[..3]), bits(&[0.5, -0.5, -0.0]));
            assert_eq!(bits(&output[3..]), bits(&reference(&take, 48_000)));
        }
    }

    #[test]
    fn single_source_intervals_preserve_special_samples_and_existing_output() {
        let values = [
            0.0,
            -0.0,
            f32::from_bits(1),
            -f32::from_bits(1),
            f32::MIN_POSITIVE,
            f32::MAX,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::from_bits(0x7fc0_1234),
            f32::from_bits(0x7f80_1234),
        ];
        for channels in [1, 2, 6] {
            let samples: Vec<_> = values.into_iter().cycle().take(20 * channels).collect();
            for offset in [-3.0, -1.25, 0.0, 0.5, 2.0] {
                let take = take(
                    10.0,
                    vec![
                        source(samples.clone(), channels, offset),
                        source(samples.clone(), channels, -6.0),
                    ],
                );
                let mut actual = vec![-0.0, f32::from_bits(0x7fc0_4321)];
                let prefix = bits(&actual);
                append_transcription_audio(&mut actual, &take, 4).unwrap();
                assert_eq!(bits(&actual[..2]), prefix);
                let expected = reference(&take, 4);
                assert_eq!(actual.len() - 2, expected.len());
                for (actual, expected) in actual[2..].iter().zip(expected) {
                    if expected.is_nan() {
                        assert!(actual.is_nan());
                    } else {
                        assert_eq!(actual.to_bits(), expected.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn adjacent_overlapping_and_disjoint_source_boundaries_keep_exact_averages() {
        let take = take(
            10.0,
            vec![
                source(vec![1.0; 4], 1, 0.0),
                source(vec![3.0; 4], 1, -2.0),
                source(vec![5.0; 2], 1, -4.0),
                source(vec![7.0; 1], 1, -8.0),
                source(Vec::new(), 1, -4.0),
                source(vec![9.0; 2], 1, 3.0),
            ],
        );
        let expected = vec![1.0, 1.0, 2.0, 2.0, 4.0, 4.0, 0.0, 0.0, 7.0, 0.0];
        assert_eq!(assemble_transcription_audio(&[take], 1).unwrap(), expected);
    }

    #[test]
    fn invalid_append_leaves_existing_samples_unchanged() {
        for (duration, channels, offset, rate, samples) in [
            (1.0, 1, 0.0, 0, vec![1.0]),
            (-1.0, 1, 0.0, 8, vec![1.0]),
            (f64::NAN, 1, 0.0, 8, vec![1.0]),
            (f64::MAX, 1, 0.0, 8, vec![1.0]),
            (1.0, 0, 0.0, 8, vec![1.0]),
            (1.0, 2, 0.0, 8, vec![1.0]),
            (1.0, 1, f64::NAN, 8, vec![1.0]),
            (1.0, 1, f64::INFINITY, 8, vec![1.0]),
            (1.0, 1, f64::MAX, 8, vec![1.0]),
        ] {
            let mut output = vec![0.25, -0.0];
            let expected = bits(&output);
            let take = take(
                duration,
                vec![
                    source(vec![1.0; 8], 1, 0.0),
                    source(samples, channels, offset),
                ],
            );
            assert!(append_transcription_audio(&mut output, &take, rate).is_err());
            assert_eq!(bits(&output), expected);
        }
    }

    #[test]
    fn assembling_hundreds_of_cut_ranges_reserves_once() {
        let takes: Vec<_> = (0..320)
            .map(|index| {
                take(
                    0.25 + (index % 7) as f64 / 100.0,
                    vec![source(vec![0.5; 4_000 + index], 1, 0.0)],
                )
            })
            .collect();

        let output = assemble_transcription_audio(&takes, 16_000).unwrap();

        assert_eq!(output.capacity(), output.len());
    }

    #[test]
    fn appending_hundreds_of_cut_ranges_grows_geometrically() {
        let mut output = Vec::new();
        let mut capacity = output.capacity();
        let mut reallocations = 0;
        for index in 0..320 {
            let take = take(0.25, vec![source(vec![0.5; 4_000 + index], 1, 0.0)]);
            append_transcription_audio(&mut output, &take, 16_000).unwrap();
            if output.capacity() != capacity {
                capacity = output.capacity();
                reallocations += 1;
            }
        }

        assert_eq!(output.len(), 320 * 4_000);
        assert!(reallocations <= 16, "{reallocations} reallocations");
    }

    fn noise(seed: u32, len: usize) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as i32) as f32 / i32::MAX as f32
            })
            .collect()
    }

    type Reader = Box<dyn FnMut(&mut Vec<f32>) -> Result<bool, String>>;

    fn reader(samples: Vec<f32>, channels: usize, chunk_frames: usize) -> Reader {
        reader_failing_after(samples, channels, chunk_frames, usize::MAX)
    }

    fn reader_failing_after(
        samples: Vec<f32>,
        channels: usize,
        chunk_frames: usize,
        fail_after_reads: usize,
    ) -> Reader {
        let mut position = 0;
        let mut reads = 0;
        Box::new(move |output: &mut Vec<f32>| {
            if reads == fail_after_reads {
                return Err("corrupt packet".to_string());
            }
            reads += 1;
            let end = (position + chunk_frames * channels).min(samples.len());
            output.extend_from_slice(&samples[position..end]);
            position = end;
            Ok(position < samples.len())
        })
    }

    fn windowed(
        frames: usize,
        sources: &mut [TranscriptionSourceStream<Reader>],
        window: usize,
    ) -> Vec<f32> {
        let mut output = Vec::new();
        mix_transcription_take(frames, sources, window, |samples| {
            assert!(samples.len() <= window);
            output.extend_from_slice(samples);
            Ok(())
        })
        .unwrap();
        output
    }

    #[test]
    fn windowed_take_mix_matches_whole_take_mix_bit_for_bit() {
        let rate = 48_000;
        let layouts = [
            vec![(1, 0_isize, 9_000), (2, 0, 9_000)],
            vec![(1, -1_234, 7_001), (2, 517, 12_345)],
            vec![(2, -9_500, 3_000), (1, 0, 1)],
            vec![(6, 3, 4_801), (1, -4_799, 4_801), (2, 0, 0)],
        ];
        for (layout_index, layout) in layouts.iter().enumerate() {
            let sources: Vec<_> = layout
                .iter()
                .enumerate()
                .map(|(index, &(channels, offset, frames))| {
                    (
                        noise(
                            0x51ed + (layout_index * 8 + index) as u32,
                            frames * channels,
                        ),
                        channels,
                        offset,
                    )
                })
                .collect();
            let frames = 9_600;
            let expected = assemble_transcription_audio(
                &[take(
                    frames as f64 / f64::from(rate),
                    sources
                        .iter()
                        .map(|(samples, channels, offset)| {
                            source(samples.clone(), *channels, *offset as f64 / f64::from(rate))
                        })
                        .collect(),
                )],
                rate,
            )
            .unwrap();
            for window in [1, 7, 479, 480, 4_800, 1 << 20] {
                for chunk in [1, 13, 1_024, 1 << 20] {
                    let mut streams: Vec<_> = sources
                        .iter()
                        .map(|(samples, channels, offset)| {
                            TranscriptionSourceStream::new(
                                *channels,
                                *offset,
                                reader(samples.clone(), *channels, chunk),
                            )
                            .unwrap()
                        })
                        .collect();
                    let actual = windowed(frames, &mut streams, window);
                    assert_eq!(
                        bits(&actual),
                        bits(&expected),
                        "layout {layout_index}, window {window}, chunk {chunk}"
                    );
                }
            }
        }
    }

    #[test]
    fn windowed_mix_reads_at_most_one_chunk_past_each_window() {
        let frames = 480_000;
        let window = 4_800;
        let chunk = 1_024;
        let read = Rc::new(Cell::new(0_usize));
        let counted = |channels: usize| {
            let read = read.clone();
            let mut inner = reader(noise(channels as u32, frames * channels), channels, chunk);
            Box::new(move |output: &mut Vec<f32>| {
                let before = output.len();
                let more = inner(output)?;
                read.set(read.get() + (output.len() - before) / channels);
                Ok(more)
            }) as Reader
        };
        let mut streams = vec![
            TranscriptionSourceStream::new(1, 0, counted(1)).unwrap(),
            TranscriptionSourceStream::new(2, 0, counted(2)).unwrap(),
        ];
        let mut emitted = 0;
        mix_transcription_take(frames, &mut streams, window, |samples| {
            emitted += samples.len();
            assert!(read.get() <= 2 * (emitted + chunk));
            Ok(())
        })
        .unwrap();
        assert_eq!(emitted, frames);
        for stream in &streams {
            assert!(stream.buffered.len() <= (window + chunk) * stream.channels);
        }
    }

    #[test]
    fn source_failing_mid_take_keeps_what_it_decoded() {
        let mic = noise(7, 10_000);
        let system = noise(9, 20_000);
        let mut streams = vec![
            TranscriptionSourceStream::new(1, 0, reader(mic.clone(), 1, 1_000)).unwrap(),
            TranscriptionSourceStream::new(2, 0, reader_failing_after(system.clone(), 2, 1_000, 4))
                .unwrap(),
        ];

        let actual = windowed(10_000, &mut streams, 2_500);

        let expected = assemble_transcription_audio(
            &[take(
                10_000.0 / 48_000.0,
                vec![
                    source(mic, 1, 0.0),
                    source(system[..8_000].to_vec(), 2, 0.0),
                ],
            )],
            48_000,
        )
        .unwrap();
        assert_eq!(bits(&actual), bits(&expected));
    }

    #[test]
    fn source_failing_its_first_read_is_rejected() {
        assert!(
            TranscriptionSourceStream::new(1, 0, reader_failing_after(vec![1.0; 8], 1, 4, 0))
                .is_err()
        );
        assert!(TranscriptionSourceStream::new(0, 0, reader(vec![1.0; 8], 1, 4)).is_err());
        let mut reads = 0;
        let preroll_then_corrupt = move |_: &mut Vec<f32>| {
            reads += 1;
            if reads < 3 {
                Ok(true)
            } else {
                Err("corrupt packet".to_string())
            }
        };
        assert!(TranscriptionSourceStream::new(1, 0, preroll_then_corrupt).is_err());
        let empty = TranscriptionSourceStream::new(1, 0, |_: &mut Vec<f32>| Ok(false)).unwrap();
        assert!(empty.finished && empty.buffered.is_empty());
        assert!(TranscriptionSourceStream::new(2, 0, reader(vec![1.0; 3], 2, 4)).is_err());
    }
}
