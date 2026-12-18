use super::{
    AudioChunk, AudioStream as Decoder, AudioStreamError, ChunkRead, MAX_CHUNK_FRAMES,
    StreamInterrupt, cancelled_error,
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

pub struct AudioStream(Source);

const TRIMMED_QUEUE_BLOCKS: usize = 6 * 1024 * 1024 / (MAX_CHUNK_FRAMES * size_of::<f32>());

enum Source {
    Inline(Box<Decoder>),
    Buffered(ReadAhead),
}

impl From<Decoder> for AudioStream {
    fn from(decoder: Decoder) -> Self {
        Self(Source::Inline(Box::new(decoder)))
    }
}

impl AudioStream {
    pub fn open(path: &Path, cancellation: Arc<AtomicBool>) -> Result<Self, AudioStreamError> {
        Decoder::open(path, cancellation).map(Self::from)
    }

    pub fn open_with_abort(
        path: &Path,
        user: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
    ) -> Result<Self, AudioStreamError> {
        Decoder::open_with_abort(path, user, abort).map(Self::from)
    }

    pub fn open_relocatable<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        user: Arc<AtomicBool>,
    ) -> Result<Self, AudioStreamError> {
        Decoder::open_relocatable(source, paths, user).map(Self::from)
    }

    pub fn open_relocatable_with_abort<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        user: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
    ) -> Result<Self, AudioStreamError> {
        Decoder::open_relocatable_with_abort(source, paths, user, abort).map(Self::from)
    }

    pub fn channels(&self) -> u16 {
        match &self.0 {
            Source::Inline(stream) => stream.channels(),
            Source::Buffered(reader) => reader.channels,
        }
    }

    pub fn position(&self) -> u64 {
        match &self.0 {
            Source::Inline(stream) => stream.position(),
            Source::Buffered(reader) => reader.position,
        }
    }

    pub fn read_chunk(&mut self, max_frames: usize) -> Result<ChunkRead, AudioStreamError> {
        let source_start_sample = self.position();
        let mut samples = Vec::new();
        if self.read_into(max_frames, &mut samples)? == 0 {
            return Ok(ChunkRead::Eof {
                next_sample: self.position(),
            });
        }
        Ok(ChunkRead::Chunk(AudioChunk {
            source_start_sample,
            channels: self.channels(),
            samples,
        }))
    }

    pub fn read_into(
        &mut self,
        max_frames: usize,
        samples: &mut Vec<f32>,
    ) -> Result<usize, AudioStreamError> {
        if !(1..=MAX_CHUNK_FRAMES).contains(&max_frames) {
            return Err(AudioStreamError {
                stage: "request",
                detail: "Chunk size must be 1..=48000 frames".into(),
                next_sample: self.position(),
            });
        }
        let channels = usize::from(self.channels());
        let max_samples = max_frames * channels;
        let start = samples.len();
        samples.reserve(max_samples);
        let result = match &mut self.0 {
            Source::Inline(stream) => stream.read_chunk_samples(max_samples, |block| {
                samples.extend_from_slice(block);
            }),
            Source::Buffered(reader) => reader.read_into(max_samples, samples),
        };
        match result {
            Ok(count) => Ok(count / channels),
            Err(error) => {
                samples.truncate(start);
                Err(error)
            }
        }
    }

    pub fn validate_to_end(&mut self) -> Result<u64, AudioStreamError> {
        match &mut self.0 {
            Source::Inline(stream) => stream.validate_to_end(),
            Source::Buffered(reader) => reader.finish(),
        }
    }

    /// Start bounded decoding. For a forward cut, validate the unused tail
    /// as soon as the final source block needed by the mix is queued.
    pub fn start_read_ahead(&mut self, through: Option<u64>) {
        let Source::Inline(stream) = &self.0 else {
            return;
        };
        let (handoff, start) = mpsc::sync_channel::<Box<Decoder>>(1);
        // The small mixing queue leaves too little video time to validate a long
        // tail. A trimmed track can queue up to 6 MiB, plus one block at either end.
        let capacity = if through.is_some() {
            TRIMMED_QUEUE_BLOCKS
        } else {
            3
        };
        let (tx, rx) = mpsc::sync_channel(capacity);
        // Keep the inline reader if the OS cannot create another thread.
        let Ok(worker) = thread::Builder::new()
            .name("export-decode".into())
            .spawn(move || {
                let mut decoder = start.recv().map_err(|_| stopped(0))?;
                let frames = MAX_CHUNK_FRAMES / usize::from(decoder.channels());
                while let ChunkRead::Chunk(chunk) = decoder.read_chunk(frames)? {
                    if tx.send(chunk).is_err()
                        || through.is_some_and(|end| decoder.position() >= end)
                    {
                        return decoder.validate_to_end();
                    }
                }
                Ok(decoder.position())
            })
        else {
            return;
        };
        let buffered = ReadAhead {
            channels: stream.channels(),
            position: stream.position(),
            cancellation: stream.cancellation.clone(),
            pending: None,
            active: Some((rx, worker)),
            terminal: None,
        };
        if let Source::Inline(source) = std::mem::replace(&mut self.0, Source::Buffered(buffered))
            && let Err(mpsc::SendError(source)) = handoff.send(source)
        {
            let _ = self.validate_to_end();
            self.0 = Source::Inline(source);
        }
    }
}

type Worker = thread::JoinHandle<Result<u64, AudioStreamError>>;

struct ReadAhead {
    channels: u16,
    position: u64,
    cancellation: Arc<StreamInterrupt>,
    pending: Option<AudioChunk>,
    active: Option<(mpsc::Receiver<AudioChunk>, Worker)>,
    terminal: Option<Result<u64, AudioStreamError>>,
}

fn stopped(position: u64) -> AudioStreamError {
    AudioStreamError {
        stage: "read-ahead",
        detail: "Audio decoder stopped unexpectedly".into(),
        next_sample: position,
    }
}

impl ReadAhead {
    fn join(&mut self) -> Result<u64, AudioStreamError> {
        let (receiver, worker) = self.active.take().ok_or_else(|| stopped(self.position))?;
        // Disconnect first to release a decoder blocked sending into a full queue.
        drop(receiver);
        worker.join().map_err(|_| stopped(self.position))?
    }

    fn check_cancelled(&mut self, start: u64) -> Result<(), AudioStreamError> {
        let cancelled = match &self.terminal {
            Some(Err(error)) => error.is_cancelled(),
            _ => self.cancellation.is_cancelled(),
        };
        if !cancelled {
            return Ok(());
        }
        self.position = start;
        let error = cancelled_error(start);
        self.terminal = Some(Err(error.clone()));
        Err(error)
    }

    fn finish(&mut self) -> Result<u64, AudioStreamError> {
        self.check_cancelled(self.position)?;
        if let Some(result) = &self.terminal {
            return result.clone();
        }
        self.pending = None;
        let result = self.join();
        self.terminal = Some(result.clone());
        self.check_cancelled(self.position)?;
        self.position = match &result {
            Ok(end) => *end,
            Err(error) => error.next_sample,
        };
        result
    }

    fn read_into(
        &mut self,
        max_samples: usize,
        samples: &mut Vec<f32>,
    ) -> Result<usize, AudioStreamError> {
        let start = self.position;
        let channels = usize::from(self.channels);
        let initial_len = samples.len();
        while samples.len() - initial_len < max_samples {
            self.check_cancelled(start)?;
            if self.terminal.is_some() {
                break;
            }
            if self.pending.is_none() {
                self.pending = self.active.as_ref().and_then(|(rx, _)| rx.recv().ok());
            }
            let Some(chunk) = &self.pending else {
                self.terminal = Some(self.join().and_then(|end| {
                    if end == self.position {
                        Ok(end)
                    } else {
                        Err(AudioStreamError {
                            stage: "read-ahead",
                            detail: "Audio request exceeded the selected source range".into(),
                            next_sample: self.position,
                        })
                    }
                }));
                break;
            };
            let offset = (self.position - chunk.source_start_sample) as usize * channels;
            let end = chunk
                .samples
                .len()
                .min(offset + max_samples - (samples.len() - initial_len));
            samples.extend_from_slice(&chunk.samples[offset..end]);
            self.position += ((end - offset) / channels) as u64;
            if end == chunk.samples.len() {
                self.pending = None;
            }
        }
        self.check_cancelled(start)?;
        let written = samples.len() - initial_len;
        if written == 0 {
            self.finish()?;
        }
        Ok(written)
    }
}

impl Drop for ReadAhead {
    fn drop(&mut self) {
        if self.active.is_some() {
            self.cancellation.abandoned.store(true, Ordering::Relaxed);
            let _ = self.join();
        }
    }
}
