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

struct ProfileSource<'a> {
    samples: &'a [f32],
    frames: usize,
    channels: u16,
}

impl AudioSampleSource for ProfileSource<'_> {
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_count(&self) -> usize {
        self.frames
    }
    fn sample(&self, index: usize) -> Option<&f32> {
        self.samples.get(index)
    }
}

struct ProfileWindow {
    index: usize,
    samples: Vec<f32>,
    preroll: usize,
}

fn copy_source_range(
    source: &impl AudioSampleSource,
    channels: usize,
    start: usize,
    end: usize,
) -> Vec<f32> {
    let chunk_samples = 32_768 * channels;
    let mut samples = Vec::with_capacity((end - start) * channels);
    let mut offset = start * channels;
    let total = end * channels;
    while offset < total {
        let chunk_end = (offset + chunk_samples).min(total);
        if let Some(slice) = source.sample_slice(offset..chunk_end)
            && slice.len() == chunk_end - offset
        {
            samples.extend_from_slice(slice);
        } else {
            for index in offset..chunk_end {
                samples.push(source.sample(index).copied().unwrap_or(0.0));
            }
        }
        offset = chunk_end;
    }
    samples
}

fn prepare_window(
    source: &impl AudioSampleSource,
    channels: u16,
    frames: usize,
    start: usize,
    window: usize,
    index: usize,
) -> ProfileWindow {
    let range = VoiceEnhancer::initial_source_range(start, window);
    let first = range.start;
    ProfileWindow {
        index,
        samples: copy_source_range(source, usize::from(channels), first, range.end.min(frames)),
        preroll: start - first,
    }
}

fn render_window(
    prepared: ProfileWindow,
    channels: u16,
    window: usize,
) -> (usize, Vec<f32>, usize) {
    let ProfileWindow {
        index,
        samples,
        preroll,
    } = prepared;
    let local = ProfileSource {
        samples: &samples,
        frames: preroll + window,
        channels,
    };
    let mut enhancer = VoiceEnhancer::new(channels);
    let mut audio = enhancer.render(&local, 0, preroll + window);
    audio.samples.drain(..preroll * usize::from(channels));
    (index, audio.samples, enhancer.speech_frames())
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
            vec![render_window(
                prepare_window(source, channels, frames, starts[0], window, 0),
                channels,
                window,
            )]
        } else {
            let workers = windows
                .min(std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get));
            let starts = &starts;
            std::thread::scope(|scope| {
                let handles = (0..workers)
                    .map(|worker| {
                        let first = windows * worker / workers;
                        let last = windows * (worker + 1) / workers;
                        let worker_windows = (first..last)
                            .map(|index| {
                                prepare_window(
                                    source,
                                    channels,
                                    frames,
                                    starts[index],
                                    window,
                                    index,
                                )
                            })
                            .collect::<Vec<_>>();
                        scope.spawn(move || {
                            worker_windows
                                .into_iter()
                                .map(|prepared| render_window(prepared, channels, window))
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

pub(crate) struct VoiceFilter {
    _graph: filter::Graph,
    source_context: filter::Context,
    sink_context: filter::Context,
    channels: usize,
    position: i64,
    input_frame: Audio,
    input_frames: Option<usize>,
    output: Audio,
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
        self.push(samples)?;
        let channels = self.channels;
        self.drain(|frame| {
            let bytes = &frame.data(0)[..frame.samples() * channels * 4];
            output.extend(unsafe { cast_bytes_to_f32_slice(bytes) });
        })
    }
}
