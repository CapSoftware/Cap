use std::path::{Path, PathBuf};

use ffmpeg::{
    ChannelLayout, Packet, Rational,
    codec::{context, encoder},
    format::{self, Sample, sample::Type},
    frame,
};

use cap_meeting_platform::resample::SpeechResampler;
use cap_meetings::levels::LevelLogWriter;

use super::timeline::RATE;

const BIT_RATE: usize = 24_000;
const FLUSH_EVERY_SAMPLES: u64 = RATE as u64 * 2;
const DECODER_RATE: u32 = 48_000;

/// Meeting audio is readable by its owner only. The file is made owner-only
/// before ffmpeg opens it, so ffmpeg's truncating open keeps that mode, and
/// its folder is closed to other users too.
#[cfg(unix)]
fn keep_private(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    if let Some(parent) = path.parent() {
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn keep_private(path: &Path) -> Result<(), String> {
    std::fs::File::create_new(path)
        .map(drop)
        .map_err(|e| e.to_string())
}

pub struct OpusOggWriter {
    path: PathBuf,
    output: format::context::Output,
    encoder: encoder::Audio,
    frame_size: usize,
    pending: Vec<f32>,
    pts: i64,
    written: u64,
    unflushed: u64,
    packet: Packet,
    finished: bool,
    level_decoder: Option<ffmpeg::decoder::Audio>,
    level_frame: frame::Audio,
    level_mono: Vec<f32>,
    level_pcm: Vec<f32>,
    level_resampler: Option<SpeechResampler>,
    level_log: Option<LevelLogWriter>,
    level_pushed: u64,
    level_raw: u64,
}

fn level_decoder(output: &format::context::Output) -> Result<ffmpeg::decoder::Audio, String> {
    let stream = output.stream(0).ok_or("the meeting audio has no stream")?;
    let mut params = stream.parameters();
    unsafe {
        let raw = params.as_mut_ptr();
        (*raw).sample_rate = DECODER_RATE as i32;
        let planar: ffmpeg::ffi::AVSampleFormat = Sample::F32(Type::Planar).into();
        (*raw).format = planar as i32;
    }
    context::Context::from_parameters(params)
        .and_then(|context| context.decoder().audio())
        .map_err(|error| error.to_string())
}

impl OpusOggWriter {
    pub fn create(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        keep_private(path)?;
        let mut output = format::output_as(&path, "ogg").map_err(|e| e.to_string())?;
        let codec = encoder::find_by_name("libopus").ok_or("libopus is unavailable")?;
        let mut audio = context::Context::new_with_codec(codec)
            .encoder()
            .audio()
            .map_err(|e| e.to_string())?;
        audio.set_rate(RATE as i32);
        audio.set_format(Sample::F32(Type::Packed));
        audio.set_channel_layout(ChannelLayout::MONO);
        audio.set_bit_rate(BIT_RATE);
        audio.set_time_base(Rational(1, RATE as i32));
        let encoder = audio.open().map_err(|e| e.to_string())?;
        let mut stream = output.add_stream(codec).map_err(|e| e.to_string())?;
        stream.set_time_base(Rational(1, RATE as i32));
        stream.set_parameters(&encoder);
        output.write_header().map_err(|e| e.to_string())?;
        let frame_size = (encoder.frame_size() as usize).max(1);
        let level_decoder = level_decoder(&output).ok();
        let level_log = level_decoder
            .as_ref()
            .map(|_| LevelLogWriter::create(&cap_meetings::levels::sidecar_path(path)));
        let mut writer = Self {
            path: path.to_path_buf(),
            output,
            encoder,
            frame_size,
            pending: Vec::with_capacity(frame_size * 2),
            pts: 0,
            written: 0,
            unflushed: 0,
            packet: Packet::empty(),
            finished: false,
            level_decoder,
            level_frame: frame::Audio::empty(),
            level_mono: Vec::new(),
            level_pcm: Vec::new(),
            level_resampler: None,
            level_log,
            level_pushed: 0,
            level_raw: 0,
        };
        writer.flush_io();
        Ok(writer)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn duration_ms(&self) -> u64 {
        super::timeline::samples_to_ms(self.written)
    }

    pub fn write_silence(&mut self, samples: u64) -> Result<(), String> {
        const BLOCK: [f32; 1600] = [0.0; 1600];
        let mut remaining = samples;
        while remaining > 0 {
            let n = remaining.min(BLOCK.len() as u64) as usize;
            self.write(&BLOCK[..n])?;
            remaining -= n as u64;
        }
        Ok(())
    }

    pub fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        self.written += samples.len() as u64;
        self.unflushed += samples.len() as u64;
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (self.frame_size - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == self.frame_size {
                self.encode_pending()?;
            }
        }
        if self.unflushed >= FLUSH_EVERY_SAMPLES {
            self.unflushed = 0;
            self.flush_io();
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        if !self.pending.is_empty() {
            self.encode_pending()?;
        }
        self.encoder.send_eof().map_err(|e| e.to_string())?;
        self.drain()?;
        self.output.write_trailer().map_err(|e| e.to_string())?;
        self.flush_io();
        self.finish_levels();
        Ok(())
    }

    fn finish_levels(&mut self) {
        if self.level_decoder.is_none() {
            return;
        }
        if let Some(decoder) = self.level_decoder.as_mut() {
            let _ = decoder.send_eof();
        }
        self.level_receive();
        self.level_pcm.clear();
        if let Some(resampler) = self.level_resampler.as_mut() {
            resampler.flush(&mut self.level_pcm);
        }
        self.push_levels();
        let complete = self.level_pushed == self.written;
        if complete && let Some(log) = self.level_log.as_mut() {
            let audio_len = std::fs::metadata(&self.path)
                .map(|meta| meta.len())
                .unwrap_or(0);
            log.set_audio_len(audio_len);
        }
        let ok = complete && self.level_log.as_mut().is_some_and(LevelLogWriter::finish);
        if !ok {
            self.level_log = None;
        }
        self.level_decoder = None;
    }

    fn level_packet(&mut self) {
        let sent = match self.level_decoder.as_mut() {
            Some(decoder) => decoder.send_packet(&self.packet),
            None => return,
        };
        if sent.is_err() {
            return;
        }
        self.level_receive();
    }

    fn level_receive(&mut self) {
        loop {
            let received = match self.level_decoder.as_mut() {
                Some(decoder) => decoder.receive_frame(&mut self.level_frame),
                None => return,
            };
            if received.is_err() {
                return;
            }
            let rate = self.level_frame.rate().max(1);
            let samples = self.level_frame.samples();
            self.level_mono.clear();
            let data = self.level_frame.data(0);
            match self.level_frame.format() {
                Sample::F32(_) => self.level_mono.extend(
                    data.as_chunks::<4>()
                        .0
                        .iter()
                        .take(samples)
                        .map(|b| f32::from_ne_bytes(*b)),
                ),
                Sample::I16(_) => self.level_mono.extend(
                    data.as_chunks::<2>()
                        .0
                        .iter()
                        .take(samples)
                        .map(|b| f32::from(i16::from_ne_bytes(*b)) / 32_768.0),
                ),
                _ => continue,
            }
            let max_raw = self.written * u64::from(DECODER_RATE) / u64::from(RATE);
            let allowed_raw = max_raw.saturating_sub(self.level_raw) as usize;
            if allowed_raw == 0 {
                continue;
            }
            if self.level_mono.len() > allowed_raw {
                self.level_mono.truncate(allowed_raw);
            }
            self.level_raw += self.level_mono.len() as u64;
            if self.level_resampler.is_none() {
                self.level_resampler = Some(SpeechResampler::new(rate));
            }
            self.level_pcm.clear();
            if let Some(resampler) = self.level_resampler.as_mut() {
                resampler.process(&self.level_mono, &mut self.level_pcm);
            }
            self.push_levels();
        }
    }

    fn push_levels(&mut self) {
        let allowed =
            (self.written.saturating_sub(self.level_pushed) as usize).min(self.level_pcm.len());
        if allowed == 0 {
            return;
        }
        if let Some(log) = self.level_log.as_mut() {
            log.push(&self.level_pcm[..allowed]);
        }
        self.level_pushed += allowed as u64;
    }

    fn encode_pending(&mut self) -> Result<(), String> {
        let count = self.pending.len();
        let mut audio = frame::Audio::new(Sample::F32(Type::Packed), count, ChannelLayout::MONO);
        audio.set_rate(RATE);
        audio.set_pts(Some(self.pts));
        let bytes = audio.data_mut(0);
        for (slot, sample) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&self.pending) {
            slot.copy_from_slice(&sample.to_ne_bytes());
        }
        self.pts += count as i64;
        self.pending.clear();
        self.encoder.send_frame(&audio).map_err(|e| e.to_string())?;
        self.drain()
    }

    fn drain(&mut self) -> Result<(), String> {
        let stream_base = self
            .output
            .stream(0)
            .map(|s| s.time_base())
            .unwrap_or(Rational(1, RATE as i32));
        loop {
            match self.encoder.receive_packet(&mut self.packet) {
                Ok(()) => {
                    self.packet.set_stream(0);
                    self.packet
                        .rescale_ts(self.encoder.time_base(), stream_base);
                    self.level_packet();
                    self.packet
                        .write_interleaved(&mut self.output)
                        .map_err(|e| e.to_string())?;
                }
                Err(ffmpeg::Error::Eof) => return Ok(()),
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => {
                    return Ok(());
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    fn flush_io(&mut self) {
        unsafe {
            let context = self.output.as_mut_ptr();
            if !context.is_null() && !(*context).pb.is_null() {
                ffmpeg::ffi::avio_flush((*context).pb);
            }
        }
    }
}

impl Drop for OpusOggWriter {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            tracing::warn!(%error, path = %self.path.display(), "meeting audio did not finish cleanly");
        }
    }
}

/// Reads a saved track back as the meeting heard it: 16 kHz mono, sample 0
/// being the first sample written. Reads go forward; an earlier start opens
/// the file again. A file still being written reads to its last whole page.
pub struct TrackReader {
    path: PathBuf,
    input: format::context::Input,
    decoder: ffmpeg::decoder::Audio,
    stream: usize,
    start_time: i64,
    time_base: Rational,
    resampler: Option<cap_meeting_platform::resample::SpeechResampler>,
    frame: frame::Audio,
    mono: Vec<f32>,
    /// Decoded samples from `position` on.
    buffer: Vec<f32>,
    position: u64,
    ended: bool,
}

impl TrackReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let input = format::input(&path).map_err(|e| e.to_string())?;
        let stream = input
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or("the meeting audio has no audio stream")?;
        let index = stream.index();
        let start_time = stream.start_time();
        let time_base = stream.time_base();
        let decoder = context::Context::from_parameters(stream.parameters())
            .and_then(|c| c.decoder().audio())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            path: path.to_path_buf(),
            input,
            decoder,
            stream: index,
            start_time,
            time_base,
            resampler: None,
            frame: frame::Audio::empty(),
            mono: Vec::new(),
            buffer: Vec::new(),
            position: 0,
            ended: false,
        })
    }

    const WINDOW_WARMUP_SAMPLES: u64 = 8_000;

    /// `len` samples from `start`, decoded from the nearest page before it.
    /// Falls back to reading the file from the top when alignment is not exact.
    pub fn read_window(&mut self, start: u64, len: u64) -> Result<Vec<f32>, String> {
        let seek_from = start.saturating_sub(Self::WINDOW_WARMUP_SAMPLES);
        if seek_from == 0 || len == 0 {
            *self = Self::open(&self.path)?;
            return self.read(start, len);
        }
        *self = Self::open(&self.path)?;
        let seek_us = (seek_from as i128 * 125 / 2) as i64;
        if self.input.seek(seek_us, ..).is_err() {
            *self = Self::open(&self.path)?;
            return self.read(start, len);
        }
        let target = start + len;
        let mut origin: Option<u64> = None;
        let mut first: Option<(i64, usize)> = None;
        let mut frames_seen = 0usize;
        let mut packet = Packet::empty();
        let mut done = false;
        while !done && !self.ended {
            match packet.read(&mut self.input) {
                Ok(()) if packet.stream() == self.stream => {
                    if self.decoder.send_packet(&packet).is_err() {
                        continue;
                    }
                    while self.decoder.receive_frame(&mut self.frame).is_ok() {
                        let rate = self.frame.rate().max(1);
                        let samples = self.frame.samples();
                        if frames_seen == 0 {
                            let Some(pts) = self.frame.pts() else {
                                *self = Self::open(&self.path)?;
                                return self.read(start, len);
                            };
                            first = Some((pts, samples));
                        } else if frames_seen == 1 && origin.is_none() {
                            let Some((_, first_samples)) = first else {
                                *self = Self::open(&self.path)?;
                                return self.read(start, len);
                            };
                            let Some(pts) = self.frame.pts() else {
                                *self = Self::open(&self.path)?;
                                return self.read(start, len);
                            };
                            let tb = self.time_base;
                            let origin_num = i128::from(self.start_time)
                                * i128::from(tb.numerator())
                                * i128::from(rate);
                            let origin_den = i128::from(tb.denominator());
                            if origin_den == 0 || origin_num % origin_den != 0 {
                                *self = Self::open(&self.path)?;
                                return self.read(start, len);
                            }
                            let origin_in_rate = origin_num / origin_den;
                            let start_in_rate =
                                i128::from(pts) - first_samples as i128 - origin_in_rate;
                            let scaled = start_in_rate * 16_000;
                            if start_in_rate < 0 || scaled % i128::from(rate) != 0 {
                                *self = Self::open(&self.path)?;
                                return self.read(start, len);
                            }
                            origin = Some((scaled / i128::from(rate)) as u64);
                        }
                        frames_seen += 1;
                        self.mono.clear();
                        let data = self.frame.data(0);
                        match self.frame.format() {
                            Sample::F32(_) => self.mono.extend(
                                data.as_chunks::<4>()
                                    .0
                                    .iter()
                                    .take(samples)
                                    .map(|b| f32::from_ne_bytes(*b)),
                            ),
                            Sample::I16(_) => self.mono.extend(
                                data.as_chunks::<2>()
                                    .0
                                    .iter()
                                    .take(samples)
                                    .map(|b| f32::from(i16::from_ne_bytes(*b)) / 32_768.0),
                            ),
                            _ => continue,
                        }
                        if self.resampler.is_none() {
                            self.resampler = Some(SpeechResampler::new(rate));
                        }
                        if let Some(resampler) = self.resampler.as_mut() {
                            resampler.process(&self.mono, &mut self.buffer);
                        }
                        if origin.is_some_and(|origin| origin + self.buffer.len() as u64 >= target)
                        {
                            done = true;
                            break;
                        }
                    }
                }
                Ok(()) => {}
                Err(ffmpeg::Error::Eof) => {
                    let _ = self.decoder.send_eof();
                    self.receive();
                    if let Some(resampler) = self.resampler.as_mut() {
                        resampler.flush(&mut self.buffer);
                    }
                    self.ended = true;
                }
                Err(_) => {
                    self.ended = true;
                }
            }
        }
        let Some(origin) = origin else {
            if self.ended && self.buffer.is_empty() {
                return Ok(Vec::new());
            }
            *self = Self::open(&self.path)?;
            return self.read(start, len);
        };
        if start < origin {
            *self = Self::open(&self.path)?;
            return self.read(start, len);
        }
        let from = (start - origin) as usize;
        let to = (target.saturating_sub(origin) as usize).min(self.buffer.len());
        if from >= self.buffer.len() || from > to {
            return Ok(Vec::new());
        }
        Ok(self.buffer[from..to].to_vec())
    }

    /// `len` samples from `start`, shorter when the file ends first.
    pub fn read(&mut self, start: u64, len: u64) -> Result<Vec<f32>, String> {
        if start < self.position {
            *self = Self::open(&self.path)?;
        }
        let end = start + len;
        while self.position + (self.buffer.len() as u64) < end && !self.ended {
            self.decode_more()?;
            // Keep only what a later read can still ask for.
            let behind = start
                .saturating_sub(self.position)
                .min(self.buffer.len() as u64);
            if behind > 0 {
                self.buffer.drain(..behind as usize);
                self.position += behind;
            }
        }
        let from = start.saturating_sub(self.position) as usize;
        let to = (end.saturating_sub(self.position) as usize).min(self.buffer.len());
        Ok(self
            .buffer
            .get(from..to)
            .map(<[f32]>::to_vec)
            .unwrap_or_default())
    }

    fn decode_more(&mut self) -> Result<(), String> {
        let mut packet = Packet::empty();
        loop {
            match packet.read(&mut self.input) {
                Ok(()) if packet.stream() == self.stream => {
                    if self.decoder.send_packet(&packet).is_err() {
                        continue;
                    }
                    self.receive();
                    return Ok(());
                }
                Ok(()) => {}
                Err(ffmpeg::Error::Eof) => {
                    let _ = self.decoder.send_eof();
                    self.receive();
                    if let Some(resampler) = self.resampler.as_mut() {
                        resampler.flush(&mut self.buffer);
                    }
                    self.ended = true;
                    return Ok(());
                }
                // A torn last page (the app stopped mid-write) ends the file.
                Err(_) => {
                    self.ended = true;
                    return Ok(());
                }
            }
        }
    }

    fn receive(&mut self) {
        while self.decoder.receive_frame(&mut self.frame).is_ok() {
            let rate = self.frame.rate().max(1);
            let samples = self.frame.samples();
            self.mono.clear();
            let data = self.frame.data(0);
            match self.frame.format() {
                Sample::F32(_) => self.mono.extend(
                    data.as_chunks::<4>()
                        .0
                        .iter()
                        .take(samples)
                        .map(|b| f32::from_ne_bytes(*b)),
                ),
                Sample::I16(_) => self.mono.extend(
                    data.as_chunks::<2>()
                        .0
                        .iter()
                        .take(samples)
                        .map(|b| f32::from(i16::from_ne_bytes(*b)) / 32_768.0),
                ),
                _ => continue,
            }
            let resampler = self
                .resampler
                .get_or_insert_with(|| cap_meeting_platform::resample::SpeechResampler::new(rate));
            resampler.process(&self.mono, &mut self.buffer);
        }
    }
}

pub fn probe_duration_ms(path: &Path) -> Option<u64> {
    let input = format::input(&path).ok()?;
    let duration = input.duration();
    (duration > 0)
        .then(|| (duration as u64).saturating_mul(1000) / ffmpeg::ffi::AV_TIME_BASE as u64)
}
