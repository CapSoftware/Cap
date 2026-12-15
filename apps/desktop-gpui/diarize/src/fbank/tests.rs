use super::*;

fn tone(hz: f32, ms: usize) -> Vec<f32> {
    (0..ms * 16)
        .map(|i| 0.3 * (2.0 * std::f32::consts::PI * hz * i as f32 / 16_000.0).sin())
        .collect()
}

#[test]
fn frame_count_snips_to_the_edges() {
    assert_eq!(Fbank::frames(0), 0);
    assert_eq!(Fbank::frames(399), 0);
    assert_eq!(Fbank::frames(400), 1);
    assert_eq!(Fbank::frames(559), 1);
    assert_eq!(Fbank::frames(560), 2);
    assert_eq!(Fbank::frames(16_000), 98);
}

#[test]
fn a_tone_peaks_in_the_bin_holding_its_frequency() {
    let mut fbank = Fbank::default();
    let mut out = Vec::new();
    fbank.compute(&tone(1_000.0, 500), 1.0, false, &mut out);
    assert_eq!(out.len(), Fbank::frames(8_000) * NUM_BINS);
    let row = &out[10 * NUM_BINS..11 * NUM_BINS];
    let peak = (0..NUM_BINS)
        .max_by(|&a, &b| row[a].total_cmp(&row[b]))
        .unwrap();
    let low = mel(LOW_HZ);
    let delta = (mel(8_000.0) - low) / (NUM_BINS + 1) as f32;
    let expected = ((mel(1_000.0) - low) / delta - 1.0).round() as usize;
    assert!(
        peak.abs_diff(expected) <= 1,
        "peak {peak}, expected {expected}"
    );
}

#[test]
fn mean_normalisation_centres_every_bin() {
    let mut fbank = Fbank::default();
    let mut out = vec![7.0; 3];
    let mut audio = tone(300.0, 400);
    audio.extend(tone(2_500.0, 400));
    fbank.compute(&audio, 32_768.0, true, &mut out);
    assert_eq!(&out[..3], &[7.0, 7.0, 7.0]);
    let frames = (out.len() - 3) / NUM_BINS;
    for bin in 0..NUM_BINS {
        let mean: f32 = (0..frames)
            .map(|f| out[3 + f * NUM_BINS + bin])
            .sum::<f32>()
            / frames as f32;
        assert!(mean.abs() < 1e-3, "bin {bin} mean {mean}");
    }
}

#[test]
fn silence_gives_finite_floor_values() {
    let mut fbank = Fbank::default();
    let mut out = Vec::new();
    fbank.compute(&vec![0.0; 4_000], 1.0, false, &mut out);
    assert!(!out.is_empty());
    assert!(out.iter().all(|v| v.is_finite()));
    assert!(out.iter().all(|v| (*v - f32::EPSILON.ln()).abs() < 1e-3));
}

#[test]
fn every_mel_bin_has_weights() {
    for (first, weights) in mel_banks() {
        assert!(!weights.is_empty());
        assert!(first + weights.len() <= FFT_LEN / 2);
    }
}

fn speechlike(ms: usize, seed: u32) -> Vec<f32> {
    (0..ms * 16)
        .map(|i| {
            let t = i as f32 / 16_000.0;
            let mut state = seed ^ (i as u32).wrapping_mul(2_654_435_761);
            state ^= state >> 13;
            state = state.wrapping_mul(1_597_334_677);
            let noise = ((state >> 8) as f32 / 16_777_216.0 - 0.5) * 0.06;
            0.3 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
                + 0.17 * (2.0 * std::f32::consts::PI * 840.0 * t + 0.4).sin()
                + noise
        })
        .collect()
}

#[test]
fn streaming_frames_match_full_and_window_slices_are_bit_exact() {
    for (window, scale) in [(Window::Povey, 1.0), (Window::Hamming, 32_768.0)] {
        let audio = speechlike(3_500, 5);
        let mut full = Vec::new();
        Fbank::new(window).compute(&audio, scale, false, &mut full);
        let mut stream = StreamingFrames::new(window, scale);
        let cuts = [
            0usize,
            1,
            399,
            400,
            559,
            560,
            1_234,
            5_000,
            15_999,
            16_000,
            24_000,
            audio.len(),
        ];
        for &cut in &cuts {
            assert!(stream.extend(&audio[..cut]));
            assert_eq!(stream.frames(), Fbank::frames(cut));
        }
        assert_eq!(stream.raw(), full.as_slice());
        for &(a, b) in &[
            (0usize, 24_000usize),
            (12_000, 36_000),
            (24_000, 48_000),
            (8_000, 40_000),
            (1_000, 1_400),
            (321, 24_321),
        ] {
            let mut expected = Vec::new();
            Fbank::new(window).compute(&audio[a..b], scale, true, &mut expected);
            let mut actual = Vec::new();
            if let Some(raw) = stream.raw_window(a, b - a) {
                actual.extend_from_slice(raw);
                mean_center(&mut actual);
            } else {
                Fbank::new(window).compute(&audio[a..b], scale, true, &mut actual);
            }
            assert_eq!(actual, expected, "window {a}..{b}");
        }
        let other = speechlike(1_200, 9);
        assert!(!stream.extend(&other));
        let mut expected = Vec::new();
        Fbank::new(window).compute(&other, scale, false, &mut expected);
        assert_eq!(stream.raw(), expected.as_slice());
    }
}

#[test]
fn streaming_frames_reject_unaligned_and_out_of_range_windows() {
    let audio = speechlike(1_000, 2);
    let mut stream = StreamingFrames::new(Window::Povey, 1.0);
    stream.extend(&audio[..8_000]);
    assert!(stream.raw_window(12_000, 4_000).is_none());
    stream.extend(&audio);
    assert!(stream.raw_window(12_000, 4_000).is_some());
    assert!(stream.raw_window(321, 4_000).is_none());
}
