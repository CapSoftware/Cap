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

pub fn assemble_transcription_audio(
    takes: &[TranscriptionAudioTake],
    sample_rate: u32,
) -> Result<Vec<f32>, String> {
    let mut output = Vec::new();
    for take in takes {
        append_transcription_audio(&mut output, take, sample_rate)?;
    }
    Ok(output)
}

fn clipped_samples(
    source: &TranscriptionAudioSource,
    sample_rate: u32,
    frames: usize,
) -> Result<(usize, &[f32]), String> {
    let offset = offset_samples(source.offset_secs, sample_rate)? as i128;
    let source_frames = source.samples.len() / source.channels;
    let first = (-offset).clamp(0, frames as i128) as usize;
    let end = (source_frames as i128 - offset).clamp(0, frames as i128) as usize;
    if first == end {
        return Ok((first, &[]));
    }
    let start = (first as i128 + offset) as usize * source.channels;
    Ok((
        first,
        &source.samples[start..start + (end - first) * source.channels],
    ))
}

fn downmix<const N: usize>(frame: &[f32; N]) -> f32 {
    // The original zero-filled accumulator turns a lone -0.0 into +0.0.
    if N == 1 {
        0.0 + frame[0]
    } else {
        0.0 + (frame[0] + frame[1]) / 2.0
    }
}

fn append_tracks<const A: usize, const B: usize>(
    output: &mut Vec<f32>,
    frames: usize,
    (a, left): (usize, &[f32]),
    (b, right): (usize, &[f32]),
) {
    let left = left.as_chunks::<A>().0;
    let right = right.as_chunks::<B>().0;
    let start = output.len();
    let (prefix_a, left) = left.split_at(b.saturating_sub(a).min(left.len()));
    let (prefix_b, right) = right.split_at(a.saturating_sub(b).min(right.len()));
    output.resize(start + a.min(b), 0.0);
    output.extend(prefix_a.iter().map(downmix));
    output.extend(prefix_b.iter().map(downmix));
    output.resize(start + a.max(b), 0.0);
    let overlap = left.len().min(right.len());
    output.extend(
        left[..overlap]
            .iter()
            .zip(&right[..overlap])
            .map(|(l, r)| (downmix(l) + downmix(r)) / 2.0),
    );
    output.extend(left[overlap..].iter().map(downmix));
    output.extend(right[overlap..].iter().map(downmix));
    output.resize(start + frames, 0.0);
}

pub fn append_transcription_audio(
    output: &mut Vec<f32>,
    take: &TranscriptionAudioTake,
    sample_rate: u32,
) -> Result<(), String> {
    if sample_rate == 0 {
        return Err("Audio sample rate must be positive".to_string());
    }

    let frames = sample_count(take.display_duration_secs, sample_rate, "Display duration")?;
    for source in &take.sources {
        if source.channels == 0 {
            return Err("Audio source must have at least one channel".to_string());
        }
        if source.samples.len() % source.channels != 0 {
            return Err("Audio source samples are not channel aligned".to_string());
        }
        offset_samples(source.offset_secs, sample_rate)?;
    }

    output
        .try_reserve_exact(frames)
        .map_err(|_| "Transcription audio is too large".to_string())?;
    if let [first, rest @ ..] = take.sources.as_slice()
        && rest.len() <= 1
        && take.sources.iter().all(|s| s.channels <= 2)
    {
        let left = clipped_samples(first, sample_rate, frames)?;
        let (channels, right) = match rest.first() {
            Some(second) => (
                second.channels,
                clipped_samples(second, sample_rate, frames)?,
            ),
            None => (1, (0, &[][..])),
        };
        match (first.channels, channels) {
            (1, 1) => append_tracks::<1, 1>(output, frames, left, right),
            (1, 2) => append_tracks::<1, 2>(output, frames, left, right),
            (2, 1) => append_tracks::<2, 1>(output, frames, left, right),
            _ => append_tracks::<2, 2>(output, frames, left, right),
        }
        return Ok(());
    }
    let mut boundaries = Vec::new();
    boundaries
        .try_reserve_exact(take.sources.len() * 2)
        .map_err(|_| "Transcription audio is too large".to_string())?;
    let start = output.len();
    output.resize(start + frames, 0.0);
    let sums = &mut output[start..];

    for source in &take.sources {
        let (first, samples) = clipped_samples(source, sample_rate, frames)?;
        if samples.is_empty() {
            continue;
        }
        let end = first + samples.len() / source.channels;
        boundaries.push((first, true));
        boundaries.push((end, false));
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

#[cfg(test)]
mod tests {
    use super::{
        TranscriptionAudioSource, TranscriptionAudioTake, append_transcription_audio,
        assemble_transcription_audio, offset_samples, sample_count,
    };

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
    fn paired_tracks_match_per_sample_mixing_across_clipped_and_disjoint_ranges() {
        for first in [1, 2] {
            for second in [1, 2] {
                for a in [-3.0, -1.0, 0.0, 0.25, 3.0] {
                    for b in [-2.0, -0.5, 0.0, 0.75, 2.0] {
                        let take = take(
                            2.5,
                            vec![
                                source(vec![-0.0, 0.5, -0.25, 0.75, 1.0, -0.5], first, a),
                                source(vec![0.25, -0.5, 0.125, 1.0], second, b),
                            ],
                        );
                        let mut output = vec![-0.0];
                        append_transcription_audio(&mut output, &take, 4).unwrap();
                        assert_eq!(output[0].to_bits(), (-0.0_f32).to_bits());
                        assert_eq!(bits(&output[1..]), bits(&reference(&take, 4)));
                    }
                }
            }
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
}
