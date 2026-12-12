use ffmpeg::{format, frame};
use std::{path::PathBuf, time::Duration};

use super::write_behind::{AUDIO_BUDGET_BYTES, MuxSink, MuxTarget};
use crate::audio::opus::{OpusEncoder, OpusEncoderError};

pub struct OggFile {
    encoder: OpusEncoder,
    output: MuxSink<OggOutput>,
    finished: bool,
}

struct OggOutput(format::context::Output);

impl MuxTarget for OggOutput {
    fn output(&self) -> &format::context::Output {
        &self.0
    }

    fn output_mut(&mut self) -> &mut format::context::Output {
        &mut self.0
    }
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("Already finished")]
    AlreadyFinished,
    #[error("{0}")]
    WriteTrailerFailed(ffmpeg::Error),
    #[error("Output writer did not finish")]
    StorageStalled(#[from] crate::mux::write_behind::StorageStalled),
}

fn write_finished_pages_through(output: &mut format::context::Output) -> Result<(), ffmpeg::Error> {
    // A finished page otherwise waits in the file buffer until that fills, so
    // a recording that never reaches `finish` keeps none of it.
    let result = unsafe {
        ffmpeg::ffi::av_opt_set_int(output.as_mut_ptr().cast(), c"flush_packets".as_ptr(), 1, 0)
    };
    if result < 0 {
        Err(ffmpeg::Error::from(result))
    } else {
        Ok(())
    }
}

impl OggFile {
    pub fn init(
        mut output: PathBuf,
        encoder: impl FnOnce(&mut format::context::Output) -> Result<OpusEncoder, OpusEncoderError>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        output.set_extension("ogg");
        let mut output = format::output(&output)?;
        write_finished_pages_through(&mut output)?;

        let encoder = encoder(&mut output)?;

        // make sure this happens after adding all encoders!
        output.write_header()?;

        Ok(Self {
            encoder,
            output: MuxSink::Direct(OggOutput(output)),
            finished: false,
        })
    }

    /// Hands encoded packets to a dedicated writer thread so a stalled
    /// output volume no longer blocks the caller. Bytes on disk and their
    /// order are unchanged.
    pub fn enable_write_behind(&mut self) -> std::io::Result<()> {
        self.output.enable_write_behind("ogg", AUDIO_BUDGET_BYTES)
    }

    pub fn encoder(&self) -> &OpusEncoder {
        &self.encoder
    }

    pub fn queue_frame(
        &mut self,
        frame: frame::Audio,
        timestamp: Duration,
    ) -> Result<(), ffmpeg::Error> {
        if self.finished && self.output.is_write_behind() {
            return Err(ffmpeg::Error::Exit);
        }
        self.encoder
            .queue_frame_to(frame, timestamp, &mut self.output)
    }

    pub fn is_write_behind(&self) -> bool {
        self.output.is_write_behind()
    }

    pub fn finish(&mut self) -> Result<Result<(), ffmpeg::Error>, FinishError> {
        if self.finished {
            return Err(FinishError::AlreadyFinished);
        }

        self.finished = true;

        let encoder = &mut self.encoder;
        let (flush_result, trailer_result) = self
            .output
            .finish(
                |output| encoder.flush_to(output),
                |output: &mut OggOutput, flush_result| (flush_result, output.0.write_trailer()),
            )
            .map_err(FinishError::StorageStalled)?;
        trailer_result.map_err(FinishError::WriteTrailerFailed)?;

        Ok(flush_result)
    }
}

impl Drop for OggFile {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::opus::OpusEncoder;
    use cap_media_info::AudioInfo;
    use ffmpeg::ChannelLayout;

    fn write_recording(path: std::path::PathBuf, input_rate: u32, total_samples: usize) {
        write_recording_with(path, input_rate, total_samples, false);
    }

    fn write_recording_with(
        path: std::path::PathBuf,
        input_rate: u32,
        total_samples: usize,
        write_behind: bool,
    ) {
        let mut file = open_recording(path, input_rate, write_behind);
        queue_tone(&mut file, input_rate, total_samples);
        file.finish().unwrap().unwrap();
    }

    fn open_recording(path: std::path::PathBuf, input_rate: u32, write_behind: bool) -> OggFile {
        let mut file = OggFile::init(path, OpusEncoder::factory(mono(input_rate))).unwrap();
        if write_behind {
            file.enable_write_behind().unwrap();
        }
        file
    }

    fn mono(input_rate: u32) -> AudioInfo {
        AudioInfo::new_raw(
            format::Sample::F32(format::sample::Type::Packed),
            input_rate,
            1,
        )
    }

    fn tone_frames(
        input_rate: u32,
        total_samples: usize,
    ) -> impl Iterator<Item = (ffmpeg::frame::Audio, Duration)> {
        let chunk = 1024usize;
        (0..total_samples).step_by(chunk).map(move |written| {
            let samples = chunk.min(total_samples - written);
            let mut frame = ffmpeg::frame::Audio::new(
                format::Sample::F32(format::sample::Type::Packed),
                samples,
                ChannelLayout::MONO,
            );
            frame.set_rate(input_rate);
            frame.set_pts(Some(written as i64));
            for (i, value) in frame.data_mut(0)[..samples * 4]
                .chunks_exact_mut(4)
                .enumerate()
            {
                let t = (written + i) as f32 / input_rate as f32;
                value.copy_from_slice(
                    &(0.5 * (t * 440.0 * std::f32::consts::TAU).sin()).to_ne_bytes(),
                );
            }
            (
                frame,
                Duration::from_secs_f64(written as f64 / input_rate as f64),
            )
        })
    }

    fn queue_tone(file: &mut OggFile, input_rate: u32, total_samples: usize) {
        for (frame, timestamp) in tone_frames(input_rate, total_samples) {
            file.queue_frame(frame, timestamp).unwrap();
        }
    }

    fn write_without_page_flush(path: &std::path::Path, input_rate: u32, total_samples: usize) {
        let mut output = format::output(path).unwrap();
        let mut encoder = OpusEncoder::init(mono(input_rate), &mut output).unwrap();
        output.write_header().unwrap();
        for (frame, timestamp) in tone_frames(input_rate, total_samples) {
            encoder.queue_frame(frame, timestamp, &mut output).unwrap();
        }
        encoder.flush(&mut output).unwrap();
        output.write_trailer().unwrap();
    }

    const END_OF_STREAM: u8 = 0x04;

    struct Page {
        flags: u8,
        without_stream_identity: Vec<u8>,
    }

    /// The muxer gives every file a random stream serial and each page's
    /// checksum covers it, so no two files of the same sound match in those
    /// eight bytes of a page, with or without the page flush. They are blanked
    /// here; every other byte has to be equal.
    fn pages(bytes: &[u8]) -> Vec<Page> {
        let mut pages = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            assert_eq!(&rest[..4], b"OggS", "page {} is whole", pages.len());
            let segments = rest[26] as usize;
            let body: usize = rest[27..27 + segments]
                .iter()
                .map(|&size| size as usize)
                .sum();
            let (page, tail) = rest.split_at(27 + segments + body);
            let mut page = page.to_vec();
            page[14..18].fill(0);
            page[22..26].fill(0);
            pages.push(Page {
                flags: page[5],
                without_stream_identity: page,
            });
            rest = tail;
        }
        pages
    }

    fn page_bytes(path: &std::path::Path) -> Vec<Vec<u8>> {
        pages(&std::fs::read(path).unwrap())
            .into_iter()
            .map(|page| page.without_stream_identity)
            .collect()
    }

    fn probed_duration_secs(path: &std::path::Path) -> f64 {
        let input = format::input(path).expect("output should be openable");
        input.duration() as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE)
    }

    #[test]
    fn sustained_96k_input_produces_playable_file() {
        // Mirrors the studio mic path for a 96kHz built-in mic: resampled to
        // 48k opus. A multi-second stream must land on disk with the right
        // duration (github.com/CapSoftware/Cap/issues/2069 claimed it stays
        // 0 bytes).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio-input.ogg");

        write_recording(path.clone(), 96_000, 96_000 * 5);

        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size > 10_000, "5s of opus should be well over 10kB: {size}");

        let duration = probed_duration_secs(&path);
        assert!(
            (duration - 5.0).abs() < 0.2,
            "expected ~5s of audio, probed {duration}s"
        );
    }

    #[test]
    fn write_behind_output_has_the_same_duration_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let inline = dir.path().join("inline.ogg");
        let behind = dir.path().join("behind.ogg");

        write_recording_with(inline.clone(), 48_000, 48_000 * 5, false);
        write_recording_with(behind.clone(), 48_000, 48_000 * 5, true);

        assert_eq!(
            std::fs::metadata(&inline).unwrap().len(),
            std::fs::metadata(&behind).unwrap().len()
        );
        assert!((probed_duration_secs(&behind) - probed_duration_secs(&inline)).abs() < 1e-6);
    }

    #[test]
    fn a_finished_file_is_the_one_a_writer_without_page_flush_makes() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference.ogg");
        write_without_page_flush(&reference, 48_000, 48_000 * 20);
        let reference = page_bytes(&reference);
        assert!(reference.len() > 20, "{} pages", reference.len());

        for write_behind in [false, true] {
            let path = dir.path().join(format!("behind-{write_behind}.ogg"));
            write_recording_with(path.clone(), 48_000, 48_000 * 20, write_behind);
            assert!(
                page_bytes(&path) == reference,
                "write_behind={write_behind}: pages differ from a writer without page flush"
            );
        }
    }

    const UNFINISHED_SECS: usize = 12;
    const UNFINISHED_LAG_SECS: f64 = 3.0;

    #[test]
    fn an_unfinished_recording_has_its_sound_on_disk() {
        for write_behind in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("audio-input.ogg");
            let mut file = open_recording(path.clone(), 48_000, write_behind);
            queue_tone(&mut file, 48_000, 48_000 * UNFINISHED_SECS);
            file.output.drain();

            let size = std::fs::metadata(&path).unwrap().len();
            assert!(
                size > 0,
                "write_behind={write_behind}: nothing on disk after {UNFINISHED_SECS}s"
            );
            let on_disk = probed_duration_secs(&path);
            assert!(
                on_disk >= UNFINISHED_SECS as f64 - UNFINISHED_LAG_SECS,
                "write_behind={write_behind}: {on_disk}s of {UNFINISHED_SECS}s on disk ({size} bytes)"
            );
        }
    }

    #[test]
    fn page_flush_writes_about_once_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio-input.ogg");
        let mut file = open_recording(path.clone(), 48_000, false);
        let seconds = 30;
        let mut writes = 0;
        let mut size = 0;
        for (frame, timestamp) in tone_frames(48_000, 48_000 * seconds) {
            file.queue_frame(frame, timestamp).unwrap();
            let now = std::fs::metadata(&path).unwrap().len();
            if now != size {
                writes += 1;
                size = now;
            }
        }
        assert!(
            (seconds / 2..=seconds * 2).contains(&writes),
            "{writes} writes for {seconds}s of sound"
        );
    }

    const KILLED_WRITER: &str = "CAP_OGG_KILLED_WRITER";
    const KILLED_WRITER_READY: &str = "cap-ogg-killed-writer-ready";
    const KILLED_WRITER_LIMIT: Duration = Duration::from_secs(60);

    /// Runs twice: as the parent, and as the writer the parent kills.
    #[test]
    fn a_killed_writer_leaves_whole_pages_that_decode() {
        use std::io::BufRead;

        if let Some(path) = std::env::var_os(KILLED_WRITER) {
            let write_behind = std::env::var_os("CAP_OGG_KILLED_WRITER_BEHIND").is_some();
            let mut file = open_recording(path.into(), 48_000, write_behind);
            queue_tone(&mut file, 48_000, 48_000 * UNFINISHED_SECS);
            file.output.drain();
            println!("{KILLED_WRITER_READY}");
            std::thread::sleep(KILLED_WRITER_LIMIT * 2);
            std::process::exit(0);
        }

        for write_behind in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("audio-input.ogg");
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "a_killed_writer_leaves_whole_pages_that_decode",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(KILLED_WRITER, &path)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null());
            if write_behind {
                command.env("CAP_OGG_KILLED_WRITER_BEHIND", "1");
            }
            let mut child = command.spawn().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let ready = std::io::BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                    .any(|line| line.contains(KILLED_WRITER_READY));
                let _ = ready_tx.send(ready);
            });
            let ready = ready_rx.recv_timeout(KILLED_WRITER_LIMIT).unwrap_or(false);
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(
                ready,
                "write_behind={write_behind}: the writer was not ready within {KILLED_WRITER_LIMIT:?}"
            );

            let pages = pages(&std::fs::read(&path).unwrap());
            assert!(
                pages.iter().all(|page| page.flags & END_OF_STREAM == 0),
                "write_behind={write_behind}: a killed writer cannot have ended the stream"
            );
            let on_disk = probed_duration_secs(&path);
            assert!(
                on_disk >= UNFINISHED_SECS as f64 - UNFINISHED_LAG_SECS,
                "write_behind={write_behind}: {on_disk}s of {UNFINISHED_SECS}s on disk"
            );

            let mut input = format::input(&path).unwrap();
            let stream = input.streams().best(ffmpeg::media::Type::Audio).unwrap();
            let mut decoder = ffmpeg::codec::Context::from_parameters(stream.parameters())
                .unwrap()
                .decoder()
                .audio()
                .unwrap();
            let mut decoded = 0usize;
            let mut frame = ffmpeg::frame::Audio::empty();
            for (_, packet) in input.packets() {
                decoder.send_packet(&packet).unwrap();
                while decoder.receive_frame(&mut frame).is_ok() {
                    decoded += frame.samples();
                }
            }
            assert!(
                decoded as f64 / 48_000.0 >= UNFINISHED_SECS as f64 - UNFINISHED_LAG_SECS,
                "write_behind={write_behind}: decoded {decoded} samples"
            );
        }
    }

    #[test]
    fn sustained_44k1_input_keeps_its_duration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio-input.ogg");

        write_recording(path.clone(), 44_100, 44_100 * 5);

        let duration = probed_duration_secs(&path);
        assert!(
            (duration - 5.0).abs() < 0.02,
            "expected 5s of audio, probed {duration}s"
        );
    }

    #[test]
    fn resampled_recording_preserves_a_continuous_tone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resampled.ogg");
        write_recording(path.clone(), 44_100, 44_100);

        let mut input = format::input(&path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Audio).unwrap();
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .audio()
            .unwrap();
        let rate = decoder.rate();
        let mut decoded = ffmpeg::frame::Audio::empty();
        let mut samples = Vec::new();
        for (_, packet) in input.packets() {
            decoder.send_packet(&packet).unwrap();
            while decoder.receive_frame(&mut decoded).is_ok() {
                samples.extend_from_slice(decoded.plane::<f32>(0));
            }
        }
        decoder.send_eof().unwrap();
        while decoder.receive_frame(&mut decoded).is_ok() {
            samples.extend_from_slice(decoded.plane::<f32>(0));
        }
        assert!(samples.len().abs_diff(rate as usize) <= 1);
        let error = samples
            .iter()
            .enumerate()
            .skip(1000)
            .take(46_000)
            .map(|(index, sample)| {
                let expected =
                    0.5 * (index as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin();
                (sample - expected).powi(2)
            })
            .sum::<f32>()
            / 46_000.0;
        let largest_step = samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(largest_step < 0.08, "tone discontinuity {largest_step}");
        assert!(error.sqrt() < 0.02, "tone RMS error {}", error.sqrt());
    }

    #[test]
    fn sub_frame_input_is_flushed_not_dropped() {
        // Less input than one opus frame (20ms): finish() must drain the
        // resampler remainder instead of dropping it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio-input.ogg");

        write_recording(path.clone(), 48_000, 480);

        let duration = probed_duration_secs(&path);
        assert!(
            duration > 0.0,
            "sub-frame audio should still be encoded, probed {duration}s"
        );
    }

    #[test]
    fn zero_frames_still_writes_container_header() {
        // A track that never received a frame must not leave a 0-byte file:
        // the container header alone keeps the file structurally valid.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio-input.ogg");

        let info = AudioInfo::new_raw(format::Sample::F32(format::sample::Type::Packed), 48_000, 1);
        let mut file = OggFile::init(path.clone(), OpusEncoder::factory(info)).unwrap();
        file.finish().unwrap().unwrap();

        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size > 0, "even an empty track should have header pages");
    }
}
