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
    if let [track] = tracks
        && matches!(track.stereo_mode, StereoMode::Stereo)
        && track.data.channels() == 2
    {
        let gain = gain_for_db(track.gain);
        if gain == f32::NEG_INFINITY {
            out.fill(0.0);
            return samples;
        }
        if let Ok(first) = usize::try_from(offset as i128 + track.offset as i128)
            && let Some(first) = first.checked_mul(2)
            && let Some(end) = first.checked_add(out.len())
            && let Some(input) = track.data.sample_slice(first..end)
            && input.len() == out.len()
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
    if let [first, second] = tracks
        && try_render_two_tracks(first, second, offset, out)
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
    let Ok(first) = usize::try_from(offset as i128 + track.offset as i128) else {
        return false;
    };
    let samples = out.len() / 2;
    let Some(end) = first.checked_add(samples) else {
        return false;
    };
    let Some(input) = track.data.sample_slice(first..end) else {
        return false;
    };
    if input.len() != samples {
        return false;
    }
    let gain = gain_for_db(track.gain);
    for (sample, frame) in input.iter().zip(out.chunks_exact_mut(2)) {
        let sample = (0.0 + sample * 0.707 * gain).clamp(-1.0, 1.0);
        frame.fill(sample);
    }
    true
}

fn full_track_slice<'a, T: AudioSampleSource>(
    track: &AudioRendererTrack<'a, T>,
    offset: usize,
    frames: usize,
) -> Option<&'a [f32]> {
    let channels = usize::from(track.data.channels());
    let first = usize::try_from(offset as i128 + track.offset as i128).ok()?;
    let start = first.checked_mul(channels)?;
    let len = frames.checked_mul(channels)?;
    let end = start.checked_add(len)?;
    let slice = track.data.sample_slice(start..end)?;
    (slice.len() == len).then_some(slice)
}

fn try_render_single_track<T: AudioSampleSource>(
    track: &AudioRendererTrack<'_, T>,
    offset: usize,
    out: &mut [f32],
) -> bool {
    let gain = gain_for_db(track.gain);
    if gain == f32::NEG_INFINITY {
        out.fill(0.0);
        return true;
    }
    match track.data.channels() {
        1 => try_render_single_mono(track, offset, out),
        2 if matches!(track.stereo_mode, StereoMode::Stereo) => {
            let Some(input) = full_track_slice(track, offset, out.len() / 2) else {
                return false;
            };
            for (dst, &src) in out.iter_mut().zip(input) {
                *dst = (0.0 + src * gain).clamp(-1.0, 1.0);
            }
            true
        }
        _ => false,
    }
}

fn try_render_two_tracks<T: AudioSampleSource>(
    first: &AudioRendererTrack<'_, T>,
    second: &AudioRendererTrack<'_, T>,
    offset: usize,
    out: &mut [f32],
) -> bool {
    let g0 = gain_for_db(first.gain);
    let g1 = gain_for_db(second.gain);
    if g0 == f32::NEG_INFINITY && g1 == f32::NEG_INFINITY {
        out.fill(0.0);
        return true;
    }
    if g0 == f32::NEG_INFINITY {
        return try_render_single_track(second, offset, out);
    }
    if g1 == f32::NEG_INFINITY {
        return try_render_single_track(first, offset, out);
    }
    let frames = out.len() / 2;
    match (first.data.channels(), second.data.channels()) {
        (2, 2)
            if matches!(first.stereo_mode, StereoMode::Stereo)
                && matches!(second.stereo_mode, StereoMode::Stereo) =>
        {
            let (Some(a), Some(b)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            for ((dst, &sa), &sb) in out.iter_mut().zip(a).zip(b) {
                *dst = ((0.0 + sa * g0) + sb * g1).clamp(-1.0, 1.0);
            }
            true
        }
        (1, 2) if matches!(second.stereo_mode, StereoMode::Stereo) => {
            let (Some(mono), Some(stereo)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            for ((&m, s_frame), o_frame) in mono
                .iter()
                .zip(stereo.chunks_exact(2))
                .zip(out.chunks_exact_mut(2))
            {
                let mv = 0.0 + m * 0.707 * g0;
                o_frame[0] = (mv + s_frame[0] * g1).clamp(-1.0, 1.0);
                o_frame[1] = (mv + s_frame[1] * g1).clamp(-1.0, 1.0);
            }
            true
        }
        (2, 1) if matches!(first.stereo_mode, StereoMode::Stereo) => {
            let (Some(stereo), Some(mono)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            for ((s_frame, &m), o_frame) in stereo
                .chunks_exact(2)
                .zip(mono)
                .zip(out.chunks_exact_mut(2))
            {
                let mv = m * 0.707 * g1;
                o_frame[0] = ((0.0 + s_frame[0] * g0) + mv).clamp(-1.0, 1.0);
                o_frame[1] = ((0.0 + s_frame[1] * g0) + mv).clamp(-1.0, 1.0);
            }
            true
        }
        (1, 1) => {
            let (Some(a), Some(b)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            for ((&sa, &sb), frame) in a.iter().zip(b).zip(out.chunks_exact_mut(2)) {
                let sample = ((0.0 + sa * 0.707 * g0) + sb * 0.707 * g1).clamp(-1.0, 1.0);
                frame[0] = sample;
                frame[1] = sample;
            }
            true
        }
        _ => false,
    }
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

    #[test]
    fn two_track_fused_mixing_matches_indexed_samples_bit_for_bit() {
        let edge_values = [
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
            -0.75,
            0.625,
            0.125,
            -0.875,
            0.33,
            -0.44,
        ];
        let mono_a = AudioData::from_raw_f32(edge_values.to_vec(), 1);
        let mono_b = AudioData::from_raw_f32(edge_values.iter().rev().copied().collect(), 1);
        let stereo_a = AudioData::from_raw_f32(
            edge_values
                .iter()
                .chain(edge_values.iter().rev())
                .copied()
                .collect(),
            2,
        );
        let stereo_b = AudioData::from_raw_f32(
            edge_values
                .iter()
                .rev()
                .chain(edge_values.iter())
                .copied()
                .collect(),
            2,
        );

        let pairs: [(&AudioData, &AudioData); 4] = [
            (&stereo_a, &stereo_b),
            (&mono_a, &stereo_b),
            (&stereo_a, &mono_b),
            (&mono_a, &mono_b),
        ];
        let gains = [
            f32::NEG_INFINITY,
            -31.0,
            -30.0,
            -6.0,
            0.0,
            6.0,
            f32::INFINITY,
            f32::NAN,
        ];

        for (a, b) in pairs {
            for &g0 in &gains {
                for &g1 in &gains {
                    for &offset in &[-2isize, 0, 1] {
                        for &count in &[0usize, 1, 3, 4, 5, 8, 9, 13, 17] {
                            let render = |slices| {
                                let s0 = Source { data: a, slices };
                                let s1 = Source { data: b, slices };
                                let tracks = [
                                    AudioRendererTrack {
                                        data: &s0,
                                        gain: g0,
                                        offset,
                                        stereo_mode: StereoMode::Stereo,
                                    },
                                    AudioRendererTrack {
                                        data: &s1,
                                        gain: g1,
                                        offset: 0,
                                        stereo_mode: StereoMode::Stereo,
                                    },
                                ];
                                let mut output = [13.0_f32; 40];
                                let rendered = render_audio(&tracks, 1, count, 2, &mut output);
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
}
