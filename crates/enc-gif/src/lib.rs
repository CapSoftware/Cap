use gifski::{Collector, Repeat, Settings};
use rgb::RGBA8;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::thread::{self, JoinHandle};
use thiserror::Error;

/// Errors that can occur during GIF encoding
#[derive(Error, Debug)]
pub enum GifEncodingError {
    /// IO error occurred during encoding
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    /// Error from the gifski encoder
    #[error("Gifski error: {0}")]
    Gifski(String),
    /// Invalid frame data provided
    #[error("Invalid frame data")]
    InvalidFrameData,
    /// Encoder has been finished and cannot accept more frames
    #[error("Encoder already finished")]
    EncoderFinished,
}

/// Quality settings for GIF encoding
#[derive(Clone, Debug)]
pub struct GifQuality {
    /// Encoding quality from 1-100 (default: 90)
    pub quality: u8,
    /// Whether to prioritize speed over quality (default: false)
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

// Keep 5 identical frames at each end of a hold (matching gifski's 5-frame temporal
// denoiser lookahead) and skip only an even count in the middle to preserve odd/even
// frame parity and full boundary refinement.
const HOLD_EDGE_FRAMES: u32 = 5;

struct PendingRun {
    img: imgref::ImgVec<RGBA8>,
    start_frame: u32,
    count: u32,
    submitted: u32,
}

/// Wrapper around gifski for encoding GIF animations
pub struct GifEncoderWrapper {
    collector: Option<Collector>,
    writer_thread: Option<JoinHandle<Result<(), GifEncodingError>>>,
    pending: Option<PendingRun>,
    width: u32,
    height: u32,
    frame_index: u32,
    submitted_frames: usize,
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

        let output_path = path.as_ref().to_path_buf();
        let writer_thread = thread::spawn(move || {
            let file = File::create(output_path).map_err(GifEncodingError::Io)?;
            write_gif(writer, BufWriter::new(file))
        });

        Ok(Self {
            collector: Some(collector),
            writer_thread: Some(writer_thread),
            pending: None,
            width,
            height,
            frame_index: 0,
            submitted_frames: 0,
            fps,
            finished: false,
        })
    }

    pub fn add_frame(
        &mut self,
        frame_data: &[u8],
        bytes_per_row: usize,
    ) -> Result<(), GifEncodingError> {
        if self.finished {
            return Err(GifEncodingError::EncoderFinished);
        }

        self.validate_frame(frame_data.len(), bytes_per_row)?;

        let w = self.width as usize;
        let h = self.height as usize;

        if self.is_duplicate_of_pending(frame_data, bytes_per_row, w, h) {
            return self.record_duplicate_frame();
        }

        let expected_bytes_per_row = w * 4;

        let img = if bytes_per_row == expected_bytes_per_row {
            let pixel_count = w * h;
            let byte_slice = &frame_data[..pixel_count * 4];
            let pixels: &[RGBA8] = unsafe {
                std::slice::from_raw_parts(byte_slice.as_ptr().cast::<RGBA8>(), pixel_count)
            };
            imgref::Img::new(pixels.to_vec(), w, h)
        } else {
            let mut rgba_pixels = Vec::with_capacity(w * h);
            for y in 0..h {
                let row_start = y * bytes_per_row;
                let row_bytes = &frame_data[row_start..row_start + expected_bytes_per_row];
                let row_pixels: &[RGBA8] =
                    unsafe { std::slice::from_raw_parts(row_bytes.as_ptr().cast::<RGBA8>(), w) };
                rgba_pixels.extend_from_slice(row_pixels);
            }
            imgref::Img::new(rgba_pixels, w, h)
        };

        self.queue_unique_frame(img)
    }

    pub fn add_frame_owned(
        &mut self,
        frame_data: Vec<u8>,
        bytes_per_row: usize,
    ) -> Result<(), GifEncodingError> {
        if self.finished {
            return Err(GifEncodingError::EncoderFinished);
        }

        self.validate_frame(frame_data.len(), bytes_per_row)?;

        let w = self.width as usize;
        let h = self.height as usize;

        if self.is_duplicate_of_pending(&frame_data, bytes_per_row, w, h) {
            return self.record_duplicate_frame();
        }

        if bytes_per_row % 4 != 0 || frame_data.len() % 4 != 0 || frame_data.capacity() % 4 != 0 {
            return self.add_frame(&frame_data, bytes_per_row);
        }

        let mut frame_data = frame_data;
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

        self.queue_unique_frame(imgref::Img::new_stride(pixels, w, h, bytes_per_row / 4))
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

    fn is_duplicate_of_pending(
        &self,
        frame_data: &[u8],
        bytes_per_row: usize,
        width: usize,
        height: usize,
    ) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        let row_bytes = width * 4;
        if bytes_per_row == row_bytes && pending.img.stride() == width {
            let pixel_bytes = row_bytes * height;
            return rgba_slice_as_bytes(&pending.img.buf()[..width * height])
                == &frame_data[..pixel_bytes];
        }
        pending.img.rows().enumerate().all(|(y, row)| {
            let start = y * bytes_per_row;
            rgba_slice_as_bytes(row) == &frame_data[start..start + row_bytes]
        })
    }

    fn send_to_collector(
        &mut self,
        img: imgref::ImgVec<RGBA8>,
        frame_idx: u32,
    ) -> Result<(), GifEncodingError> {
        let collector = self
            .collector
            .as_mut()
            .ok_or(GifEncodingError::EncoderFinished)?;

        let index = self.submitted_frames;
        let pts = (frame_idx as f64) / (self.fps as f64);
        collector
            .add_frame_rgba(index, img, pts)
            .map_err(|e| GifEncodingError::Gifski(e.to_string()))?;

        self.submitted_frames += 1;
        Ok(())
    }

    fn record_duplicate_frame(&mut self) -> Result<(), GifEncodingError> {
        let current_frame = self.frame_index;
        let (first_submit, head_submit) = {
            let run = self
                .pending
                .as_ref()
                .ok_or(GifEncodingError::EncoderFinished)?;
            let first = (run.submitted == 0).then(|| (run.img.clone(), run.start_frame));
            let head = (run.count < HOLD_EDGE_FRAMES).then(|| (run.img.clone(), current_frame));
            (first, head)
        };

        if let Some((img, idx)) = first_submit {
            self.send_to_collector(img, idx)?;
            if let Some(run) = self.pending.as_mut() {
                run.submitted = 1;
            }
        }
        if let Some((img, idx)) = head_submit {
            self.send_to_collector(img, idx)?;
            if let Some(run) = self.pending.as_mut() {
                run.submitted += 1;
            }
        }

        if let Some(run) = self.pending.as_mut() {
            run.count += 1;
        }
        self.frame_index += 1;
        Ok(())
    }

    fn flush_pending_run(&mut self) -> Result<(), GifEncodingError> {
        let Some(run) = self.pending.take() else {
            return Ok(());
        };
        if run.submitted == 0 {
            return self.send_to_collector(run.img, run.start_frame);
        }

        let remaining = run.count - run.submitted;
        if remaining == 0 {
            return Ok(());
        }

        let skip = remaining.saturating_sub(HOLD_EDGE_FRAMES) & !1;
        let tail_start = run.start_frame + run.submitted + skip;
        let run_end = run.start_frame + run.count;
        for frame_idx in tail_start..run_end - 1 {
            self.send_to_collector(run.img.clone(), frame_idx)?;
        }
        self.send_to_collector(run.img, run_end - 1)
    }

    fn queue_unique_frame(&mut self, img: imgref::ImgVec<RGBA8>) -> Result<(), GifEncodingError> {
        self.flush_pending_run()?;
        self.pending = Some(PendingRun {
            img,
            start_frame: self.frame_index,
            count: 1,
            submitted: 0,
        });
        self.frame_index += 1;
        Ok(())
    }

    /// Finish encoding and close the GIF file
    ///
    /// This will wait for the encoding to complete and return any errors
    /// that occurred during the writing process.
    pub fn finish(mut self) -> Result<(), GifEncodingError> {
        if self.finished {
            return Ok(());
        }

        self.flush_pending_run()?;

        // Drop the collector to signal that we're done adding frames
        drop(self.collector.take());

        // Wait for the writer thread to complete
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

    /// Get the current frame count
    pub fn frame_count(&self) -> u32 {
        self.frame_index
    }

    /// Get the dimensions of the GIF
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Get the target FPS
    pub fn fps(&self) -> u32 {
        self.fps
    }
}

fn rgba_slice_as_bytes(pixels: &[RGBA8]) -> &[u8] {
    // SAFETY: RGBA8 is #[repr(C)] with four u8 fields and no padding.
    unsafe { std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4) }
}

fn write_gif(
    writer: gifski::Writer,
    output: BufWriter<impl Write>,
) -> Result<(), GifEncodingError> {
    struct CheckedBuffer<W: Write> {
        buffered: BufWriter<W>,
        error: Option<std::io::Error>,
    }

    impl<W: Write> Write for CheckedBuffer<W> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            match self.buffered.write(bytes) {
                Err(error)
                    if error.kind() != std::io::ErrorKind::Interrupted && self.error.is_none() =>
                {
                    self.error = Some(match error.raw_os_error() {
                        Some(code) => std::io::Error::from_raw_os_error(code),
                        None => std::io::Error::new(error.kind(), error.to_string()),
                    });
                    Err(error)
                }
                result => result,
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.buffered.flush()
        }
    }

    let mut output = CheckedBuffer {
        buffered: output,
        error: None,
    };
    writer
        .write(&mut output, &mut gifski::progress::NoProgress {})
        .map_err(|e| GifEncodingError::Gifski(e.to_string()))?;
    // gif writes its trailer in Drop and can discard a buffer-drain error there.
    if let Some(error) = output.error {
        return Err(GifEncodingError::Io(error));
    }
    output.flush().map_err(GifEncodingError::Io)
}

impl Drop for GifEncoderWrapper {
    fn drop(&mut self) {
        if !self.finished && self.collector.is_some() {
            // Drop the collector to signal completion
            drop(self.collector.take());

            // Try to join the writer thread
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

    fn gif_frame_delays_cs(bytes: &[u8]) -> Vec<u16> {
        let mut delays = Vec::new();
        let mut i = 0;
        while i + 8 <= bytes.len() {
            if bytes[i] == 0x21 && bytes[i + 1] == 0xF9 && bytes[i + 2] == 0x04 {
                delays.push(u16::from_le_bytes([bytes[i + 4], bytes[i + 5]]));
                i += 8;
            } else {
                i += 1;
            }
        }
        delays
    }

    fn encode_reference_gifski(width: u32, height: u32, fps: u32, frames: &[Vec<u8>]) -> Vec<u8> {
        let (collector, writer) = gifski::new(Settings {
            width: Some(width),
            height: Some(height),
            quality: 90,
            fast: false,
            repeat: Repeat::Infinite,
        })
        .unwrap();
        let writer_thread = thread::spawn(move || {
            let mut out = Vec::new();
            writer
                .write(&mut out, &mut gifski::progress::NoProgress {})
                .unwrap();
            out
        });
        let w = width as usize;
        let h = height as usize;
        for (idx, frame) in frames.iter().enumerate() {
            let pixels: Vec<RGBA8> = (0..w * h)
                .map(|i| {
                    let s = i * 4;
                    RGBA8::new(frame[s], frame[s + 1], frame[s + 2], frame[s + 3])
                })
                .collect();
            collector
                .add_frame_rgba(idx, imgref::Img::new(pixels, w, h), idx as f64 / fps as f64)
                .unwrap();
        }
        drop(collector);
        writer_thread.join().unwrap()
    }

    fn encode_wrapper_frames(
        width: u32,
        height: u32,
        fps: u32,
        frames: &[Vec<u8>],
    ) -> (Vec<u8>, u32) {
        let path = std::env::temp_dir().join(format!(
            "cap-enc-gif-dedup-{}-{}-{}.gif",
            std::process::id(),
            fps,
            frames.len()
        ));
        let mut encoder = GifEncoderWrapper::new(&path, width, height, fps).unwrap();
        let stride = width as usize * 4;
        for frame in frames {
            encoder.add_frame(frame, stride).unwrap();
        }
        let count = encoder.frame_count();
        encoder.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        (bytes, count)
    }

    #[test]
    fn duplicate_holds_preserve_exact_delays_and_frame_count() {
        let (w, h) = (32, 24);
        let a = solid_frame(w, h, w * 4, [255, 0, 0, 255], 0);
        let b = solid_frame(w, h, w * 4, [0, 255, 0, 255], 0);
        let c = solid_frame(w, h, w * 4, [0, 0, 255, 255], 0);

        let cases: &[(&str, u32, Vec<Vec<u8>>)] = &[
            ("all_static_30fps", 30, vec![a.clone(); 90]),
            (
                "three_slides_30fps",
                30,
                [
                    vec![a.clone(); 30],
                    vec![b.clone(); 45],
                    vec![c.clone(); 15],
                ]
                .concat(),
            ),
            (
                "long_hold_then_single_tail_30fps",
                30,
                [vec![a.clone(); 60], vec![b.clone(); 1]].concat(),
            ),
            (
                "single_head_then_long_tail_30fps",
                30,
                [vec![a.clone(); 1], vec![b.clone(); 60]].concat(),
            ),
            (
                "high_fps_holds_120fps",
                120,
                [vec![a.clone(); 60], vec![b.clone(); 60], vec![c.clone(); 1]].concat(),
            ),
            (
                "high_fps_trailing_hold_120fps",
                120,
                [vec![a.clone(); 30], vec![b.clone(); 90]].concat(),
            ),
        ];

        for (label, fps, frames) in cases {
            let expected = encode_reference_gifski(w as u32, h as u32, *fps, frames);
            let (actual, count) = encode_wrapper_frames(w as u32, h as u32, *fps, frames);
            assert_eq!(count, frames.len() as u32, "{label}: frame_count mismatch");
            assert_eq!(
                gif_frame_delays_cs(&actual),
                gif_frame_delays_cs(&expected),
                "{label}: GIF delays mismatch"
            );
            assert_eq!(actual, expected, "{label}: GIF output mismatch");
        }
    }

    #[test]
    fn middle_hold_skipping_preserves_gifski_refinement_byte_for_byte() {
        let (w, h) = (32usize, 24usize);
        let gradient = |r: u8, g: u8, b: u8, alpha: u8| -> Vec<u8> {
            let mut out = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                for x in 0..w {
                    out.push(r.saturating_add((x % 16) as u8));
                    out.push(g.saturating_add((y % 16) as u8));
                    out.push(b.saturating_add(((x + y) % 16) as u8));
                    out.push(if alpha < 255 && (x + y) % 5 == 0 {
                        alpha
                    } else {
                        255
                    });
                }
            }
            out
        };

        let mut frames = Vec::new();
        for step in 0..6u8 {
            frames.push(gradient(90 + step * 3, 90 + step * 2, 90 + step * 3, 255));
        }
        // Even and odd hold lengths across subtle near-threshold transitions and alpha.
        for (r, g, b, alpha, hold) in [
            (112, 104, 112, 255, 16),
            (118, 108, 118, 255, 17),
            (130, 120, 130, 180, 13),
            (200, 60, 80, 255, 22),
            (40, 180, 120, 255, 12),
        ] {
            let f = gradient(r, g, b, alpha);
            for _ in 0..hold {
                frames.push(f.clone());
            }
        }

        let expected = encode_reference_gifski(w as u32, h as u32, 30, &frames);
        let (actual, count) = encode_wrapper_frames(w as u32, h as u32, 30, &frames);
        assert_eq!(count, frames.len() as u32);
        assert_eq!(actual, expected);
    }

    #[test]
    fn duplicate_detection_ignores_row_padding_bytes() {
        let (w, h) = (32usize, 24usize);
        let padded_stride = (w * 4).next_multiple_of(256);
        let tight_a = solid_frame(w, h, w * 4, [20, 120, 220, 255], 0);
        let tight_b = solid_frame(w, h, w * 4, [220, 120, 20, 255], 0);
        let padded_a1 = solid_frame(w, h, padded_stride, [20, 120, 220, 255], 0xAA);
        let padded_a2 = solid_frame(w, h, padded_stride, [20, 120, 220, 255], 0x55);
        let padded_b = solid_frame(w, h, padded_stride, [220, 120, 20, 255], 0xCC);

        let tight_frames = [vec![tight_a; 20], vec![tight_b; 15]].concat();
        let (expected, _) = encode_wrapper_frames(w as u32, h as u32, 30, &tight_frames);

        let path =
            std::env::temp_dir().join(format!("cap-enc-gif-pad-dedup-{}.gif", std::process::id()));
        let mut encoder = GifEncoderWrapper::new(&path, w as u32, h as u32, 30).unwrap();
        for i in 0..20 {
            let frame = if i % 2 == 0 {
                padded_a1.clone()
            } else {
                padded_a2.clone()
            };
            encoder.add_frame_owned(frame, padded_stride).unwrap();
        }
        for _ in 0..15 {
            encoder
                .add_frame_owned(padded_b.clone(), padded_stride)
                .unwrap();
        }
        assert_eq!(encoder.frame_count(), 35);
        encoder.finish().unwrap();
        let actual = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(actual, expected);
    }

    #[test]
    fn empty_encoder_finish_returns_gifski_error() {
        let path =
            std::env::temp_dir().join(format!("cap-enc-gif-empty-{}.gif", std::process::id()));
        let encoder = GifEncoderWrapper::new(&path, 16, 16, 30).unwrap();
        let result = encoder.finish();
        let _ = std::fs::remove_file(&path);
        assert!(matches!(result, Err(GifEncodingError::Gifski(_))));
    }
}
