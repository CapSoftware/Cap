use crate::{AudioSampleSource, VoiceEnhancer, cast_bytes_to_f32_slice, cast_f32_slice_to_bytes};
use ffmpeg::{ChannelLayout, filter, format, frame::Audio};

pub const VOICE_PROFILE_SAMPLES: usize = 16 * 48_000;
fn compressor(channels: u16) -> String {
    let threshold = if channels == 1 {
        0.125 * std::f32::consts::SQRT_2
    } else {
        0.125
    };
    format!("acompressor=threshold={threshold}:ratio=2:attack=15:release=180:knee=2.828:makeup=1")
}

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
        Self::try_analyze(source).unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not estimate Studio Sound voice level");
            Self::default()
        })
    }

    fn try_analyze(source: &(impl AudioSampleSource + Sync)) -> Result<Self, ffmpeg::Error> {
        let channels = source.channels().clamp(1, 2);
        let frames = source.sample_count().min(VOICE_PROFILE_SAMPLES);
        let source = ProfileSource {
            source,
            frames,
            channels,
        };
        let window = frames.min(24_000);
        if window < 480 {
            return Ok(Self::default());
        }
        let windows = (frames / window).clamp(1, 8);
        let starts = (0..windows)
            .map(|index| {
                if windows == 1 {
                    0
                } else {
                    (frames - window) * index / (windows - 1)
                }
            })
            .collect::<Vec<_>>();
        let mut results = if windows == 1 {
            let mut enhancer = VoiceEnhancer::new(channels);
            let audio = enhancer.render(&source, 0, window);
            vec![(0, audio.samples, enhancer.speech_frames())]
        } else {
            let workers = windows
                .min(std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get));
            let source = &source;
            let starts = &starts;
            std::thread::scope(|scope| {
                let handles = (0..workers)
                    .map(|worker| {
                        let first = windows * worker / workers;
                        let last = windows * (worker + 1) / workers;
                        scope.spawn(move || {
                            (first..last)
                                .map(|index| {
                                    let mut enhancer = VoiceEnhancer::new(channels);
                                    let audio = enhancer.render(source, starts[index], window);
                                    (index, audio.samples, enhancer.speech_frames())
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect::<Vec<_>>();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().unwrap())
                    .collect::<Vec<_>>()
            })
        };
        results.sort_by_key(|(index, _, _)| *index);
        let mut samples = Vec::with_capacity(windows * window * usize::from(channels));
        let mut speech_frames = 0;
        for (_, audio, speech) in results {
            speech_frames += speech;
            samples.extend_from_slice(&audio);
        }
        if speech_frames < 20 {
            return Ok(Self::default());
        }
        let Some(level) = measure(&samples, channels, "anull")? else {
            return Ok(Self::default());
        };
        if level < -60.0 {
            return Ok(Self::default());
        }
        let gain_db = (-16.0 - level).clamp(-12.0, 24.0);
        let filter = format!("volume={gain_db}dB,{}", compressor(channels));
        let compressed = measure(&samples, channels, &filter)?.unwrap_or(-16.0);
        Ok(Self {
            gain_db,
            makeup_db: (-16.0 - compressed).clamp(-6.0, 6.0),
        })
    }

    pub(crate) fn filter(self, channels: u16) -> String {
        format!(
            "volume={}dB,{},volume={}dB,aresample=192000,alimiter=limit=0.841395:attack=5:release=80:level=false:latency=true,aresample=48000",
            self.gain_db,
            compressor(channels),
            self.makeup_db,
        )
    }
}

fn measure(samples: &[f32], channels: u16, processing: &str) -> Result<Option<f32>, ffmpeg::Error> {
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
    filter.flush()?;
    filter.drain(|frame| {
        if let Some(value) = frame.metadata().get("lavfi.r128.I") {
            level = value.parse::<f32>().ok().filter(|value| value.is_finite());
        }
    })?;
    Ok(level)
}

const FRESH_SILENCE_SETTLE_FRAMES: usize = 4;

pub(crate) struct VoiceFilter {
    _graph: filter::Graph,
    source_context: filter::Context,
    sink_context: filter::Context,
    channels: usize,
    position: i64,
    input_frame: Audio,
    input_frames: Option<usize>,
    output: Audio,
    seen_nonzero: bool,
    silent_frames: usize,
    steady_frames: Option<usize>,
}

// The cached contexts are owned by the graph and only accessed through &mut self.
unsafe impl Send for VoiceFilter {}

impl VoiceFilter {
    pub(crate) fn new(channels: u16, processing: &str) -> Result<Self, ffmpeg::Error> {
        let layout = ChannelLayout::default(i32::from(channels));
        let mut graph = filter::Graph::new();
        unsafe { (*graph.as_mut_ptr()).nb_threads = 1 };
        let source_context = graph.add(
            &filter::find("abuffer").ok_or(ffmpeg::Error::FilterNotFound)?,
            "in",
            &format!(
                "time_base=1/48000:sample_rate=48000:sample_fmt=flt:channel_layout=0x{:x}",
                layout.bits()
            ),
        )?;
        let sink_context = graph.add(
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
            _graph: graph,
            source_context,
            sink_context,
            channels: usize::from(channels),
            position: 0,
            input_frame: Audio::empty(),
            input_frames: None,
            output: Audio::empty(),
            seen_nonzero: false,
            silent_frames: 0,
            steady_frames: None,
        })
    }

    fn push(&mut self, samples: &[f32]) -> Result<(), ffmpeg::Error> {
        let frames = samples.len() / self.channels;
        if self.input_frames != Some(frames) {
            let mut frame = Audio::new(
                format::Sample::F32(format::sample::Type::Packed),
                frames,
                ChannelLayout::default(self.channels as i32),
            );
            frame.set_rate(48_000);
            self.input_frame = frame;
            self.input_frames = Some(frames);
        }
        unsafe {
            let status = ffmpeg::ffi::av_frame_make_writable(self.input_frame.as_mut_ptr());
            if status < 0 {
                return Err(status.into());
            }
        }
        self.input_frame.set_pts(Some(self.position));
        self.input_frame.data_mut(0)[..samples.len() * 4]
            .copy_from_slice(unsafe { cast_f32_slice_to_bytes(samples) });
        unsafe {
            let status = ffmpeg::ffi::av_buffersrc_write_frame(
                self.source_context.as_mut_ptr(),
                self.input_frame.as_ptr(),
            );
            if status < 0 {
                return Err(status.into());
            }
        }
        self.position += frames as i64;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ffmpeg::Error> {
        self.source_context.source().flush()
    }

    fn drain(&mut self, mut visit: impl FnMut(&Audio)) -> Result<(), ffmpeg::Error> {
        loop {
            match self.sink_context.sink().frame(&mut self.output) {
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
        let frames = samples.len() / self.channels;
        if !self.seen_nonzero {
            let all_zero = samples.iter().all(|sample| sample.to_bits() == 0);
            if all_zero {
                if self.silent_frames >= FRESH_SILENCE_SETTLE_FRAMES
                    && self.steady_frames == Some(frames)
                {
                    output.extend(std::iter::repeat_n(0.0_f32, samples.len()));
                    return Ok(());
                }
                self.push(samples)?;
                let channels = self.channels;
                let mut drained_frames = 0_usize;
                let mut drained_all_zero = true;
                self.drain(|frame| {
                    drained_frames += frame.samples();
                    let bytes = &frame.data(0)[..frame.samples() * channels * 4];
                    let slice = unsafe { cast_bytes_to_f32_slice(bytes) };
                    drained_all_zero &= slice.iter().all(|sample| sample.to_bits() == 0);
                    output.extend(slice);
                })?;
                if frames > 0 && drained_frames == frames && drained_all_zero {
                    if self.steady_frames == Some(frames) {
                        self.silent_frames =
                            (self.silent_frames + 1).min(FRESH_SILENCE_SETTLE_FRAMES);
                    } else {
                        self.steady_frames = Some(frames);
                        self.silent_frames = 1;
                    }
                } else {
                    self.steady_frames = None;
                    self.silent_frames = 0;
                }
                return Ok(());
            }
            self.seen_nonzero = true;
            self.silent_frames = 0;
            self.steady_frames = None;
        }
        self.push(samples)?;
        let channels = self.channels;
        self.drain(|frame| {
            let bytes = &frame.data(0)[..frame.samples() * channels * 4];
            output.extend(unsafe { cast_bytes_to_f32_slice(bytes) });
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Samples {
        data: Vec<f32>,
        channels: u16,
    }

    impl AudioSampleSource for Samples {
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

    fn voice_signal(frames: usize, channels: u16) -> Samples {
        let mut seed = 42_u32;
        let data = (0..frames * usize::from(channels))
            .map(|index| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let time = (index / usize::from(channels)) as f32 / 48_000.0;
                let pitch = 140.0 + 30.0 * (time * 1.3).sin();
                let voice: f32 = (1..6)
                    .map(|harmonic| {
                        (std::f32::consts::TAU * pitch * harmonic as f32 * time).sin()
                            / harmonic as f32
                    })
                    .sum();
                let syllables = (std::f32::consts::TAU * 4.0 * time).sin().max(0.0);
                voice * syllables * 0.25 + (seed as f64 / u32::MAX as f64 * 0.08 - 0.04) as f32
            })
            .collect();
        Samples { data, channels }
    }

    fn analyze_serial<T: AudioSampleSource>(source: &T) -> VoiceProfile {
        let channels = source.channels().clamp(1, 2);
        let frames = source.sample_count().min(VOICE_PROFILE_SAMPLES);
        let source = ProfileSource {
            source,
            frames,
            channels,
        };
        let window = frames.min(24_000);
        if window < 480 {
            return VoiceProfile::default();
        }
        let windows = (frames / window).clamp(1, 8);
        let mut samples = Vec::with_capacity(windows * window * usize::from(channels));
        let mut speech_frames = 0;
        for index in 0..windows {
            let start = if windows == 1 {
                0
            } else {
                (frames - window) * index / (windows - 1)
            };
            let mut enhancer = VoiceEnhancer::new(channels);
            let audio = enhancer.render(&source, start, window);
            speech_frames += enhancer.speech_frames();
            samples.extend_from_slice(audio.samples());
        }
        if speech_frames < 20 {
            return VoiceProfile::default();
        }
        let Some(level) = measure(&samples, channels, "anull").unwrap() else {
            return VoiceProfile::default();
        };
        if level < -60.0 {
            return VoiceProfile::default();
        }
        let gain_db = (-16.0 - level).clamp(-12.0, 24.0);
        let filter = format!("volume={gain_db}dB,{}", compressor(channels));
        let compressed = measure(&samples, channels, &filter)
            .unwrap()
            .unwrap_or(-16.0);
        VoiceProfile {
            gain_db,
            makeup_db: (-16.0 - compressed).clamp(-6.0, 6.0),
        }
    }

    #[test]
    fn parallel_calibration_matches_serial_reference() {
        ffmpeg::init().unwrap();
        let frames = 123_457;
        assert!(frames > 48_000);
        assert_ne!(frames % 24_000, 0);
        assert_ne!(frames % 480, 0);
        assert_ne!(frames % 2, 0);
        for channels in [1, 2] {
            let source = voice_signal(frames, channels);
            let parallel = VoiceProfile::analyze(&source);
            let serial = analyze_serial(&source);
            assert_eq!(
                parallel.gain_db.to_bits(),
                serial.gain_db.to_bits(),
                "gain_db mismatch for {channels} channels: parallel={parallel:?} serial={serial:?}"
            );
            assert_eq!(
                parallel.makeup_db.to_bits(),
                serial.makeup_db.to_bits(),
                "makeup_db mismatch for {channels} channels: parallel={parallel:?} serial={serial:?}"
            );
            assert!(parallel.gain_db.is_finite());
            assert!(parallel.makeup_db.is_finite());
            assert_ne!(parallel, VoiceProfile::default());
            assert_ne!(serial, VoiceProfile::default());
        }
    }

    #[test]
    fn voice_filter_fresh_silence_fast_path_matches_unskipped_and_never_skips_after_audio() {
        ffmpeg::init().unwrap();
        let profile = VoiceProfile {
            gain_db: 24.0,
            makeup_db: 6.0,
        };
        for channels in [1_u16, 2] {
            let ch = usize::from(channels);
            let spec = profile.filter(channels);
            let mut fast = VoiceFilter::new(channels, &spec).unwrap();
            let mut slow = VoiceFilter::new(channels, &spec).unwrap();
            slow.seen_nonzero = true;

            let zeros = vec![0.0_f32; 480 * ch];
            let tone: Vec<f32> = (0..480 * ch)
                .map(|index| {
                    let t = (index / ch) as f32 / 48_000.0;
                    (std::f32::consts::TAU * 220.0 * t).sin() * 0.5
                })
                .collect();
            let mut out_fast = std::collections::VecDeque::new();
            let mut out_slow = std::collections::VecDeque::new();

            for _ in 0..200 {
                fast.process(&zeros, &mut out_fast).unwrap();
                slow.process(&zeros, &mut out_slow).unwrap();
            }
            assert!(!fast.seen_nonzero);
            assert!(fast.silent_frames >= FRESH_SILENCE_SETTLE_FRAMES);
            assert!(fast.position < slow.position);

            for _ in 0..20 {
                fast.process(&tone, &mut out_fast).unwrap();
                slow.process(&tone, &mut out_slow).unwrap();
            }
            assert!(fast.seen_nonzero);
            assert_eq!(fast.silent_frames, 0);

            let pos_before = fast.position;
            for _ in 0..20 {
                fast.process(&zeros, &mut out_fast).unwrap();
                slow.process(&zeros, &mut out_slow).unwrap();
            }
            assert_eq!(fast.position, pos_before + 20 * 480);

            for _ in 0..20 {
                fast.process(&tone, &mut out_fast).unwrap();
                slow.process(&tone, &mut out_slow).unwrap();
            }

            let fast_bits: Vec<u32> = out_fast.iter().map(|v| v.to_bits()).collect();
            let slow_bits: Vec<u32> = out_slow.iter().map(|v| v.to_bits()).collect();
            assert_eq!(fast_bits, slow_bits, "mismatch for channels={channels}");

            let mut neg_zero = VoiceFilter::new(channels, &spec).unwrap();
            let mut neg_out = std::collections::VecDeque::new();
            let neg = vec![-0.0_f32; 480 * ch];
            neg_zero.process(&neg, &mut neg_out).unwrap();
            assert!(neg_zero.seen_nonzero);
        }
    }

    #[test]
    fn voice_enhancer_resume_after_leading_silence_is_bit_exact() {
        ffmpeg::init().unwrap();
        let profile = VoiceProfile {
            gain_db: 18.0,
            makeup_db: 4.0,
        };
        for channels in [1_u16, 2] {
            let ch = usize::from(channels);
            let mut data = vec![0.0_f32; 480 * 120 * ch];
            for (index, sample) in data[480 * 100 * ch..].iter_mut().enumerate() {
                let t = (index / ch) as f32 / 48_000.0;
                *sample = (std::f32::consts::TAU * 180.0 * t).sin() * 0.25;
            }
            let long_src = Samples {
                data: data.clone(),
                channels,
            };
            let short_src = Samples {
                data: data[480 * 80 * ch..].to_vec(),
                channels,
            };
            for with_profile in [false, true] {
                let mut e_long = if with_profile {
                    VoiceEnhancer::with_settings(channels, 0.9, profile)
                } else {
                    VoiceEnhancer::new(channels)
                };
                let mut e_short = if with_profile {
                    VoiceEnhancer::with_settings(channels, 0.9, profile)
                } else {
                    VoiceEnhancer::new(channels)
                };
                let out_long = e_long.render(&long_src, 0, 480 * 120);
                let out_short = e_short.render(&short_src, 0, 480 * 40);
                let tail_long: Vec<u32> = out_long.samples()[480 * 80 * ch..]
                    .iter()
                    .map(|v| v.to_bits())
                    .collect();
                let tail_short: Vec<u32> =
                    out_short.samples().iter().map(|v| v.to_bits()).collect();
                assert_eq!(
                    tail_long, tail_short,
                    "channels={channels} with_profile={with_profile}"
                );
                assert!(
                    out_long.samples()[..480 * 95 * ch]
                        .iter()
                        .all(|v| v.to_bits() == 0)
                );
            }
        }
    }
}
