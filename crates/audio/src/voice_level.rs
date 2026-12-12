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
        let (samples, speech_frames) = render_windows(&source, &starts, window);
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

/// Denoises each window with its own fresh enhancer, spread across threads, and
/// joins the results in window order, so the output does not depend on how
/// many threads ran.
fn render_windows<T: AudioSampleSource + Sync>(
    source: &T,
    starts: &[usize],
    window: usize,
) -> (Vec<f32>, usize) {
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    render_windows_with_workers(source, starts, window, workers)
}

fn render_windows_with_workers<T: AudioSampleSource + Sync>(
    source: &T,
    starts: &[usize],
    window: usize,
    workers: usize,
) -> (Vec<f32>, usize) {
    let channels = source.channels();
    let per_thread = starts.len().div_ceil(workers.max(1)).max(1);
    let rendered = std::thread::scope(|scope| {
        let workers = starts
            .chunks(per_thread)
            .map(|starts| {
                scope.spawn(move || {
                    starts
                        .iter()
                        .map(|start| {
                            let mut enhancer = VoiceEnhancer::new(channels);
                            let audio = enhancer.render(source, *start, window);
                            (audio, enhancer.speech_frames())
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect::<Vec<_>>()
    });
    let mut samples = Vec::with_capacity(starts.len() * window * usize::from(channels));
    let mut speech_frames = 0;
    for (audio, speech) in rendered {
        speech_frames += speech;
        samples.extend_from_slice(audio.samples());
    }
    (samples, speech_frames)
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

    fn voiced(frames: usize, channels: u16) -> Samples {
        let mut seed = 7_u32;
        Samples {
            channels,
            data: (0..frames * usize::from(channels))
                .map(|index| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let time = (index / usize::from(channels)) as f32 / 48_000.0;
                    let syllable = (time * 3.0 * std::f32::consts::PI).sin().max(0.0);
                    let voice = (1..6)
                        .map(|harmonic| {
                            (std::f32::consts::TAU * 140.0 * harmonic as f32 * time).sin()
                                / harmonic as f32
                        })
                        .sum::<f32>();
                    voice * syllable * 0.2 + (seed as f32 / u32::MAX as f32 - 0.5) * 0.01
                })
                .collect(),
        }
    }

    #[test]
    fn threaded_windows_match_rendering_each_window_in_order() {
        ffmpeg::init().unwrap();
        for (frames, channels, silent) in [
            (VOICE_PROFILE_SAMPLES + 48_000, 1, false),
            (VOICE_PROFILE_SAMPLES + 48_000, 2, false),
            (5 * 48_000, 2, false),
            (20_000, 1, false),
            (VOICE_PROFILE_SAMPLES, 2, true),
        ] {
            let mut source = voiced(frames, channels);
            if silent {
                source.data.fill(0.0);
            }
            let frames = frames.min(VOICE_PROFILE_SAMPLES);
            let window = frames.min(24_000);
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
            let mut expected = Vec::new();
            let mut expected_speech = 0;
            for start in &starts {
                let mut enhancer = VoiceEnhancer::new(channels);
                expected.extend_from_slice(enhancer.render(&source, *start, window).samples());
                expected_speech += enhancer.speech_frames();
            }
            for workers in [1, 2, 3, 4, 8, 16] {
                let (samples, speech_frames) =
                    render_windows_with_workers(&source, &starts, window, workers);
                assert_eq!(speech_frames, expected_speech, "{workers} workers");
                assert_eq!(samples.len(), expected.len(), "{workers} workers");
                assert!(
                    samples
                        .iter()
                        .zip(&expected)
                        .all(|(a, b)| a.to_bits() == b.to_bits()),
                    "{workers} workers"
                );
            }
        }
    }
}
