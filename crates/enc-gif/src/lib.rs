use gifski::{Collector, Repeat, Settings};
use rgb::RGBA8;
use std::collections::VecDeque;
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

const MIN_GIF_DELAY_CENTIS: u64 = 2;

struct HeldFrame {
    img: imgref::ImgVec<RGBA8>,
    centis: u64,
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

/// Wrapper around gifski for encoding GIF animations
pub struct GifEncoderWrapper {
    collector: Option<Collector>,
    writer_thread: Option<JoinHandle<Result<(), GifEncodingError>>>,
    width: u32,
    height: u32,
    frame_index: u32,
    submitted_frames: u32,
    held: VecDeque<HeldFrame>,
    skipped: Option<imgref::ImgVec<RGBA8>>,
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
            width,
            height,
            frame_index: 0,
            submitted_frames: 0,
            held: VecDeque::new(),
            skipped: None,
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

        self.submit_frame(img)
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

        if bytes_per_row % 4 != 0 || frame_data.len() % 4 != 0 || frame_data.capacity() % 4 != 0 {
            return self.add_frame(&frame_data, bytes_per_row);
        }

        let w = self.width as usize;
        let h = self.height as usize;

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

        self.submit_frame(imgref::Img::new_stride(pixels, w, h, bytes_per_row / 4))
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

    fn submit_frame(&mut self, img: imgref::ImgVec<RGBA8>) -> Result<(), GifEncodingError> {
        if self.collector.is_none() {
            return Err(GifEncodingError::EncoderFinished);
        }

        let index = self.frame_index;
        self.frame_index += 1;
        if !self.needs_thinning() {
            return self.collect(img, f64::from(index) / f64::from(self.fps));
        }

        // GIF delays are whole centiseconds and gifski raises any delay under 2
        // to 2 without dropping frames, so above 50 fps every frame would last
        // 20 ms and the animation would run long (60 fps plays at 0.83x).
        // Keep only frames at least 2 centiseconds apart, and hold each one
        // until the last image is sure to have room after it.
        let centis = self.centis_at(index);
        if self
            .held
            .back()
            .is_some_and(|last| centis < last.centis + MIN_GIF_DELAY_CENTIS)
        {
            self.skipped = Some(img);
            return Ok(());
        }
        self.skipped = None;
        self.held.push_back(HeldFrame { img, centis });
        while self
            .held
            .front()
            .is_some_and(|frame| frame.centis + 2 * MIN_GIF_DELAY_CENTIS <= centis)
            && let Some(frame) = self.held.pop_front()
        {
            self.collect_at(frame.img, frame.centis)?;
        }
        Ok(())
    }

    fn submit_held_frames(&mut self) -> Result<(), GifEncodingError> {
        let Some(last) = self
            .skipped
            .take()
            .or_else(|| self.held.pop_back().map(|frame| frame.img))
        else {
            return Ok(());
        };

        let end = self.centis_at(self.frame_index);
        while self
            .held
            .back()
            .is_some_and(|frame| frame.centis > 0 && frame.centis + 2 * MIN_GIF_DELAY_CENTIS > end)
        {
            self.held.pop_back();
        }
        while let Some(frame) = self.held.pop_front() {
            self.collect_at(frame.img, frame.centis)?;
        }
        let start = if self.submitted_frames == 0 {
            0
        } else {
            end.saturating_sub(MIN_GIF_DELAY_CENTIS)
                .max(MIN_GIF_DELAY_CENTIS)
        };
        self.collect_at(last, start)
    }

    fn needs_thinning(&self) -> bool {
        u64::from(self.fps) * MIN_GIF_DELAY_CENTIS > 100
    }

    fn centis_at(&self, index: u32) -> u64 {
        (f64::from(index) * 100.0 / f64::from(self.fps)).round() as u64
    }

    // gifski treats a non-zero first timestamp as an offset on every frame and
    // as the delay of the last one, which would otherwise repeat the gap
    // before it and overrun the source.
    fn collect_at(
        &mut self,
        img: imgref::ImgVec<RGBA8>,
        centis: u64,
    ) -> Result<(), GifEncodingError> {
        self.collect(img, (centis + MIN_GIF_DELAY_CENTIS) as f64 / 100.0)
    }

    fn collect(&mut self, img: imgref::ImgVec<RGBA8>, pts: f64) -> Result<(), GifEncodingError> {
        self.collector
            .as_mut()
            .ok_or(GifEncodingError::EncoderFinished)?
            .add_frame_rgba(self.submitted_frames as usize, img, pts)
            .map_err(|e| GifEncodingError::Gifski(e.to_string()))?;
        self.submitted_frames += 1;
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

        let submitted = self.submit_held_frames();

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
        submitted?;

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
            let _ = self.submit_held_frames();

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

    fn gif_frames_and_delay(bytes: &[u8]) -> (usize, u32) {
        let mut pos = 13;
        let packed = bytes[10];
        if packed & 0x80 != 0 {
            pos += 3 * (1usize << ((packed & 0x07) + 1));
        }
        let skip_sub_blocks = |pos: &mut usize| {
            while bytes[*pos] != 0 {
                *pos += usize::from(bytes[*pos]) + 1;
            }
            *pos += 1;
        };
        let (mut frames, mut delay) = (0, 0u32);
        loop {
            match bytes[pos] {
                0x21 => {
                    if bytes[pos + 1] == 0xF9 {
                        delay += u32::from(u16::from_le_bytes([bytes[pos + 4], bytes[pos + 5]]));
                    }
                    pos += 2;
                    skip_sub_blocks(&mut pos);
                }
                0x2C => {
                    frames += 1;
                    let local = bytes[pos + 9];
                    pos += 10;
                    if local & 0x80 != 0 {
                        pos += 3 * (1usize << ((local & 0x07) + 1));
                    }
                    pos += 1;
                    skip_sub_blocks(&mut pos);
                }
                0x3B => return (frames, delay),
                other => panic!("unexpected GIF block 0x{other:02x} at {pos}"),
            }
        }
    }

    #[test]
    fn frame_rates_above_fifty_keep_the_animation_length() {
        for fps in [30u32, 50, 60, 120] {
            let path = std::env::temp_dir().join(format!(
                "cap-enc-gif-timing-{}-{fps}.gif",
                std::process::id()
            ));
            let mut encoder = GifEncoderWrapper::new(&path, 16, 16, fps).unwrap();
            for index in 0..fps {
                // a white column that moves every frame, so no two frames match
                let frame: Vec<u8> = (0..16 * 16)
                    .flat_map(|pixel| {
                        let lit = pixel % 16 == index % 16;
                        if lit {
                            [255, 255, 255, 255]
                        } else {
                            [0, 0, 0, 255]
                        }
                    })
                    .collect();
                encoder.add_frame(&frame, 16 * 4).unwrap();
            }
            encoder.finish().unwrap();
            let bytes = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let (frames, delay) = gif_frames_and_delay(&bytes);
            assert!(frames > 0, "{fps} fps: no frames");
            assert!(
                (98..=102).contains(&delay),
                "{fps} fps: one second of frames lasts {delay} cs in {frames} frames"
            );
        }
    }

    fn encode_solid_frames(name: &str, fps: u32, shades: &[u8]) -> Vec<u8> {
        let path = std::env::temp_dir().join(format!(
            "cap-enc-gif-{name}-{}-{fps}-{}.gif",
            std::process::id(),
            shades.len()
        ));
        let mut encoder = GifEncoderWrapper::new(&path, 4, 4, fps).unwrap();
        for &shade in shades {
            let frame = [shade, shade, shade, 255].repeat(16);
            encoder.add_frame(&frame, 16).unwrap();
        }
        encoder.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        bytes
    }

    #[test]
    fn frame_rates_above_fifty_end_with_the_source() {
        for fps in [51u32, 60, 75, 90, 120, 144, 240] {
            for count in 1..=40u32 {
                let shades: Vec<u8> = (0..count).map(|i| (i % 2) as u8 * 255).collect();
                let (_, delay) = gif_frames_and_delay(&encode_solid_frames("end", fps, &shades));
                let end = (f64::from(count) * 100.0 / f64::from(fps)).round() as u32;
                let shortest = if count == 1 { 2 } else { 4 };
                assert_eq!(delay, end.max(shortest), "{count} frames at {fps} fps");
            }
        }
    }

    #[test]
    fn a_change_in_only_the_last_frame_is_kept() {
        for fps in [51u32, 60, 75, 90, 120, 144, 240] {
            for count in 2..=40usize {
                let mut shades = vec![0; count];
                shades[count - 1] = 255;
                let (frames, _) = gif_frames_and_delay(&encode_solid_frames("last", fps, &shades));
                assert_eq!(frames, 2, "{count} frames at {fps} fps");
            }
        }
    }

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
}
