use crate::AudioData;
use std::ops::Range;

pub enum StereoMode {
    Stereo,
    MonoL,
    MonoR,
}

pub trait AudioSampleSource {
    fn channels(&self) -> u16;
    fn sample_count(&self) -> usize;
    fn sample(&self, index: usize) -> Option<&f32>;
    fn contiguous_frames_from(&self, frame: usize) -> usize {
        self.sample_count().saturating_sub(frame)
    }
    fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
        None
    }
}

impl AudioSampleSource for AudioData {
    fn channels(&self) -> u16 {
        self.channels()
    }

    fn sample_count(&self) -> usize {
        self.samples().len() / self.channels() as usize
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        self.samples().get(index)
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        self.samples().get(range)
    }
}

pub struct AudioRendererTrack<'a, T: AudioSampleSource = AudioData> {
    pub data: &'a T,
    pub gain: f32,
    pub stereo_mode: StereoMode,
    pub offset: isize,
}

pub fn render_audio<T: AudioSampleSource>(
    tracks: &[AudioRendererTrack<'_, T>],
    offset: usize,
    samples: usize,
    out_offset: usize,
    out: &mut [f32],
) -> usize {
    let samples = samples.min(
        tracks
            .iter()
            .filter_map(|t| {
                let track_samples = t.data.sample_count();
                let available = track_samples as i128 - offset as i128 - t.offset as i128;
                if available > 0 {
                    usize::try_from(available).ok()
                } else {
                    None
                }
            })
            .max()
            .unwrap_or(0),
    );

    if samples == 0 {
        return 0;
    }
    let out = &mut out[out_offset..out_offset + samples * 2];
    if let [first, second] = tracks
        && try_render_pair(first, second, offset, out)
    {
        return samples;
    }
    if let [track] = tracks
        && matches!(track.stereo_mode, StereoMode::Stereo)
        && track.data.channels() == 2
    {
        let gain = gain_for_db(track.gain);
        if gain == f32::NEG_INFINITY {
            out.fill(0.0);
            return samples;
        }
        if let Some(first) = offset.checked_add_signed(track.offset)
            && let Some(input) = full_slice(track.data, first, samples, 2)
        {
            let mut index = 0;
            while index < out.len() {
                out[index] = (0.0 + input[index] * gain).clamp(-1.0, 1.0);
                index += 1;
            }
            return samples;
        }
    }
    if let [track] = tracks
        && track.data.channels() == 1
        && try_render_single_mono(track, offset, out)
    {
        return samples;
    }
    out.fill(0.0);

    for track in tracks {
        let gain = gain_for_db(track.gain);
        if gain == f32::NEG_INFINITY {
            continue;
        }
        let source_start = offset as i128 + track.offset as i128;
        let skipped = usize::try_from((-source_start).max(0))
            .unwrap_or(usize::MAX)
            .min(samples);
        let Ok(first) = usize::try_from(source_start.max(0)) else {
            continue;
        };
        let count = (samples - skipped).min(track.data.sample_count().saturating_sub(first));
        if count == 0 {
            continue;
        }
        let output = &mut out[skipped * 2..(skipped + count) * 2];
        match track.data.channels() {
            1 => {
                if let Some(input) = track.data.sample_slice(first..first + count) {
                    for (sample, frame) in input.iter().zip(output.chunks_exact_mut(2)) {
                        frame[0] += sample * 0.707 * gain;
                        frame[1] += sample * 0.707 * gain;
                    }
                } else {
                    for (index, frame) in output.chunks_exact_mut(2).enumerate() {
                        if let Some(sample) = track.data.sample(first + index) {
                            frame[0] += sample * 0.707 * gain;
                            frame[1] += sample * 0.707 * gain;
                        }
                    }
                }
            }
            2 => {
                let input = first
                    .checked_mul(2)
                    .zip((first + count).checked_mul(2))
                    .and_then(|(start, end)| track.data.sample_slice(start..end));
                if let Some(input) = input {
                    // `opt-level = s` does not inline `chunks_exact().zip()`, so this
                    // path was a call per frame and slower than indexing.
                    mix_stereo_slice(input, output, count, &track.stereo_mode, gain);
                } else {
                    for (index, frame) in output.chunks_exact_mut(2).enumerate() {
                        let base = (first + index).saturating_mul(2);
                        let Some(left) = track.data.sample(base) else {
                            continue;
                        };
                        let Some(right) = base.checked_add(1).and_then(|i| track.data.sample(i))
                        else {
                            continue;
                        };
                        mix_stereo(*left, *right, frame, &track.stereo_mode, gain);
                    }
                }
            }
            _ => {}
        }
    }
    for sample in out {
        *sample = sample.clamp(-1.0, 1.0);
    }

    samples
}

fn try_render_pair<T: AudioSampleSource>(
    first: &AudioRendererTrack<'_, T>,
    second: &AudioRendererTrack<'_, T>,
    offset: usize,
    mut out: &mut [f32],
) -> bool {
    let channels = usize::from(first.data.channels());
    if !(1..=2).contains(&channels)
        || second.data.channels() != 2
        || (channels == 2 && !matches!(first.stereo_mode, StereoMode::Stereo))
        || !matches!(second.stereo_mode, StereoMode::Stereo)
    {
        return false;
    }
    let first_gain = gain_for_db(first.gain);
    let second_gain = gain_for_db(second.gain);
    if first_gain == f32::NEG_INFINITY || second_gain == f32::NEG_INFINITY {
        return false;
    }
    let Some(mut first_frame) = offset.checked_add_signed(first.offset) else {
        return false;
    };
    let Some(mut second_frame) = offset.checked_add_signed(second.offset) else {
        return false;
    };
    let frames = out.len() / 2;
    if first.data.sample_count().saturating_sub(first_frame) < frames
        || second.data.sample_count().saturating_sub(second_frame) < frames
    {
        return false;
    }
    while !out.is_empty() {
        let count = (out.len() / 2)
            .min(first.data.contiguous_frames_from(first_frame))
            .min(second.data.contiguous_frames_from(second_frame));
        if count == 0 {
            return false;
        }
        let Some(a) = full_slice(first.data, first_frame, count, channels) else {
            return false;
        };
        let Some(b) = full_slice(second.data, second_frame, count, 2) else {
            return false;
        };
        let (chunk, rest) = out.split_at_mut(count * 2);
        if channels == 1 {
            mix_pair::<1>(a, first_gain, b, second_gain, chunk);
        } else {
            mix_pair::<2>(a, first_gain, b, second_gain, chunk);
        }
        first_frame += count;
        second_frame += count;
        out = rest;
    }
    true
}

fn full_slice<T: AudioSampleSource>(
    source: &T,
    start: usize,
    frames: usize,
    channels: usize,
) -> Option<&[f32]> {
    let range = start.checked_mul(channels)?..start.checked_add(frames)?.checked_mul(channels)?;
    let len = range.len();
    source.sample_slice(range).filter(|s| s.len() == len)
}

fn mix_pair<const CHANNELS: usize>(
    first: &[f32],
    first_gain: f32,
    second: &[f32],
    second_gain: f32,
    out: &mut [f32],
) {
    let sample = |a: f32, b: f32| {
        let a = if CHANNELS == 1 { a * 0.707 } else { a };
        // The general mixer starts from +0.0, which matters when both inputs are -0.0.
        (0.0 + a * first_gain + b * second_gain).clamp(-1.0, 1.0)
    };
    let first = first.as_chunks::<CHANNELS>().0;
    let second = second.as_chunks::<2>().0;
    let out = out.as_chunks_mut::<2>().0;
    assert_eq!(first.len(), out.len());
    assert_eq!(second.len(), out.len());
    for i in 0..out.len() {
        out[i] = [
            sample(first[i][0], second[i][0]),
            sample(first[i][CHANNELS - 1], second[i][1]),
        ];
    }
}

#[inline(never)]
fn try_render_single_mono<T: AudioSampleSource>(
    track: &AudioRendererTrack<'_, T>,
    offset: usize,
    out: &mut [f32],
) -> bool {
    if track.gain <= -30.0 {
        out.fill(0.0);
        return true;
    }
    let Some(first) = offset.checked_add_signed(track.offset) else {
        return false;
    };
    let Some(input) = full_slice(track.data, first, out.len() / 2, 1) else {
        return false;
    };
    let gain = gain_for_db(track.gain);
    for (sample, frame) in input.iter().zip(out.chunks_exact_mut(2)) {
        let sample = (0.0 + sample * 0.707 * gain).clamp(-1.0, 1.0);
        frame.fill(sample);
    }
    true
}

#[inline(always)]
fn mix_stereo_slice(
    input: &[f32],
    output: &mut [f32],
    frames: usize,
    mode: &StereoMode,
    gain: f32,
) {
    let frames = frames.min(input.len() / 2).min(output.len() / 2);
    match mode {
        StereoMode::Stereo => {
            let mut index = 0;
            while index < frames {
                let base = index * 2;
                output[base] += input[base] * gain;
                output[base + 1] += input[base + 1] * gain;
                index += 1;
            }
        }
        StereoMode::MonoL => {
            let mut index = 0;
            while index < frames {
                let base = index * 2;
                let sample = input[base] * gain;
                output[base] += sample;
                output[base + 1] += sample;
                index += 1;
            }
        }
        StereoMode::MonoR => {
            let mut index = 0;
            while index < frames {
                let base = index * 2;
                let sample = input[base + 1] * gain;
                output[base] += sample;
                output[base + 1] += sample;
                index += 1;
            }
        }
    }
}

fn mix_stereo(left: f32, right: f32, frame: &mut [f32], mode: &StereoMode, gain: f32) {
    let (left, right) = match mode {
        StereoMode::Stereo => (left, right),
        StereoMode::MonoL => (left, left),
        StereoMode::MonoR => (right, right),
    };
    frame[0] += left * gain;
    frame[1] += right * gain;
}

fn gain_for_db(db: f32) -> f32 {
    match db {
        // Fully mute when at minimum
        v if v <= -30.0 => f32::NEG_INFINITY,
        v => db_to_linear(v),
    }
}
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Source<'a> {
        data: &'a AudioData,
        slices: bool,
    }

    #[test]
    fn empty_stereo_window_at_large_cursor_preserves_silence() {
        struct EmptyWindow;

        impl AudioSampleSource for EmptyWindow {
            fn channels(&self) -> u16 {
                2
            }

            fn sample_count(&self) -> usize {
                usize::MAX
            }

            fn sample(&self, _index: usize) -> Option<&f32> {
                None
            }
        }

        let mut output = [13.0_f32; 2];
        let tracks = [AudioRendererTrack {
            data: &EmptyWindow,
            gain: 0.0,
            offset: 0,
            stereo_mode: StereoMode::Stereo,
        }];
        assert_eq!(
            render_audio(&tracks, usize::MAX / 2 + 1, 1, 0, &mut output),
            1
        );
        assert_eq!(output, [0.0; 2]);
    }

    impl AudioSampleSource for Source<'_> {
        fn channels(&self) -> u16 {
            self.data.channels()
        }

        fn sample_count(&self) -> usize {
            self.data.sample_count()
        }

        fn sample(&self, index: usize) -> Option<&f32> {
            self.data.sample(index)
        }

        fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
            self.slices.then(|| self.data.sample_slice(range)).flatten()
        }
    }

    fn assert_single_track_mixing_matches_indexed_samples(channels: u16) {
        let data = AudioData::from_raw_f32(
            vec![
                0.0,
                -0.0,
                -2.0,
                2.0,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::from_bits(0x7fc0_1234),
                f32::from_bits(1),
                -f32::from_bits(1),
                0.25,
                -0.25,
                1.0,
                -1.0,
                0.5,
            ],
            channels,
        );
        for gain in [
            f32::NEG_INFINITY,
            -31.0,
            -30.0,
            -6.0,
            0.0,
            6.0,
            f32::INFINITY,
            f32::NAN,
        ] {
            for offset in [-3, 0, 2] {
                for cursor in [0, 1, 4, 100] {
                    for count in [0, 1, 3, 16] {
                        for mode in [0, 1, 2] {
                            let render = |slices| {
                                let source = Source {
                                    data: &data,
                                    slices,
                                };
                                let track = AudioRendererTrack {
                                    data: &source,
                                    gain,
                                    offset,
                                    stereo_mode: match mode {
                                        1 => StereoMode::MonoL,
                                        2 => StereoMode::MonoR,
                                        _ => StereoMode::Stereo,
                                    },
                                };
                                let mut output = [13.0_f32; 36];
                                let rendered =
                                    render_audio(&[track], cursor, count, 2, &mut output);
                                (rendered, output)
                            };
                            let (expected_count, expected) = render(false);
                            let (actual_count, actual) = render(true);
                            assert_eq!(actual_count, expected_count);
                            for (actual, expected) in actual.into_iter().zip(expected) {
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
    fn single_stereo_mixing_matches_indexed_samples_at_boundaries() {
        assert_single_track_mixing_matches_indexed_samples(2);
    }

    #[test]
    fn single_mono_mixing_matches_indexed_samples_at_boundaries() {
        assert_single_track_mixing_matches_indexed_samples(1);
    }

    #[test]
    fn two_track_mix_matches_indexed_samples_for_gains_and_channel_modes() {
        let values = [
            -0.0,
            0.0,
            -2.0,
            2.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::from_bits(1),
            -f32::from_bits(1),
            0.75,
            -0.25,
            0.5,
        ];
        let system = AudioData::from_raw_f32(values.repeat(2), 2);
        for channels in [1, 2] {
            let mic = AudioData::from_raw_f32(values.repeat(usize::from(channels)), channels);
            for gain in [-30.0, -29.9, 0.0, 6.0, f32::INFINITY, f32::NAN] {
                for mode in 0..=3 {
                    let render = |slices| {
                        let mic = Source { data: &mic, slices };
                        let system = Source {
                            data: &system,
                            slices,
                        };
                        let tracks = [
                            AudioRendererTrack {
                                data: &mic,
                                gain,
                                offset: 0,
                                stereo_mode: match mode {
                                    1 => StereoMode::MonoL,
                                    2 => StereoMode::MonoR,
                                    _ => StereoMode::Stereo,
                                },
                            },
                            AudioRendererTrack {
                                data: &system,
                                gain: -3.0,
                                offset: 0,
                                stereo_mode: if mode == 3 {
                                    StereoMode::MonoL
                                } else {
                                    StereoMode::Stereo
                                },
                            },
                        ];
                        let mut out = [13.0; 28];
                        assert_eq!(render_audio(&tracks, 0, 12, 2, &mut out), 12);
                        out.map(|sample| {
                            if sample.is_nan() {
                                f32::NAN.to_bits()
                            } else {
                                sample.to_bits()
                            }
                        })
                    };
                    assert_eq!(render(true), render(false));
                }
            }
        }
    }

    #[test]
    fn partial_stereo_slices_keep_the_unavailable_tail_silent() {
        struct PartialSlice;
        impl AudioSampleSource for PartialSlice {
            fn channels(&self) -> u16 {
                2
            }
            fn sample_count(&self) -> usize {
                4
            }
            fn sample(&self, _index: usize) -> Option<&f32> {
                None
            }
            fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
                Some(&[0.25, -0.5, 0.75, -2.0])
            }
        }
        let tracks = [AudioRendererTrack {
            data: &PartialSlice,
            gain: 0.0,
            offset: 0,
            stereo_mode: StereoMode::Stereo,
        }];
        let mut output = [13.0_f32; 12];
        assert_eq!(render_audio(&tracks, 0, 4, 2, &mut output), 4);
        assert_eq!(
            output,
            [
                13.0, 13.0, 0.25, -0.5, 0.75, -1.0, 0.0, 0.0, 0.0, 0.0, 13.0, 13.0
            ]
        );
    }

    #[test]
    fn partial_mono_slices_keep_the_unavailable_tail_silent() {
        struct PartialSlice;
        impl AudioSampleSource for PartialSlice {
            fn channels(&self) -> u16 {
                1
            }
            fn sample_count(&self) -> usize {
                4
            }
            fn sample(&self, _index: usize) -> Option<&f32> {
                None
            }
            fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
                Some(&[0.25, -0.5])
            }
        }
        let tracks = [AudioRendererTrack {
            data: &PartialSlice,
            gain: 0.0,
            offset: 0,
            stereo_mode: StereoMode::Stereo,
        }];
        let mut output = [13.0_f32; 12];
        assert_eq!(render_audio(&tracks, 0, 4, 2, &mut output), 4);
        assert_eq!(
            output,
            [
                13.0,
                13.0,
                0.25 * 0.707,
                0.25 * 0.707,
                -0.5 * 0.707,
                -0.5 * 0.707,
                0.0,
                0.0,
                0.0,
                0.0,
                13.0,
                13.0
            ]
        );
    }

    fn assert_muted_tracks_do_not_read_samples(channels: u16) {
        struct Muted(u16);
        impl AudioSampleSource for Muted {
            fn channels(&self) -> u16 {
                self.0
            }
            fn sample_count(&self) -> usize {
                4
            }
            fn sample(&self, _index: usize) -> Option<&f32> {
                panic!("muted sample read")
            }
            fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
                panic!("muted slice read")
            }
        }
        for gain in [f32::NEG_INFINITY, -31.0, -30.0] {
            let tracks = [AudioRendererTrack {
                data: &Muted(channels),
                gain,
                offset: 0,
                stereo_mode: StereoMode::Stereo,
            }];
            let mut output = [13.0_f32; 12];
            assert_eq!(render_audio(&tracks, 0, 4, 2, &mut output), 4);
            assert_eq!(
                output,
                [
                    13.0, 13.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 13.0, 13.0
                ]
            );
        }
    }

    #[test]
    fn muted_stereo_tracks_do_not_read_samples() {
        assert_muted_tracks_do_not_read_samples(2);
    }

    #[test]
    fn muted_mono_tracks_do_not_read_samples() {
        assert_muted_tracks_do_not_read_samples(1);
    }

    #[test]
    fn contiguous_and_indexed_mixing_preserve_sample_bits_and_output_bounds() {
        let data = [
            AudioData::from_raw_f32(vec![0.5, -0.75, 0.25, -0.5], 1),
            AudioData::from_raw_f32(vec![0.25, -0.5, 0.75, 0.125, -0.25, 0.5], 2),
            AudioData::from_raw_f32(vec![0.5, -0.75, -0.25, 0.25, 0.125, -0.5, 0.25, 0.75], 2),
        ];
        let expected = [
            1095761920, 1095761920, 1059061760, 3206545408, 1048576000, 1061158912, 1056243188,
            3189113880, 3197074670, 1046545956, 1043660276, 1043660276, 3199532532, 3199532532,
            1095761920, 1095761920, 1095761920, 1095761920,
        ];
        for slices in [false, true] {
            let sources = data.each_ref().map(|data| Source { data, slices });
            let tracks = [
                AudioRendererTrack {
                    data: &sources[0],
                    gain: 0.0,
                    offset: -2,
                    stereo_mode: StereoMode::Stereo,
                },
                AudioRendererTrack {
                    data: &sources[1],
                    gain: 0.0,
                    offset: 1,
                    stereo_mode: StereoMode::MonoR,
                },
                AudioRendererTrack {
                    data: &sources[2],
                    gain: 0.0,
                    offset: 0,
                    stereo_mode: StereoMode::Stereo,
                },
            ];
            let mut output = [13.0_f32; 18];
            assert_eq!(render_audio(&tracks, 0, 7, 2, &mut output), 6);
            assert_eq!(output.map(f32::to_bits), expected);
        }
    }

    fn track(data: &AudioData, offset: isize) -> AudioRendererTrack<'_> {
        AudioRendererTrack {
            data,
            gain: 0.0,
            stereo_mode: StereoMode::Stereo,
            offset,
        }
    }

    // The mix read index is `offset + i + track.offset`, so the cursor and the
    // per-track offset both move the source read position.
    #[test]
    fn reads_from_cursor_and_track_offset() {
        // Stereo ramp: frame k carries L = R = (k + 1) / 100.
        let mut samples = Vec::new();
        for k in 0..10 {
            let v = (k as f32 + 1.0) / 100.0;
            samples.push(v);
            samples.push(v);
        }
        let data = AudioData::from_raw_f32(samples, 2);

        let mut out = vec![0.0; 4 * 2];
        let rendered = render_audio(&[track(&data, 0)], 3, 4, 0, &mut out);
        assert_eq!(rendered, 4);
        // cursor 3 -> first output frame reads source frame 3 (value 0.04).
        assert!((out[0] - 0.04).abs() < 1e-6);
        assert!((out[2] - 0.05).abs() < 1e-6);

        let mut out = vec![0.0; 4 * 2];
        render_audio(&[track(&data, 2)], 3, 4, 0, &mut out);
        // cursor 3 + track offset 2 -> source frame 5 (value 0.06).
        assert!((out[0] - 0.06).abs() < 1e-6);
    }

    #[test]
    fn negative_offset_delays_track_with_leading_silence() {
        let mut samples = Vec::new();
        for k in 0..4 {
            let v = (k as f32 + 1.0) / 10.0;
            samples.push(v);
            samples.push(v);
        }
        let data = AudioData::from_raw_f32(samples, 2);

        let mut out = vec![0.0; 6 * 2];
        let rendered = render_audio(&[track(&data, -2)], 0, 6, 0, &mut out);

        assert_eq!(rendered, 6);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[2], 0.0);
        assert!((out[4] - 0.1).abs() < 1e-6);
        assert!((out[10] - 0.4).abs() < 1e-6);
    }

    // Regression guard for commit 2a6dce7: render mixes up to the LONGEST track
    // and pads shorter tracks with silence (the `.max()` in render_audio). A
    // `.min()` here would truncate the mix to the shortest track.
    #[test]
    fn mixes_to_longest_track_padding_short_with_silence() {
        let long = AudioData::from_raw_f32(vec![0.5; 20], 2); // 10 stereo frames
        let short = AudioData::from_raw_f32(vec![0.25; 8], 2); // 4 stereo frames

        let mut out = vec![0.0; 10 * 2];
        let rendered = render_audio(&[track(&long, 0), track(&short, 0)], 0, 10, 0, &mut out);

        assert_eq!(
            rendered, 10,
            "must render up to the longest track, not the shortest"
        );
        // Frames 0..4 mix both tracks.
        assert!((out[0] - 0.75).abs() < 1e-6);
        assert!((out[3 * 2] - 0.75).abs() < 1e-6);
        // Frames 4..10: short track exhausted -> contributes silence, long track remains.
        assert!((out[4 * 2] - 0.5).abs() < 1e-6);
        assert!((out[9 * 2] - 0.5).abs() < 1e-6);
    }
}
