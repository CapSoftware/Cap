pub mod stitch;

use gifski::{Collector, Repeat, Settings};
use rgb::RGBA8;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use thiserror::Error;

pub use stitch::{
    GifChunk, GifChunkReader, stitch_gif_chunk_files, stitch_gif_chunks, stitch_gif_readers,
};

// GIF89a players normalize 0-1 cs delays to 10 cs, matching gifski's 2 cs floor (50 fps max).
pub(crate) const MIN_FRAME_DELAY_CS: u64 = 2;
// Split duplicate-coalesced holds below u16::MAX (65535 cs) so long stills never clamp.
const MAX_COALESCE_HOLD_CS: u64 = 60_000;

#[derive(Error, Debug)]
pub enum GifEncodingError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Gifski error: {0}")]
    Gifski(String),
    #[error("Invalid frame data")]
    InvalidFrameData,
    #[error("Invalid GIF stream: {0}")]
    InvalidGif(String),
    #[error("Encoder already finished")]
    EncoderFinished,
}

#[derive(Clone, Debug)]
pub struct GifQuality {
    pub quality: u8,
    pub fast: bool,
}

impl Default for GifQuality {
    fn default() -> Self {
        Self {
            quality: 90,
            fast: false,
        }
    }
}

pub fn frame_to_centiseconds(frame_index: u32, fps: u32) -> u64 {
    if fps == 0 {
        return 0;
    }
    ((f64::from(frame_index) * 100.0) / f64::from(fps)).round() as u64
}

pub struct GifEncoderWrapper {
    collector: Option<Collector>,
    writer_thread: Option<JoinHandle<Result<(), GifEncodingError>>>,
    target_total_cs: Arc<AtomicU64>,
    width: u32,
    height: u32,
    logical_frame_count: u32,
    submitted_frame_index: usize,
    start_frame: u32,
    start_cs: u64,
    min_next_cs: u64,
    used_explicit_pts: bool,
    explicit_pts_origin_cs: Option<u64>,
    last_seen_pts_cs: u64,
    last_submitted_pts_cs: u64,
    last_submitted_pixels: Vec<u8>,
    has_submitted_frame: bool,
    coalesce_duplicates: bool,
    fps: u32,
    finished: bool,
}

impl GifEncoderWrapper {
    pub fn new<P: AsRef<Path>>(
        path: P,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Self, GifEncodingError> {
        Self::new_with_quality(path, width, height, fps, GifQuality::default())
    }

    pub fn new_with_quality<P: AsRef<Path>>(
        path: P,
        width: u32,
        height: u32,
        fps: u32,
        quality: GifQuality,
    ) -> Result<Self, GifEncodingError> {
        Self::new_chunk_with_quality(path, width, height, fps, quality, 0)
    }

    pub fn new_chunk_with_quality<P: AsRef<Path>>(
        path: P,
        width: u32,
        height: u32,
        fps: u32,
        quality: GifQuality,
        start_frame: u32,
    ) -> Result<Self, GifEncodingError> {
        if fps == 0 || width == 0 || height == 0 {
            return Err(GifEncodingError::InvalidFrameData);
        }
        let settings = Settings {
            width: Some(width),
            height: Some(height),
            quality: quality.quality,
            fast: quality.fast,
            repeat: Repeat::Infinite,
        };
        let (collector, writer) =
            gifski::new(settings).map_err(|e| GifEncodingError::Gifski(e.to_string()))?;

        let target_total_cs = Arc::new(AtomicU64::new(0));
        let writer_target_cs = Arc::clone(&target_total_cs);
        let output_path = path.as_ref().to_path_buf();
        let writer_thread = thread::spawn(move || {
            let file = File::create(output_path).map_err(GifEncodingError::Io)?;
            write_gif_seekable(writer, file, &writer_target_cs)
        });

        Ok(Self {
            collector: Some(collector),
            writer_thread: Some(writer_thread),
            target_total_cs,
            width,
            height,
            logical_frame_count: 0,
            submitted_frame_index: 0,
            start_frame,
            start_cs: frame_to_centiseconds(start_frame, fps),
            min_next_cs: 0,
            used_explicit_pts: false,
            explicit_pts_origin_cs: None,
            last_seen_pts_cs: 0,
            last_submitted_pts_cs: 0,
            last_submitted_pixels: Vec::new(),
            has_submitted_frame: false,
            coalesce_duplicates: true,
            fps,
            finished: false,
        })
    }

    pub fn set_coalesce_duplicates(&mut self, enabled: bool) {
        self.coalesce_duplicates = enabled;
    }

    pub fn add_frame(
        &mut self,
        frame_data: &[u8],
        bytes_per_row: usize,
    ) -> Result<(), GifEncodingError> {
        let Some(pts_cs) = self.prepare_implicit_frame(frame_data, bytes_per_row)? else {
            return Ok(());
        };
        let img = self.slice_to_img(frame_data, bytes_per_row);
        self.submit_frame_at_cs(img, pts_cs)
    }

    pub fn add_frame_owned(
        &mut self,
        frame_data: Vec<u8>,
        bytes_per_row: usize,
    ) -> Result<(), GifEncodingError> {
        let Some(pts_cs) = self.prepare_implicit_frame(&frame_data, bytes_per_row)? else {
            return Ok(());
        };
        let img = self.owned_to_img(frame_data, bytes_per_row);
        self.submit_frame_at_cs(img, pts_cs)
    }

    pub fn add_frame_with_pts(
        &mut self,
        frame_data: &[u8],
        bytes_per_row: usize,
        pts_secs: f64,
    ) -> Result<(), GifEncodingError> {
        let Some(pts_cs) = self.prepare_explicit_frame(frame_data, bytes_per_row, pts_secs)? else {
            return Ok(());
        };
        let img = self.slice_to_img(frame_data, bytes_per_row);
        self.submit_frame_at_cs(img, pts_cs)
    }

    pub fn add_frame_owned_with_pts(
        &mut self,
        frame_data: Vec<u8>,
        bytes_per_row: usize,
        pts_secs: f64,
    ) -> Result<(), GifEncodingError> {
        let Some(pts_cs) = self.prepare_explicit_frame(&frame_data, bytes_per_row, pts_secs)?
        else {
            return Ok(());
        };
        let img = self.owned_to_img(frame_data, bytes_per_row);
        self.submit_frame_at_cs(img, pts_cs)
    }

    fn prepare_implicit_frame(
        &mut self,
        frame_data: &[u8],
        bytes_per_row: usize,
    ) -> Result<Option<u64>, GifEncodingError> {
        if self.finished {
            return Err(GifEncodingError::EncoderFinished);
        }
        self.validate_frame(frame_data.len(), bytes_per_row)?;

        let local_index = self.logical_frame_count;
        self.logical_frame_count += 1;

        let pts_cs = if !self.has_submitted_frame {
            0
        } else {
            let global_index = self.start_frame + local_index;
            let global_cs = frame_to_centiseconds(global_index, self.fps);
            let natural_local_cs = global_cs.saturating_sub(self.start_cs);

            // For >50fps sources, skip frames whose interval ends before the previous
            // frame's mandatory 2 cs GIF89a floor so total playback duration stays real-time.
            if self.fps > 50 {
                let covers_next_slot = (u128::from(global_index) + 1) * 100
                    > u128::from(self.start_cs + self.min_next_cs) * u128::from(self.fps);
                if !covers_next_slot {
                    return Ok(None);
                }
            }

            natural_local_cs.max(self.min_next_cs)
        };

        self.last_seen_pts_cs = self.last_seen_pts_cs.max(pts_cs);
        if self.should_skip_duplicate(frame_data, bytes_per_row, pts_cs) {
            return Ok(None);
        }
        Ok(Some(pts_cs))
    }

    fn prepare_explicit_frame(
        &mut self,
        frame_data: &[u8],
        bytes_per_row: usize,
        pts_secs: f64,
    ) -> Result<Option<u64>, GifEncodingError> {
        if self.finished {
            return Err(GifEncodingError::EncoderFinished);
        }
        if !pts_secs.is_finite() || pts_secs < 0.0 {
            return Err(GifEncodingError::InvalidFrameData);
        }
        self.validate_frame(frame_data.len(), bytes_per_row)?;

        self.used_explicit_pts = true;
        let raw_pts_cs = (pts_secs * 100.0).round() as u64;
        let origin = *self.explicit_pts_origin_cs.get_or_insert(raw_pts_cs);
        let Some(rel_pts_cs) = raw_pts_cs.checked_sub(origin) else {
            return Err(GifEncodingError::InvalidFrameData);
        };

        self.logical_frame_count += 1;
        self.last_seen_pts_cs = self.last_seen_pts_cs.max(rel_pts_cs);

        // First frame sent to gifski must stay at pts 0.0 so gifski does not enable its
        // non-zero first-frame FixedOffset shift mode.
        let pts_cs = if !self.has_submitted_frame {
            0
        } else {
            if rel_pts_cs < self.min_next_cs {
                return Ok(None);
            }
            rel_pts_cs
        };

        if self.should_skip_duplicate(frame_data, bytes_per_row, pts_cs) {
            return Ok(None);
        }
        Ok(Some(pts_cs))
    }

    fn should_skip_duplicate(
        &mut self,
        frame_data: &[u8],
        bytes_per_row: usize,
        pts_cs: u64,
    ) -> bool {
        if !self.coalesce_duplicates {
            return false;
        }
        let w = self.width as usize;
        let h = self.height as usize;
        if self.has_submitted_frame
            && pts_cs.saturating_sub(self.last_submitted_pts_cs) < MAX_COALESCE_HOLD_CS
            && active_pixels_eq(&self.last_submitted_pixels, frame_data, w, h, bytes_per_row)
        {
            return true;
        }
        copy_active_pixels(
            &mut self.last_submitted_pixels,
            frame_data,
            w,
            h,
            bytes_per_row,
        );
        false
    }

    fn slice_to_img(&self, frame_data: &[u8], bytes_per_row: usize) -> imgref::ImgVec<RGBA8> {
        let w = self.width as usize;
        let h = self.height as usize;
        let expected_bytes_per_row = w * 4;

        if bytes_per_row == expected_bytes_per_row {
            let pixel_count = w * h;
            let byte_slice = &frame_data[..pixel_count * 4];
            // SAFETY: RGBA8 is #[repr(C)] with size 4 and alignment 1.
            let pixels: &[RGBA8] = unsafe {
                std::slice::from_raw_parts(byte_slice.as_ptr().cast::<RGBA8>(), pixel_count)
            };
            imgref::Img::new(pixels.to_vec(), w, h)
        } else {
            let mut rgba_pixels = Vec::with_capacity(w * h);
            for y in 0..h {
                let row_start = y * bytes_per_row;
                let row_bytes = &frame_data[row_start..row_start + expected_bytes_per_row];
                // SAFETY: RGBA8 is #[repr(C)] with size 4 and alignment 1.
                let row_pixels: &[RGBA8] =
                    unsafe { std::slice::from_raw_parts(row_bytes.as_ptr().cast::<RGBA8>(), w) };
                rgba_pixels.extend_from_slice(row_pixels);
            }
            imgref::Img::new(rgba_pixels, w, h)
        }
    }

    fn owned_to_img(&self, mut frame_data: Vec<u8>, bytes_per_row: usize) -> imgref::ImgVec<RGBA8> {
        if bytes_per_row % 4 != 0 || frame_data.len() % 4 != 0 || frame_data.capacity() % 4 != 0 {
            return self.slice_to_img(&frame_data, bytes_per_row);
        }

        let w = self.width as usize;
        let h = self.height as usize;

        let (ptr, len, capacity) = (
            frame_data.as_mut_ptr(),
            frame_data.len(),
            frame_data.capacity(),
        );
        std::mem::forget(frame_data);
        // SAFETY: RGBA8 is #[repr(C)] with size 4 and alignment 1, the checks
        // above guarantee the byte length and capacity are multiples of 4, and
        // validate_frame guarantees the buffer covers every row at this stride.
        let pixels = unsafe { Vec::from_raw_parts(ptr.cast::<RGBA8>(), len / 4, capacity / 4) };

        imgref::Img::new_stride(pixels, w, h, bytes_per_row / 4)
    }

    fn validate_frame(
        &self,
        frame_len: usize,
        bytes_per_row: usize,
    ) -> Result<(), GifEncodingError> {
        let w = self.width as usize;
        let h = self.height as usize;
        let expected_bytes_per_row = w * 4;

        if bytes_per_row < expected_bytes_per_row
            || frame_len < bytes_per_row * h.saturating_sub(1) + expected_bytes_per_row
        {
            return Err(GifEncodingError::InvalidFrameData);
        }

        Ok(())
    }

    fn submit_frame_at_cs(
        &mut self,
        img: imgref::ImgVec<RGBA8>,
        pts_cs: u64,
    ) -> Result<(), GifEncodingError> {
        let collector = self
            .collector
            .as_mut()
            .ok_or(GifEncodingError::EncoderFinished)?;

        let pts = (pts_cs as f64) / 100.0;
        // gifski's internal ordered_channel requires contiguous frame indices 0, 1, 2, ...
        collector
            .add_frame_rgba(self.submitted_frame_index, img, pts)
            .map_err(|e| GifEncodingError::Gifski(e.to_string()))?;

        self.submitted_frame_index += 1;
        self.has_submitted_frame = true;
        self.last_submitted_pts_cs = pts_cs;
        self.min_next_cs = pts_cs + MIN_FRAME_DELAY_CS;
        Ok(())
    }

    pub fn finish(self) -> Result<(), GifEncodingError> {
        let target_cs = if self.logical_frame_count == 0 {
            0
        } else if self.used_explicit_pts {
            self.last_seen_pts_cs
                .saturating_add(frame_to_centiseconds(1, self.fps).max(MIN_FRAME_DELAY_CS))
        } else {
            frame_to_centiseconds(self.start_frame + self.logical_frame_count, self.fps)
                .saturating_sub(self.start_cs)
                .max(MIN_FRAME_DELAY_CS)
        };
        self.finish_inner(target_cs)
    }

    pub fn finish_with_duration_cs(self, target_duration_cs: u64) -> Result<(), GifEncodingError> {
        self.finish_inner(target_duration_cs.max(MIN_FRAME_DELAY_CS))
    }

    fn finish_inner(mut self, target_cs: u64) -> Result<(), GifEncodingError> {
        if self.finished {
            return Ok(());
        }

        if self.has_submitted_frame && !self.last_submitted_pixels.is_empty() {
            let stride = self.width as usize * 4;
            while target_cs.saturating_sub(self.last_submitted_pts_cs) > u64::from(u16::MAX) {
                let next_pts_cs = self.last_submitted_pts_cs + MAX_COALESCE_HOLD_CS;
                let img = self.slice_to_img(&self.last_submitted_pixels, stride);
                self.submit_frame_at_cs(img, next_pts_cs)?;
            }
        }

        self.target_total_cs.store(target_cs, Ordering::Release);
        drop(self.collector.take());

        if let Some(writer_thread) = self.writer_thread.take() {
            match writer_thread.join() {
                Ok(result) => result?,
                Err(_) => {
                    return Err(GifEncodingError::Gifski(
                        "Writer thread panicked".to_string(),
                    ));
                }
            }
        }

        self.finished = true;
        Ok(())
    }

    pub fn frame_count(&self) -> u32 {
        self.logical_frame_count
    }

    pub fn submitted_frame_count(&self) -> usize {
        self.submitted_frame_index
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }
}

fn active_pixels_eq(
    previous_tight: &[u8],
    frame_data: &[u8],
    width: usize,
    height: usize,
    bytes_per_row: usize,
) -> bool {
    let row_bytes = width * 4;
    if previous_tight.len() != row_bytes * height {
        return false;
    }
    if bytes_per_row == row_bytes {
        previous_tight == &frame_data[..row_bytes * height]
    } else {
        previous_tight
            .chunks_exact(row_bytes)
            .enumerate()
            .all(|(y, prev_row)| {
                let start = y * bytes_per_row;
                prev_row == &frame_data[start..start + row_bytes]
            })
    }
}

fn copy_active_pixels(
    dst: &mut Vec<u8>,
    frame_data: &[u8],
    width: usize,
    height: usize,
    bytes_per_row: usize,
) {
    let row_bytes = width * 4;
    let total = row_bytes * height;
    dst.resize(total, 0);
    if bytes_per_row == row_bytes {
        dst.copy_from_slice(&frame_data[..total]);
    } else {
        for (y, dst_row) in dst.chunks_exact_mut(row_bytes).enumerate() {
            let start = y * bytes_per_row;
            dst_row.copy_from_slice(&frame_data[start..start + row_bytes]);
        }
    }
}

#[derive(Clone, Copy)]
enum AfterSkip {
    BlockIntroducer,
    SubBlockLen,
    LzwMinCodeSize,
}

enum GifTrackState {
    Header {
        pos: usize,
    },
    Lsd {
        pos: usize,
        packed: u8,
    },
    SkipBytes {
        remaining: usize,
        next: AfterSkip,
    },
    BlockIntroducer,
    ExtensionLabel,
    GceHeader {
        pos: usize,
        buf: [u8; 6],
        delay_offset: u64,
    },
    SubBlockLen,
    ImageDescriptor {
        pos: usize,
    },
    LzwMinCodeSize,
    Trailer,
    Invalid,
}

struct GifGceTracker {
    state: GifTrackState,
    offset: u64,
    pending_gce: Option<(u64, u16, u8)>,
    last_frame_gce: Option<(u64, u16, u8)>,
    total_delay_cs: u64,
}

impl GifGceTracker {
    fn new() -> Self {
        Self {
            state: GifTrackState::Header { pos: 0 },
            offset: 0,
            pending_gce: None,
            last_frame_gce: None,
            total_delay_cs: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        let mut idx = 0;
        while idx < bytes.len() {
            match self.state {
                GifTrackState::SkipBytes { remaining, next } => {
                    let take = remaining.min(bytes.len() - idx);
                    idx += take;
                    self.offset += take as u64;
                    let left = remaining - take;
                    self.state = if left == 0 {
                        match next {
                            AfterSkip::BlockIntroducer => GifTrackState::BlockIntroducer,
                            AfterSkip::SubBlockLen => GifTrackState::SubBlockLen,
                            AfterSkip::LzwMinCodeSize => GifTrackState::LzwMinCodeSize,
                        }
                    } else {
                        GifTrackState::SkipBytes {
                            remaining: left,
                            next,
                        }
                    };
                }
                GifTrackState::Trailer | GifTrackState::Invalid => {
                    let rest = bytes.len() - idx;
                    self.offset += rest as u64;
                    break;
                }
                _ => {
                    let byte = bytes[idx];
                    let byte_offset = self.offset;
                    idx += 1;
                    self.offset += 1;
                    self.step_byte(byte, byte_offset);
                }
            }
        }
    }

    fn step_byte(&mut self, byte: u8, byte_offset: u64) {
        self.state = match self.state {
            GifTrackState::Header { pos } => {
                if pos + 1 == 6 {
                    GifTrackState::Lsd { pos: 0, packed: 0 }
                } else {
                    GifTrackState::Header { pos: pos + 1 }
                }
            }
            GifTrackState::Lsd { pos, mut packed } => {
                if pos == 4 {
                    packed = byte;
                }
                if pos + 1 == 7 {
                    if (packed & 0x80) != 0 {
                        let gct_len = 3usize * (1usize << (usize::from(packed & 0x07) + 1));
                        GifTrackState::SkipBytes {
                            remaining: gct_len,
                            next: AfterSkip::BlockIntroducer,
                        }
                    } else {
                        GifTrackState::BlockIntroducer
                    }
                } else {
                    GifTrackState::Lsd {
                        pos: pos + 1,
                        packed,
                    }
                }
            }
            GifTrackState::BlockIntroducer => match byte {
                0x21 => GifTrackState::ExtensionLabel,
                0x2C => {
                    if let Some((offset, delay, packed)) = self.pending_gce.take() {
                        self.total_delay_cs += u64::from(delay);
                        self.last_frame_gce = Some((offset, delay, packed));
                    }
                    GifTrackState::ImageDescriptor { pos: 0 }
                }
                0x3B => GifTrackState::Trailer,
                _ => GifTrackState::Invalid,
            },
            GifTrackState::ExtensionLabel => {
                if byte == 0xF9 {
                    GifTrackState::GceHeader {
                        pos: 0,
                        buf: [0; 6],
                        delay_offset: 0,
                    }
                } else {
                    if byte == 0x01 {
                        self.pending_gce = None;
                    }
                    GifTrackState::SubBlockLen
                }
            }
            GifTrackState::GceHeader {
                pos,
                mut buf,
                mut delay_offset,
            } => {
                if pos == 0 && byte != 4 {
                    if byte == 0 {
                        GifTrackState::BlockIntroducer
                    } else {
                        GifTrackState::SkipBytes {
                            remaining: usize::from(byte),
                            next: AfterSkip::SubBlockLen,
                        }
                    }
                } else {
                    if pos == 0 {
                        delay_offset = byte_offset + 2;
                    }
                    buf[pos] = byte;
                    if pos + 1 == 6 {
                        if byte == 0 {
                            let delay = u16::from_le_bytes([buf[2], buf[3]]);
                            self.pending_gce = Some((delay_offset, delay, buf[1]));
                            GifTrackState::BlockIntroducer
                        } else {
                            GifTrackState::SkipBytes {
                                remaining: usize::from(byte),
                                next: AfterSkip::SubBlockLen,
                            }
                        }
                    } else {
                        GifTrackState::GceHeader {
                            pos: pos + 1,
                            buf,
                            delay_offset,
                        }
                    }
                }
            }
            GifTrackState::SubBlockLen => {
                if byte == 0 {
                    GifTrackState::BlockIntroducer
                } else {
                    GifTrackState::SkipBytes {
                        remaining: usize::from(byte),
                        next: AfterSkip::SubBlockLen,
                    }
                }
            }
            GifTrackState::ImageDescriptor { pos } => {
                if pos + 1 == 9 {
                    if (byte & 0x80) != 0 {
                        let lct_len = 3usize * (1usize << (usize::from(byte & 0x07) + 1));
                        GifTrackState::SkipBytes {
                            remaining: lct_len,
                            next: AfterSkip::LzwMinCodeSize,
                        }
                    } else {
                        GifTrackState::LzwMinCodeSize
                    }
                } else {
                    GifTrackState::ImageDescriptor { pos: pos + 1 }
                }
            }
            GifTrackState::LzwMinCodeSize => GifTrackState::SubBlockLen,
            GifTrackState::SkipBytes { .. } | GifTrackState::Trailer | GifTrackState::Invalid => {
                GifTrackState::Invalid
            }
        };
    }

    fn last_frame_gce(&self) -> Option<(u64, u16)> {
        self.last_frame_gce
            .map(|(offset, delay, _)| (offset, delay))
    }

    fn last_frame_gce_packed(&self) -> u8 {
        self.last_frame_gce.map_or(0, |(_, _, packed)| packed)
    }

    fn total_delay_cs(&self) -> u64 {
        self.total_delay_cs
    }
}

struct CheckedBuffer<W: Write> {
    buffered: BufWriter<W>,
    error: Option<std::io::Error>,
    tracker: GifGceTracker,
}

impl<W: Write> Write for CheckedBuffer<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self.buffered.write(bytes) {
            Ok(written) => {
                self.tracker.feed(&bytes[..written]);
                Ok(written)
            }
            Err(error)
                if error.kind() != std::io::ErrorKind::Interrupted && self.error.is_none() =>
            {
                self.error = Some(match error.raw_os_error() {
                    Some(code) => std::io::Error::from_raw_os_error(code),
                    None => std::io::Error::new(error.kind(), error.to_string()),
                });
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.buffered.flush()
    }
}

fn write_gif_tracked<W: Write>(
    writer: gifski::Writer,
    output: BufWriter<W>,
) -> Result<CheckedBuffer<W>, GifEncodingError> {
    let mut output = CheckedBuffer {
        buffered: output,
        error: None,
        tracker: GifGceTracker::new(),
    };
    writer
        .write(&mut output, &mut gifski::progress::NoProgress {})
        .map_err(|e| GifEncodingError::Gifski(e.to_string()))?;
    // gif writes its trailer in Drop and can discard a buffer-drain error there.
    if let Some(error) = output.error {
        return Err(GifEncodingError::Io(error));
    }
    output.flush().map_err(GifEncodingError::Io)?;
    Ok(output)
}

#[cfg(test)]
fn write_gif(
    writer: gifski::Writer,
    output: BufWriter<impl Write>,
) -> Result<(), GifEncodingError> {
    write_gif_tracked(writer, output).map(|_| ())
}

fn append_transparent_hold_frame(
    sink: &mut impl Write,
    delay_cs: u16,
    disposal: u8,
) -> std::io::Result<()> {
    let [lo, hi] = delay_cs.to_le_bytes();
    let packed = ((disposal & 0x07) << 2) | 0x01;
    // Minimal 1x1 transparent GIF89a frame (min_code_size=2: Clear=4, pixel=0, EOI=5 -> 0x44, 0x01).
    let frame: [u8; 30] = [
        0x21, 0xF9, 0x04, packed, lo, hi, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
    ];
    sink.write_all(&frame[..29])
}

fn write_gif_seekable<W: Write + Seek>(
    writer: gifski::Writer,
    sink: W,
    target_total_cs: &AtomicU64,
) -> Result<(), GifEncodingError> {
    let output = write_gif_tracked(writer, BufWriter::with_capacity(256 * 1024, sink))?;
    let target_cs = target_total_cs.load(Ordering::Acquire);
    if target_cs > 0
        && let Some((delay_offset, last_delay)) = output.tracker.last_frame_gce()
    {
        let prefix_cs = output
            .tracker
            .total_delay_cs()
            .saturating_sub(u64::from(last_delay));
        let desired_total = target_cs.saturating_sub(prefix_cs).max(MIN_FRAME_DELAY_CS);
        if desired_total <= u64::from(u16::MAX) {
            let desired = desired_total as u16;
            if desired != last_delay {
                let mut sink = output
                    .buffered
                    .into_inner()
                    .map_err(|e| GifEncodingError::Io(e.into_error()))?;
                sink.seek(SeekFrom::Start(delay_offset))
                    .map_err(GifEncodingError::Io)?;
                sink.write_all(&desired.to_le_bytes())
                    .map_err(GifEncodingError::Io)?;
                sink.flush().map_err(GifEncodingError::Io)?;
            }
        } else {
            let mut sink = output
                .buffered
                .into_inner()
                .map_err(|e| GifEncodingError::Io(e.into_error()))?;
            let first_step = if desired_total - u64::from(u16::MAX) < MIN_FRAME_DELAY_CS {
                u64::from(u16::MAX) - MIN_FRAME_DELAY_CS
            } else {
                u64::from(u16::MAX)
            };
            // Preserve the last frame's canvas during appended transparent holds by
            // forcing DoNotDispose (1) on the patched frame.
            let packed_offset = delay_offset.saturating_sub(1);
            sink.seek(SeekFrom::Start(packed_offset))
                .map_err(GifEncodingError::Io)?;
            let original_packed = output.tracker.last_frame_gce_packed();
            let original_disposal = (original_packed >> 2) & 0x07;
            let hold_packed = (original_packed & !0x1C) | (1 << 2);
            let [lo, hi] = (first_step as u16).to_le_bytes();
            sink.write_all(&[hold_packed, lo, hi])
                .map_err(GifEncodingError::Io)?;

            let end_pos = sink.seek(SeekFrom::End(0)).map_err(GifEncodingError::Io)?;
            let trailer_pos = end_pos.saturating_sub(1);
            sink.seek(SeekFrom::Start(trailer_pos))
                .map_err(GifEncodingError::Io)?;

            let mut remaining = desired_total - first_step;
            while remaining > u64::from(u16::MAX) {
                let step = if remaining - u64::from(u16::MAX) < MIN_FRAME_DELAY_CS {
                    u64::from(u16::MAX) - MIN_FRAME_DELAY_CS
                } else {
                    u64::from(u16::MAX)
                };
                append_transparent_hold_frame(&mut sink, step as u16, 1)
                    .map_err(GifEncodingError::Io)?;
                remaining -= step;
            }
            let final_disposal = if original_disposal == 2 || original_disposal == 3 {
                original_disposal
            } else {
                1
            };
            append_transparent_hold_frame(&mut sink, remaining as u16, final_disposal)
                .map_err(GifEncodingError::Io)?;
            sink.write_all(&[0x3B]).map_err(GifEncodingError::Io)?;
            sink.flush().map_err(GifEncodingError::Io)?;
        }
    }
    Ok(())
}

impl Drop for GifEncoderWrapper {
    fn drop(&mut self) {
        if !self.finished && self.collector.is_some() {
            drop(self.collector.take());

            if let Some(thread) = self.writer_thread.take() {
                let _ = thread.join();
            }

            self.finished = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn single_frame_writer() -> gifski::Writer {
        let (collector, writer) = gifski::new(Settings {
            width: Some(2),
            height: Some(2),
            ..Settings::default()
        })
        .unwrap();
        collector
            .add_frame_rgba(
                0,
                imgref::Img::new(vec![RGBA8::new(255, 0, 0, 255); 4], 2, 2),
                0.0,
            )
            .unwrap();
        drop(collector);
        writer
    }

    #[test]
    fn buffered_output_matches_unbuffered_gif() {
        let mut expected = Vec::new();
        single_frame_writer()
            .write(&mut expected, &mut gifski::progress::NoProgress {})
            .unwrap();
        assert!(expected.len() < BufWriter::new(Vec::<u8>::new()).capacity());
        assert_eq!(expected.last(), Some(&0x3b));

        let mut actual = Vec::new();
        write_gif(single_frame_writer(), BufWriter::new(&mut actual)).unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn buffered_tail_write_error_is_returned() {
        struct FailingOutput;

        impl Write for FailingOutput {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("output full"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let error = write_gif(single_frame_writer(), BufWriter::new(FailingOutput)).unwrap_err();
        assert!(matches!(error, GifEncodingError::Io(error) if error.to_string() == "output full"));
    }

    fn buffer_boundary_writer() -> gifski::Writer {
        let (collector, writer) = gifski::new(Settings {
            width: Some(100),
            height: Some(77),
            quality: 90,
            fast: false,
            ..Settings::default()
        })
        .unwrap();
        let mut hash = 161u32;
        let pixels = (0..100 * 77)
            .map(|_| {
                hash ^= hash << 13;
                hash ^= hash >> 17;
                hash ^= hash << 5;
                let value = hash % 64;
                RGBA8::new(
                    ((value & 3) * 85) as u8,
                    (((value >> 2) & 3) * 85) as u8,
                    (((value >> 4) & 3) * 85) as u8,
                    255,
                )
            })
            .collect();
        collector
            .add_frame_rgba(0, imgref::Img::new(pixels, 100, 77), 0.0)
            .unwrap();
        drop(collector);
        writer
    }

    fn buffer_boundary_gif() -> Vec<u8> {
        let mut expected = Vec::new();
        buffer_boundary_writer()
            .write(&mut expected, &mut gifski::progress::NoProgress {})
            .unwrap();
        assert_eq!(expected.last(), Some(&0x3b));
        expected
    }

    struct RecoveringOutput {
        bytes: Vec<u8>,
        first_error: Option<io::ErrorKind>,
        max_write: usize,
    }

    impl Write for RecoveringOutput {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Some(kind) = self.first_error.take() {
                return if kind == io::ErrorKind::WriteZero {
                    Ok(0)
                } else {
                    Err(io::Error::new(kind, "injected write failure"))
                };
            }
            let count = bytes.len().min(self.max_write);
            self.bytes.extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn assert_trailer_buffer_error(kind: io::ErrorKind) {
        let expected = buffer_boundary_gif();
        let mut output = RecoveringOutput {
            bytes: Vec::new(),
            first_error: Some(kind),
            max_write: usize::MAX,
        };
        let result = write_gif(
            buffer_boundary_writer(),
            BufWriter::with_capacity(expected.len() - 1, &mut output),
        );
        assert!(output.first_error.is_none());
        assert_ne!(output.bytes, expected);
        assert!(matches!(result, Err(GifEncodingError::Io(error)) if error.kind() == kind));
    }

    #[test]
    fn trailer_buffer_write_error_is_returned_after_sink_recovers() {
        assert_trailer_buffer_error(io::ErrorKind::Other);
    }

    #[test]
    fn trailer_buffer_write_zero_is_returned_after_sink_recovers() {
        assert_trailer_buffer_error(io::ErrorKind::WriteZero);
    }

    #[test]
    fn interrupted_and_short_writes_preserve_complete_gif() {
        let expected = buffer_boundary_gif();
        let mut output = RecoveringOutput {
            bytes: Vec::new(),
            first_error: Some(io::ErrorKind::Interrupted),
            max_write: 7,
        };
        write_gif(
            buffer_boundary_writer(),
            BufWriter::with_capacity(expected.len() - 1, &mut output),
        )
        .unwrap();
        assert!(output.first_error.is_none());
        assert_eq!(output.bytes, expected);
    }

    fn patterned_frame(width: usize, height: usize, bytes_per_row: usize) -> Vec<u8> {
        let mut frame = vec![0xEE; bytes_per_row * height];
        let mut hash = 7919u32;
        for y in 0..height {
            for x in 0..width {
                hash ^= hash << 13;
                hash ^= hash >> 17;
                hash ^= hash << 5;
                let value = hash % 64;
                let start = y * bytes_per_row + x * 4;
                frame[start] = ((value & 3) * 85) as u8;
                frame[start + 1] = (((value >> 2) & 3) * 85) as u8;
                frame[start + 2] = (((value >> 4) & 3) * 85) as u8;
                frame[start + 3] = 255;
            }
        }
        frame
    }

    fn solid_frame(
        width: usize,
        height: usize,
        bytes_per_row: usize,
        rgba: [u8; 4],
        pad: u8,
    ) -> Vec<u8> {
        let mut frame = vec![pad; bytes_per_row * height];
        for y in 0..height {
            for x in 0..width {
                let start = y * bytes_per_row + x * 4;
                frame[start..start + 4].copy_from_slice(&rgba);
            }
        }
        frame
    }

    fn decode_delays(bytes: &[u8]) -> Vec<u16> {
        let mut decoder = gif::DecodeOptions::new().read_info(bytes).unwrap();
        let mut delays = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            delays.push(frame.delay);
        }
        delays
    }

    fn encode_via_wrapper(owned: bool, bytes_per_row: usize) -> Vec<u8> {
        let (width, height) = (100usize, 77usize);
        let path = std::env::temp_dir().join(format!(
            "cap-enc-gif-test-{}-{owned}-{bytes_per_row}.gif",
            std::process::id()
        ));
        let mut encoder = GifEncoderWrapper::new(&path, width as u32, height as u32, 30).unwrap();
        for _ in 0..3 {
            let frame = patterned_frame(width, height, bytes_per_row);
            if owned {
                encoder.add_frame_owned(frame, bytes_per_row).unwrap();
            } else {
                encoder.add_frame(&frame, bytes_per_row).unwrap();
            }
        }
        encoder.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        bytes
    }

    #[test]
    fn owned_frames_match_slice_frames_for_padded_rows() {
        let bytes_per_row = (100 * 4usize).next_multiple_of(256);
        assert_eq!(
            encode_via_wrapper(true, bytes_per_row),
            encode_via_wrapper(false, bytes_per_row)
        );
    }

    #[test]
    fn owned_frames_match_slice_frames_for_tight_rows() {
        assert_eq!(
            encode_via_wrapper(true, 100 * 4),
            encode_via_wrapper(false, 100 * 4)
        );
    }

    #[test]
    fn owned_frames_match_slice_frames_for_unaligned_stride() {
        let bytes_per_row = 100 * 4 + 2;
        assert_eq!(
            encode_via_wrapper(true, bytes_per_row),
            encode_via_wrapper(false, bytes_per_row)
        );
    }

    #[test]
    fn duplicate_frames_coalesce_and_preserve_exact_duration_ignoring_row_padding() {
        let (w, h) = (16usize, 16usize);
        let bpr = (w * 4).next_multiple_of(256);
        let path =
            std::env::temp_dir().join(format!("cap-enc-gif-coalesce-{}.gif", std::process::id()));

        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 30).unwrap();
        for i in 0..30 {
            encoder
                .add_frame_owned(solid_frame(w, h, bpr, [220, 30, 30, 255], i as u8), bpr)
                .unwrap();
        }
        for i in 0..30 {
            encoder
                .add_frame_owned(
                    solid_frame(w, h, bpr, [30, 30, 220, 255], (i + 77) as u8),
                    bpr,
                )
                .unwrap();
        }
        assert_eq!(encoder.frame_count(), 60);
        assert_eq!(encoder.submitted_frame_count(), 2);
        encoder.finish().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let delays = decode_delays(&bytes);
        assert_eq!(delays, vec![100, 100]);
    }

    #[test]
    fn fully_static_gif_encodes_one_frame_with_full_duration() {
        let (w, h) = (16usize, 16usize);
        let path =
            std::env::temp_dir().join(format!("cap-enc-gif-static-{}.gif", std::process::id()));

        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 30).unwrap();
        for _ in 0..90 {
            encoder
                .add_frame_owned(solid_frame(w, h, w * 4, [10, 180, 90, 255], 0), w * 4)
                .unwrap();
        }
        assert_eq!(encoder.frame_count(), 90);
        assert_eq!(encoder.submitted_frame_count(), 1);
        encoder.finish().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let delays = decode_delays(&bytes);
        assert_eq!(delays, vec![300]);
    }

    #[test]
    fn high_fps_over_50_preserves_exact_realtime_duration() {
        let (w, h) = (16usize, 16usize);
        for (fps, frames, expected_cs) in [(60u32, 60u32, 100u64), (120, 120, 100), (60, 180, 300)]
        {
            let path = std::env::temp_dir().join(format!(
                "cap-enc-gif-highfps-{}-{fps}-{frames}.gif",
                std::process::id()
            ));
            let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, fps).unwrap();
            for i in 0..frames {
                let c = [
                    (i * 7 % 255) as u8,
                    (i * 13 % 255) as u8,
                    (i * 29 % 255) as u8,
                    255,
                ];
                encoder
                    .add_frame_owned(solid_frame(w, h, w * 4, c, 0), w * 4)
                    .unwrap();
            }
            encoder.finish().unwrap();

            let bytes = std::fs::read(&path).unwrap();
            let _ = std::fs::remove_file(&path);
            let delays = decode_delays(&bytes);
            assert!(delays.iter().all(|&d| d >= 2));
            let total_cs: u64 = delays.iter().map(|&d| u64::from(d)).sum();
            assert_eq!(
                total_cs, expected_cs,
                "fps={fps} frames={frames} delays={delays:?}"
            );
        }
    }

    #[test]
    fn explicit_pts_coalesces_duplicates_and_respects_finish_duration() {
        let (w, h) = (16usize, 16usize);
        let path = std::env::temp_dir().join(format!(
            "cap-enc-gif-explicit-pts-{}.gif",
            std::process::id()
        ));
        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 30).unwrap();
        encoder
            .add_frame_owned_with_pts(solid_frame(w, h, w * 4, [255, 0, 0, 255], 0), w * 4, 0.0)
            .unwrap();
        encoder
            .add_frame_owned_with_pts(solid_frame(w, h, w * 4, [255, 0, 0, 255], 0), w * 4, 0.25)
            .unwrap();
        encoder
            .add_frame_owned_with_pts(solid_frame(w, h, w * 4, [0, 255, 0, 255], 0), w * 4, 0.50)
            .unwrap();
        encoder
            .add_frame_owned_with_pts(solid_frame(w, h, w * 4, [0, 255, 0, 255], 0), w * 4, 1.25)
            .unwrap();
        assert_eq!(encoder.submitted_frame_count(), 2);
        encoder.finish_with_duration_cs(150).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(decode_delays(&bytes), vec![50, 100]);
    }

    #[test]
    fn explicit_pts_shifts_nonzero_origin_and_rejects_earlier_pts() {
        let (w, h) = (16usize, 16usize);
        let path = std::env::temp_dir().join(format!(
            "cap-enc-gif-explicit-origin-{}.gif",
            std::process::id()
        ));
        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 30).unwrap();
        encoder
            .add_frame_owned_with_pts(solid_frame(w, h, w * 4, [255, 0, 0, 255], 0), w * 4, 2.0)
            .unwrap();
        assert!(matches!(
            encoder.add_frame_owned_with_pts(
                solid_frame(w, h, w * 4, [0, 255, 0, 255], 0),
                w * 4,
                1.5,
            ),
            Err(GifEncodingError::InvalidFrameData)
        ));
        encoder
            .add_frame_owned_with_pts(solid_frame(w, h, w * 4, [0, 255, 0, 255], 0), w * 4, 2.5)
            .unwrap();
        encoder.finish_with_duration_cs(120).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(decode_delays(&bytes), vec![50, 70]);
    }

    #[test]
    fn gce_tracker_finds_exact_offset_under_single_byte_writes() {
        let (w, h) = (16usize, 16usize);
        let path =
            std::env::temp_dir().join(format!("cap-enc-gif-tracker-{}.gif", std::process::id()));
        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 10).unwrap();
        for i in 0..4u8 {
            encoder
                .add_frame_owned(
                    solid_frame(w, h, w * 4, [i * 60, 100, 200 - i * 40, 255], 0),
                    w * 4,
                )
                .unwrap();
        }
        encoder.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        let mut tracker = GifGceTracker::new();
        for b in bytes.chunks(1) {
            tracker.feed(b);
        }
        let (offset, delay) = tracker.last_frame_gce().unwrap();
        let offset = offset as usize;
        assert_eq!(
            u16::from_le_bytes([bytes[offset], bytes[offset + 1]]),
            delay
        );
        assert_eq!(tracker.total_delay_cs(), 40);
    }

    #[test]
    fn long_static_hold_exceeding_u16_max_preserves_exact_duration() {
        let (w, h) = (16usize, 16usize);
        let path =
            std::env::temp_dir().join(format!("cap-enc-gif-long-still-{}.gif", std::process::id()));
        let frame = solid_frame(w, h, w * 4, [24, 96, 180, 255], 0);
        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 1).unwrap();
        for _ in 0..700 {
            encoder.add_frame(&frame, w * 4).unwrap();
        }
        encoder.finish().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let delays = decode_delays(&bytes);
        assert!(
            delays.len() >= 2,
            "700s static hold must split across frames"
        );
        let total_cs: u64 = delays.iter().map(|&d| u64::from(d)).sum();
        assert_eq!(total_cs, 70_000);
    }
}
