use crate::{
    AudioSampleSource, VoiceEnhancer,
    voice_dsp::{Compressor, LoudnessMeter, NativeVoiceFilter},
};
use std::sync::atomic::{AtomicUsize, Ordering};

pub const VOICE_PROFILE_SAMPLES: usize = 16 * 48_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VoiceProfile {
    pub gain_db: f32,
    pub makeup_db: f32,
}

struct ProfileSource<'a, T> {
    source: &'a T,
    frames: usize,
    channels: u16,
}

impl<T: AudioSampleSource> AudioSampleSource for ProfileSource<'_, T> {
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_count(&self) -> usize {
        self.frames
    }
    fn sample(&self, index: usize) -> Option<&f32> {
        if index / usize::from(self.channels) < self.frames {
            self.source.sample(index)
        } else {
            None
        }
    }
}

impl VoiceProfile {
    pub fn analyze(source: &(impl AudioSampleSource + Sync)) -> Self {
        Self::try_analyze(source).unwrap_or_else(|| {
            tracing::warn!("Could not estimate Studio Sound voice level");
            Self::default()
        })
    }

    fn try_analyze(source: &(impl AudioSampleSource + Sync)) -> Option<Self> {
        let channels = source.channels().clamp(1, 2);
        let frames = source.sample_count().min(VOICE_PROFILE_SAMPLES);
        let source = ProfileSource {
            source,
            frames,
            channels,
        };
        let window = frames.min(24_000);
        if window < 480 {
            return Some(Self::default());
        }
        let windows = (frames / window).clamp(1, 8);
        let window_start = |index: usize| {
            if windows == 1 {
                0
            } else {
                (frames - window) * index / (windows - 1)
            }
        };
        let mut samples = Vec::with_capacity(windows * window * usize::from(channels));
        let mut speech_frames = 0;
        let parallelism = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1);
        if windows == 1 || parallelism <= 1 {
            for index in 0..windows {
                let mut enhancer = VoiceEnhancer::new(channels);
                let audio = enhancer.render(&source, window_start(index), window);
                speech_frames += enhancer.speech_frames();
                samples.extend_from_slice(audio.samples());
            }
        } else {
            let workers = windows.min(parallelism);
            let next = AtomicUsize::new(0);
            let mut results: Vec<(usize, Vec<f32>, usize)> = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for _ in 0..workers {
                    let next = &next;
                    let source = &source;
                    handles.push(scope.spawn(move || {
                        let mut local = Vec::new();
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            if index >= windows {
                                break;
                            }
                            let mut enhancer = VoiceEnhancer::new(channels);
                            let audio = enhancer.render(source, window_start(index), window);
                            local.push((index, audio.samples().to_vec(), enhancer.speech_frames()));
                        }
                        local
                    }));
                }
                let mut collected = Vec::with_capacity(windows);
                for handle in handles {
                    if let Ok(local) = handle.join() {
                        collected.extend(local);
                    }
                }
                collected
            });
            results.sort_by_key(|(index, _, _)| *index);
            for (_, window_samples, speech) in results {
                speech_frames += speech;
                samples.extend_from_slice(&window_samples);
            }
        }
        if speech_frames < 20 {
            return Some(Self::default());
        }
        let Some(level) = measure(&samples, channels, None) else {
            return Some(Self::default());
        };
        if level < -60.0 {
            return Some(Self::default());
        }
        let gain_db = (-16.0 - level).clamp(-12.0, 24.0);
        let compressed = measure(&samples, channels, Some(gain_db)).unwrap_or(-16.0);
        Some(Self {
            gain_db,
            makeup_db: (-16.0 - compressed).clamp(-6.0, 6.0),
        })
    }
}

fn measure(samples: &[f32], channels: u16, gain_db: Option<f32>) -> Option<f32> {
    let channels = usize::from(channels.clamp(1, 2));
    let mut meter = LoudnessMeter::new(channels);
    let block_samples = 4_800 * channels;
    let mut compressor = gain_db.map(|_| Compressor::new(channels));
    let gain = gain_db
        .map(|gain_db| 10.0_f64.powf(f64::from(gain_db) / 20.0))
        .unwrap_or(1.0);
    let mut processed = Vec::with_capacity(block_samples);
    let mut frame = [0.0_f64; 2];
    for chunk in samples.chunks(block_samples) {
        if chunk.len() < block_samples {
            break;
        }
        if let Some(compressor) = &mut compressor {
            processed.clear();
            for input in chunk.chunks_exact(channels) {
                for (slot, &sample) in frame[..channels].iter_mut().zip(input) {
                    *slot = f64::from(sample) * gain;
                }
                compressor.process_frame(&mut frame[..channels]);
                for slot in &frame[..channels] {
                    processed.push(*slot as f32);
                }
            }
            meter.process(&processed);
        } else {
            meter.process(chunk);
        }
    }
    meter.integrated()
}

pub(crate) struct VoiceFilter {
    inner: NativeVoiceFilter,
}

impl VoiceFilter {
    pub(crate) fn new(channels: u16, gain_db: f32, makeup_db: f32) -> Self {
        Self {
            inner: NativeVoiceFilter::new(channels, gain_db, makeup_db),
        }
    }

    pub(crate) fn process(
        &mut self,
        samples: &[f32],
        output: &mut std::collections::VecDeque<f32>,
    ) {
        self.inner.process(samples, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn voice_like(frames: usize, channels: u16, seed: u64) -> Vec<f32> {
        let mut state = seed | 1;
        let mut samples = Vec::with_capacity(frames * usize::from(channels));
        for frame in 0..frames {
            let t = frame as f64 / 48_000.0;
            let envelope = ((t * 2.3).sin() * 0.5 + 0.5).powi(2);
            let pitch = 150.0 + 35.0 * (t * 2.1).sin();
            let voice = (t * std::f64::consts::TAU * pitch).sin() * 0.32
                + (t * std::f64::consts::TAU * pitch * 2.0).sin() * 0.12
                + (t * std::f64::consts::TAU * pitch * 3.0).sin() * 0.06;
            for channel in 0..channels {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let noise = (state >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
                let value = ((voice + noise * 0.18) * envelope * 0.7) as f32;
                samples.push(if channel == 0 { value } else { value * 0.8 });
            }
        }
        samples
    }

    fn run_native(
        samples: &[f32],
        channels: u16,
        gain_db: f32,
        makeup_db: f32,
        chunk_frames: usize,
    ) -> Vec<f32> {
        let ch = usize::from(channels);
        let mut filter = NativeVoiceFilter::new(channels, gain_db, makeup_db);
        let mut pending = VecDeque::new();
        let mut output = Vec::new();
        for chunk in samples.chunks(chunk_frames * ch) {
            filter.process(chunk, &mut pending);
            output.extend(pending.drain(..));
        }
        let zeros = vec![0.0; chunk_frames * ch];
        let mut guard = 0;
        while output.len() < samples.len() && guard < 10_000 {
            filter.process(&zeros, &mut pending);
            output.extend(pending.drain(..));
            guard += 1;
        }
        output.truncate(samples.len());
        output
    }

    fn run_reference(
        samples: &[f32],
        channels: u16,
        gain_db: f32,
        makeup_db: f32,
        chunk_frames: usize,
    ) -> Vec<f32> {
        let ch = usize::from(channels);
        let profile = VoiceProfile { gain_db, makeup_db };
        let mut filter = ffmpeg_reference::VoiceFilter::new(
            channels,
            &ffmpeg_reference::profile_filter(profile, channels),
        )
        .unwrap();
        let mut pending = VecDeque::new();
        let mut output = Vec::new();
        for chunk in samples.chunks(chunk_frames * ch) {
            filter.process(chunk, &mut pending).unwrap();
            output.extend(pending.drain(..));
        }
        let zeros = vec![0.0; chunk_frames * ch];
        let mut guard = 0;
        while output.len() < samples.len() && guard < 10_000 {
            filter.process(&zeros, &mut pending).unwrap();
            output.extend(pending.drain(..));
            guard += 1;
        }
        output.truncate(samples.len());
        output
    }

    struct Comparison {
        rms_diff: f64,
        max_diff: f32,
        reference_rms: f64,
        correlation: f64,
        peak_native: f32,
        peak_reference: f32,
    }

    fn compare(native: &[f32], reference: &[f32]) -> Comparison {
        assert_eq!(native.len(), reference.len());
        let mut diff = 0.0;
        let mut ref_power = 0.0;
        let mut native_power = 0.0;
        let mut dot = 0.0;
        let mut max_diff = 0.0_f32;
        let mut peak_native = 0.0_f32;
        let mut peak_reference = 0.0_f32;
        for (&a, &b) in native.iter().zip(reference) {
            assert!(a.is_finite() && b.is_finite());
            let d = (a - b) as f64;
            diff += d * d;
            ref_power += f64::from(b) * f64::from(b);
            native_power += f64::from(a) * f64::from(a);
            dot += f64::from(a) * f64::from(b);
            max_diff = max_diff.max((a - b).abs());
            peak_native = peak_native.max(a.abs());
            peak_reference = peak_reference.max(b.abs());
        }
        let len = native.len().max(1) as f64;
        let correlation = if ref_power > 0.0 && native_power > 0.0 {
            dot / (ref_power.sqrt() * native_power.sqrt())
        } else {
            1.0
        };
        Comparison {
            rms_diff: (diff / len).sqrt(),
            max_diff,
            reference_rms: (ref_power / len).sqrt(),
            correlation,
            peak_native,
            peak_reference,
        }
    }

    fn assert_close(label: &str, native: &[f32], reference: &[f32]) {
        let c = compare(native, reference);
        let relative = if c.reference_rms > 1e-9 {
            c.rms_diff / c.reference_rms
        } else {
            c.rms_diff
        };
        let tolerance = 1e-3 + c.reference_rms * 1e-3;
        assert!(
            c.rms_diff <= tolerance,
            "{label}: rms_diff {} exceeds tolerance {tolerance}",
            c.rms_diff
        );
        assert!(
            relative <= 0.005 || c.rms_diff <= 2e-4,
            "{label}: relative error {relative}"
        );
        assert!(
            c.correlation >= 0.9999,
            "{label}: correlation {}",
            c.correlation
        );
        // Tiny filter rounding can still flip a limiter lookahead tie by one sample, so
        // isolated transients differ slightly even when RMS and peaks match closely.
        assert!(c.max_diff <= 0.05, "{label}: max_diff {}", c.max_diff);
        assert!(
            c.peak_native <= 0.86,
            "{label}: peak_native {}",
            c.peak_native
        );
        assert!(
            (c.peak_native - c.peak_reference).abs() <= 0.01,
            "{label}: peak mismatch native {} reference {}",
            c.peak_native,
            c.peak_reference
        );
    }

    #[test]
    fn native_chain_tracks_ffmpeg_reference_across_signals_and_rates() {
        ffmpeg::init().unwrap();
        for channels in [1u16, 2] {
            let ch = usize::from(channels);
            let voice = voice_like(48_000 * 2 + 12_345, channels, 9);
            let gains = [(12.0_f32, 2.0_f32), (-6.0, -3.0), (0.0, 0.0)];
            for (gain, makeup) in gains {
                let reference = run_reference(&voice, channels, gain, makeup, 480);
                let mut baseline_bits = None;
                for chunk in [1, 480, 479, 481, 4096] {
                    if chunk != 480 && (gain, makeup) != (12.0, 2.0) {
                        continue;
                    }
                    let native = run_native(&voice, channels, gain, makeup, chunk);
                    let bits: Vec<u32> = native.iter().map(|value| value.to_bits()).collect();
                    if let Some(expected) = &baseline_bits {
                        assert_eq!(&bits, expected, "chunk {chunk} changed native output");
                    } else {
                        baseline_bits = Some(bits);
                    }
                    assert_close(
                        &format!("voice ch={channels} gain={gain} makeup={makeup} chunk={chunk}"),
                        &native,
                        &reference,
                    );
                }
            }

            let silence = vec![0.0_f32; 48_000 * ch];
            assert_close(
                &format!("silence ch={channels}"),
                &run_native(&silence, channels, 12.0, 2.0, 480),
                &run_reference(&silence, channels, 12.0, 2.0, 480),
            );

            let mut impulse = vec![0.0_f32; 24_000 * ch];
            impulse[5_333 * ch] = 0.85;
            assert_close(
                &format!("impulse ch={channels}"),
                &run_native(&impulse, channels, 12.0, 2.0, 480),
                &run_reference(&impulse, channels, 12.0, 2.0, 480),
            );

            let mut steps = vec![0.0_f32; 48_000 * ch];
            for frame in 4_000..20_000 {
                let value = if frame < 9_000 { 0.5 } else { -0.75 };
                for channel in 0..ch {
                    steps[frame * ch + channel] = value;
                }
            }
            assert_close(
                &format!("steps ch={channels}"),
                &run_native(&steps, channels, 12.0, 2.0, 480),
                &run_reference(&steps, channels, 12.0, 2.0, 480),
            );

            let mut bursts = vec![0.0_f32; 48_000 * ch];
            for start in [2_000usize, 12_017, 24_000, 36_500] {
                for frame in start..(start + 3_000).min(48_000) {
                    let t = (frame - start) as f32 / 48_000.0;
                    let value = (t * 2.0 * std::f32::consts::PI * 220.0).sin() * 0.8;
                    for channel in 0..ch {
                        bursts[frame * ch + channel] = value;
                    }
                }
            }
            assert_close(
                &format!("bursts ch={channels}"),
                &run_native(&bursts, channels, 18.0, -2.0, 480),
                &run_reference(&bursts, channels, 18.0, -2.0, 480),
            );
        }
    }

    #[test]
    fn native_loudness_matches_ffmpeg_ebur128() {
        ffmpeg::init().unwrap();
        for channels in [1u16, 2] {
            for length in [5_000usize, 23_999, 30_000, 48_000] {
                let short: Vec<f32> = voice_like(length, channels, 11)
                    .into_iter()
                    .map(|value| value * 0.7)
                    .collect();
                let native = measure(&short, channels, None);
                let reference = ffmpeg_reference::measure(&short, channels, "anull").unwrap();
                match (native, reference) {
                    (Some(a), Some(b)) => assert!(
                        (a - b).abs() < 0.05,
                        "short loudness ch={channels} len={length}: {a} vs {b}"
                    ),
                    (None, None) => {}
                    (a, b) => panic!(
                        "short loudness ch={channels} len={length}: presence mismatch {a:?} vs {b:?}"
                    ),
                }
            }
            for (label, signal) in [
                ("voice", voice_like(48_000 * 2, channels, 13)),
                ("silence", vec![0.0_f32; 48_000 * usize::from(channels)]),
                (
                    "quiet",
                    voice_like(48_000 * 2, channels, 17)
                        .into_iter()
                        .map(|v| v * 0.02)
                        .collect(),
                ),
            ] {
                let native = measure(&signal, channels, None);
                let reference_plain =
                    ffmpeg_reference::measure(&signal, channels, "anull").unwrap();
                match (native, reference_plain) {
                    (Some(a), Some(b)) => {
                        assert!((a - b).abs() < 0.02, "{label} ch={channels}: {a} vs {b}")
                    }
                    (None, None) => {}
                    (a, b) => panic!("{label} ch={channels}: presence mismatch {a:?} vs {b:?}"),
                }
                let gain = 9.0_f32;
                let native_compressed = measure(&signal, channels, Some(gain));
                let reference_compressed = ffmpeg_reference::measure(
                    &signal,
                    channels,
                    &format!("volume={gain}dB,{}", ffmpeg_reference::compressor(channels)),
                )
                .unwrap();
                match (native_compressed, reference_compressed) {
                    (Some(a), Some(b)) => assert!(
                        (a - b).abs() < 0.02,
                        "{label} compressed ch={channels}: {a} vs {b}"
                    ),
                    (None, None) => {}
                    (a, b) => {
                        panic!("{label} compressed ch={channels}: presence mismatch {a:?} vs {b:?}")
                    }
                }
            }
        }
    }

    #[test]
    fn native_filter_is_deterministic_and_bounds_full_scale_peaks() {
        for channels in [1u16, 2] {
            let mut input = voice_like(48_000, channels, 29);
            for (index, sample) in input.iter_mut().enumerate() {
                *sample = (*sample * 4.0).clamp(-1.0, 1.0);
                if index % 4_801 == 0 {
                    *sample = if (index / 4_801) % 2 == 0 { 1.0 } else { -1.0 };
                }
            }
            let first = run_native(&input, channels, 24.0, 6.0, 480);
            let second = run_native(&input, channels, 24.0, 6.0, 480);
            assert_eq!(
                first.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                second.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
            );
            for chunk in [7, 479, 481, 4_096] {
                let chunked = run_native(&input, channels, 24.0, 6.0, chunk);
                assert_eq!(
                    first.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    chunked.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "channels {channels} chunk {chunk}"
                );
            }
            let peak = first
                .iter()
                .fold(0.0_f32, |acc, value| acc.max(value.abs()));
            let reference = run_reference(&input, channels, 24.0, 6.0, 480);
            let startup = 64 * usize::from(channels);
            let overall = compare(&first, &reference);
            assert!(
                overall.rms_diff <= 0.002,
                "full scale rms_diff {}",
                overall.rms_diff
            );
            assert_close(
                &format!("full scale interior ch={channels}"),
                &first[startup..],
                &reference[startup..],
            );
            // The limiter clamps the oversampled signal; the 48 kHz resampler can still
            // overshoot the limit by less than 1% on full-scale edges.
            assert!(peak <= 0.86, "peak {peak} exceeds limiter headroom");
            assert_eq!(first.len(), input.len());
        }
    }

    #[test]
    fn native_profile_analysis_matches_ffmpeg_measurements() {
        ffmpeg::init().unwrap();
        for channels in [1u16, 2] {
            let source_samples = voice_like(48_000 * 16, channels, 21);
            let source = SampleSource {
                data: source_samples.clone(),
                channels,
            };
            let profile = VoiceProfile::analyze(&source);
            let mut samples = Vec::new();
            let frames = source.sample_count().min(VOICE_PROFILE_SAMPLES);
            let window = frames.min(24_000);
            let windows = (frames / window).clamp(1, 8);
            for index in 0..windows {
                let start = if windows == 1 {
                    0
                } else {
                    (frames - window) * index / (windows - 1)
                };
                let mut enhancer = VoiceEnhancer::new(channels);
                let audio = enhancer.render(&source, start, window);
                samples.extend_from_slice(audio.samples());
            }
            let level = ffmpeg_reference::measure(&samples, channels, "anull")
                .unwrap()
                .unwrap();
            let gain = (-16.0 - level).clamp(-12.0, 24.0);
            let compressed = ffmpeg_reference::measure(
                &samples,
                channels,
                &format!("volume={gain}dB,{}", ffmpeg_reference::compressor(channels)),
            )
            .unwrap()
            .unwrap();
            let reference = VoiceProfile {
                gain_db: gain,
                makeup_db: (-16.0 - compressed).clamp(-6.0, 6.0),
            };
            assert!((profile.gain_db - reference.gain_db).abs() < 0.05);
            assert!((profile.makeup_db - reference.makeup_db).abs() < 0.05);
        }
    }

    struct SampleSource {
        data: Vec<f32>,
        channels: u16,
    }

    impl AudioSampleSource for SampleSource {
        fn channels(&self) -> u16 {
            self.channels
        }
        fn sample_count(&self) -> usize {
            self.data.len() / usize::from(self.channels)
        }
        fn sample(&self, index: usize) -> Option<&f32> {
            self.data.get(index)
        }
    }
}

#[cfg(test)]
pub(crate) mod ffmpeg_reference {
    use super::*;
    use crate::{cast_bytes_to_f32_slice, cast_f32_slice_to_bytes};
    use ffmpeg::{ChannelLayout, filter, format, frame::Audio};

    pub(crate) fn compressor(channels: u16) -> String {
        let threshold = if channels == 1 {
            0.125 * std::f32::consts::SQRT_2
        } else {
            0.125
        };
        format!(
            "acompressor=threshold={threshold}:ratio=2:attack=15:release=180:knee=2.828:makeup=1"
        )
    }

    pub(crate) fn profile_filter(profile: VoiceProfile, channels: u16) -> String {
        format!(
            "volume={}dB,{},volume={}dB,aresample=192000,alimiter=limit=0.841395:attack=5:release=80:level=false:latency=true,aresample=48000",
            profile.gain_db,
            compressor(channels),
            profile.makeup_db,
        )
    }

    pub(crate) fn measure(
        samples: &[f32],
        channels: u16,
        processing: &str,
    ) -> Result<Option<f32>, ffmpeg::Error> {
        let mut filter = VoiceFilter::new(
            channels,
            &format!("{processing},ebur128=metadata=1:framelog=verbose"),
        )?;
        let mut level = None;
        for chunk in samples.chunks(4_800 * usize::from(channels)) {
            filter.push(chunk)?;
            filter.drain(|frame| {
                if let Some(value) = frame.metadata().get("lavfi.r128.I") {
                    level = value.parse::<f32>().ok().filter(|value| value.is_finite());
                }
            })?;
        }
        filter.graph.get("in").unwrap().source().flush()?;
        filter.drain(|frame| {
            if let Some(value) = frame.metadata().get("lavfi.r128.I") {
                level = value.parse::<f32>().ok().filter(|value| value.is_finite());
            }
        })?;
        Ok(level)
    }

    pub(crate) struct VoiceFilter {
        graph: filter::Graph,
        channels: usize,
        position: i64,
        output: Audio,
    }

    impl VoiceFilter {
        pub(crate) fn new(channels: u16, processing: &str) -> Result<Self, ffmpeg::Error> {
            let layout = ChannelLayout::default(i32::from(channels));
            let mut graph = filter::Graph::new();
            unsafe { (*graph.as_mut_ptr()).nb_threads = 1 };
            graph.add(
                &filter::find("abuffer").ok_or(ffmpeg::Error::FilterNotFound)?,
                "in",
                &format!(
                    "time_base=1/48000:sample_rate=48000:sample_fmt=flt:channel_layout=0x{:x}",
                    layout.bits()
                ),
            )?;
            graph.add(
                &filter::find("abuffersink").ok_or(ffmpeg::Error::FilterNotFound)?,
                "out",
                "",
            )?;
            graph.output("in", 0)?.input("out", 0)?.parse(&format!(
                "{processing},aformat=sample_fmts=flt:sample_rates=48000:channel_layouts=0x{:x}",
                layout.bits()
            ))?;
            graph.validate()?;
            Ok(Self {
                graph,
                channels: usize::from(channels),
                position: 0,
                output: Audio::empty(),
            })
        }

        fn push(&mut self, samples: &[f32]) -> Result<(), ffmpeg::Error> {
            let frames = samples.len() / self.channels;
            let mut frame = Audio::new(
                format::Sample::F32(format::sample::Type::Packed),
                frames,
                ChannelLayout::default(self.channels as i32),
            );
            frame.set_rate(48_000);
            frame.set_pts(Some(self.position));
            frame.data_mut(0)[..samples.len() * 4]
                .copy_from_slice(unsafe { cast_f32_slice_to_bytes(samples) });
            self.graph.get("in").unwrap().source().add(&frame)?;
            self.position += frames as i64;
            Ok(())
        }

        fn drain(&mut self, mut visit: impl FnMut(&Audio)) -> Result<(), ffmpeg::Error> {
            loop {
                match self
                    .graph
                    .get("out")
                    .unwrap()
                    .sink()
                    .frame(&mut self.output)
                {
                    Ok(()) => {
                        visit(&self.output);
                        // The filter sink transfers a frame reference; reusing a referenced frame leaks its buffers.
                        unsafe { ffmpeg::ffi::av_frame_unref(self.output.as_mut_ptr()) };
                    }
                    Err(ffmpeg::Error::Eof) => return Ok(()),
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => {
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        pub(crate) fn process(
            &mut self,
            samples: &[f32],
            output: &mut std::collections::VecDeque<f32>,
        ) -> Result<(), ffmpeg::Error> {
            self.push(samples)?;
            let channels = self.channels;
            self.drain(|frame| {
                let bytes = &frame.data(0)[..frame.samples() * channels * 4];
                output.extend(unsafe { cast_bytes_to_f32_slice(bytes) });
            })
        }
    }
}
