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

struct SliceProfileSource<'a> {
    samples: &'a [f32],
    frames: usize,
    channels: u16,
}

impl AudioSampleSource for SliceProfileSource<'_> {
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_count(&self) -> usize {
        self.frames
    }
    fn sample(&self, index: usize) -> Option<&f32> {
        if index / usize::from(self.channels) < self.frames {
            self.samples.get(index)
        } else {
            None
        }
    }
    fn sample_slice(&self, range: std::ops::Range<usize>) -> Option<&[f32]> {
        let limit = self.frames * usize::from(self.channels);
        if range.end <= limit {
            self.samples.get(range)
        } else {
            None
        }
    }
}

impl VoiceProfile {
    pub fn analyze(source: &impl AudioSampleSource) -> Self {
        Self::try_analyze(source).unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not estimate Studio Sound voice level");
            Self::default()
        })
    }

    fn try_analyze(source: &impl AudioSampleSource) -> Result<Self, ffmpeg::Error> {
        let channels = source.channels().clamp(1, 2);
        let frames = source.sample_count().min(VOICE_PROFILE_SAMPLES);
        let window = frames.min(24_000);
        if window < 480 {
            return Ok(Self::default());
        }
        let windows = (frames / window).clamp(1, 8);
        let mut samples = Vec::with_capacity(windows * window * usize::from(channels));
        let mut speech_frames = 0;
        if windows == 1 {
            let source = ProfileSource {
                source,
                frames,
                channels,
            };
            let mut enhancer = VoiceEnhancer::new(channels);
            let audio = enhancer.render(&source, 0, window);
            speech_frames = enhancer.speech_frames();
            samples.extend_from_slice(audio.samples());
        } else {
            let total_samples = frames * usize::from(channels);
            let owned;
            let flat = match source.sample_slice(0..total_samples) {
                Some(slice) if slice.len() == total_samples => slice,
                _ => {
                    owned = (0..total_samples)
                        .map(|index| source.sample(index).copied().unwrap_or(0.0))
                        .collect::<Vec<_>>();
                    &owned
                }
            };
            let slice_source = SliceProfileSource {
                samples: flat,
                frames,
                channels,
            };
            let results: Vec<_> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..windows)
                    .map(|index| {
                        let start = (frames - window) * index / (windows - 1);
                        let source_ref = &slice_source;
                        scope.spawn(move || {
                            let mut enhancer = VoiceEnhancer::new(channels);
                            let audio = enhancer.render(source_ref, start, window);
                            (audio, enhancer.speech_frames())
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| handle.join().expect("voice profile worker panicked"))
                    .collect()
            });
            for (audio, frames_with_speech) in results {
                speech_frames += frames_with_speech;
                samples.extend_from_slice(audio.samples());
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TestSource {
        data: Vec<f32>,
        channels: u16,
        expose_slice: bool,
    }

    impl AudioSampleSource for TestSource {
        fn channels(&self) -> u16 {
            self.channels
        }
        fn sample_count(&self) -> usize {
            self.data.len() / usize::from(self.channels)
        }
        fn sample(&self, index: usize) -> Option<&f32> {
            self.data.get(index)
        }
        fn sample_slice(&self, range: std::ops::Range<usize>) -> Option<&[f32]> {
            self.expose_slice.then(|| self.data.get(range)).flatten()
        }
    }

    fn sequential_profile(source: &impl AudioSampleSource) -> VoiceProfile {
        let channels = source.channels().clamp(1, 2);
        let frames = source.sample_count().min(VOICE_PROFILE_SAMPLES);
        let wrapped = ProfileSource {
            source,
            frames,
            channels,
        };
        let window = frames.min(24_000);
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
            let audio = enhancer.render(&wrapped, start, window);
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
    fn parallel_voice_profile_matches_sequential_bit_for_bit() {
        ffmpeg::init().unwrap();
        let frames = 48_000 * 6;
        for channels in [1u16, 2] {
            let mut data = Vec::with_capacity(frames * usize::from(channels));
            for frame in 0..frames {
                let t = frame as f32 / 48_000.0;
                let pitch = 140.0 + 25.0 * (t * 1.4).sin();
                let voice: f32 = (1..6)
                    .map(|h| (std::f32::consts::TAU * pitch * h as f32 * t).sin() / h as f32)
                    .sum();
                let env = (std::f32::consts::TAU * 3.5 * t).sin().max(0.0);
                let sample = 0.2 * voice * env;
                for ch in 0..channels {
                    data.push(if ch == 0 { sample } else { sample * 0.85 });
                }
            }
            for expose_slice in [true, false] {
                let source = TestSource {
                    data: data.clone(),
                    channels,
                    expose_slice,
                };
                let expected = sequential_profile(&source);
                let actual = VoiceProfile::analyze(&source);
                assert_eq!(actual.gain_db.to_bits(), expected.gain_db.to_bits());
                assert_eq!(actual.makeup_db.to_bits(), expected.makeup_db.to_bits());
            }
        }
    }
}
