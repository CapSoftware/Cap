use super::plan::moov_reserve_bytes;
use super::*;
use crate::{
    estimates::SampleTiming,
    mp4::{
        ExportAudioSource, ExportAudioTimeline, ExportAudioWorker, ExportFrame, Mp4PipelineError,
        join_audio_thread,
    },
};
use cap_editor::AudioRenderer;
use cap_enc_ffmpeg::PacketSink;
use cap_project::ProjectConfiguration;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc, mpsc::RecvTimeoutError},
    time::Duration,
};

const STITCH_POLL_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) enum ChunkMessage {
    Packet(ffmpeg::Packet),
    Finished,
    Failed(String),
}

pub(crate) struct StitchInput {
    pub path: PathBuf,
    pub reserved_path: Option<crate::ReservedEncoderPath>,
    pub settings: EncoderSettings,
    pub total_frames: u32,
    pub reserve_frames: u32,
    pub first_chunk: mpsc::Receiver<ExportFrame>,
    pub later_chunks: Vec<(u32, u32, mpsc::Receiver<ChunkMessage>)>,
    pub audio: Option<(ExportAudioSource, ProjectConfiguration)>,
    pub streaming_audio: Option<ExportAudioRenderer>,
    pub sample_timing: Option<Arc<SampleTiming>>,
}

/// Writes chunk 0's packets to the output and keeps the first one, whose
/// parameter sets every later chunk has to repeat exactly.
pub(crate) struct FirstPacketSink<'a> {
    pub output: &'a mut ffmpeg::format::context::Output,
    pub first: Option<Vec<u8>>,
}

impl PacketSink for FirstPacketSink<'_> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.first.is_none() {
            self.first = Some(packet.data().unwrap_or_default().to_vec());
        }
        packet.write_interleaved(self.output)
    }
}

/// SPS and PPS NAL units of an Annex B access unit.
pub(crate) fn parameter_sets(access_unit: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 <= access_unit.len() {
        if access_unit[index] == 0 && access_unit[index + 1] == 0 && access_unit[index + 2] == 1 {
            starts.push(index + 3);
            index += 3;
        } else {
            index += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(position, &start)| {
            let mut end = starts
                .get(position + 1)
                .map_or(access_unit.len(), |next| next - 3);
            while end > start && access_unit[end - 1] == 0 {
                end -= 1;
            }
            let unit = &access_unit[start..end];
            unit.first()
                .is_some_and(|header| matches!(header & 0x1f, 7 | 8))
                .then_some(unit)
        })
        .collect()
}

pub(crate) fn same_parameter_sets(first: Option<&[u8]>, other: Option<&[u8]>) -> bool {
    match (first, other) {
        (Some(first), Some(other)) => {
            let sets = parameter_sets(first);
            !sets.is_empty() && sets == parameter_sets(other)
        }
        _ => false,
    }
}

struct AudioOutput {
    worker: ExportAudioWorker,
}

impl AudioOutput {
    /// Writes the audio of every frame up to `frame`, waiting for the audio
    /// thread only when it falls more than its lag limit behind.
    fn write_through(
        &mut self,
        frame: u32,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<(), Mp4PipelineError> {
        let worker = &mut self.worker;
        while worker.completed <= frame {
            let packets = if frame - worker.completed >= worker.lag_limit {
                worker.packets.recv().ok()
            } else {
                match worker.packets.try_recv() {
                    Ok(packets) => Some(packets),
                    Err(mpsc::TryRecvError::Empty) => return Ok(()),
                    Err(mpsc::TryRecvError::Disconnected) => None,
                }
            };
            let Some(packets) = packets else {
                return Err(worker
                    .thread
                    .take()
                    .and_then(|thread| join_audio_thread(thread).err())
                    .unwrap_or_else(|| {
                        Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
                    }));
            };
            worker.completed += 1;
            for packet in packets {
                packet
                    .write_interleaved(output)
                    .map_err(|error| Mp4PipelineError::Failure(error.to_string()))?;
            }
        }
        Ok(())
    }

    fn finish(self, output: &mut ffmpeg::format::context::Output) -> Result<(), Mp4PipelineError> {
        let ExportAudioWorker {
            jobs,
            packets,
            thread,
            ..
        } = self.worker;
        drop(jobs);
        for batch in packets.iter() {
            for packet in batch {
                packet
                    .write_interleaved(output)
                    .map_err(|error| Mp4PipelineError::Failure(error.to_string()))?;
            }
        }
        let thread = thread.ok_or_else(|| {
            Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
        })?;
        join_audio_thread(thread)?
            .flush(output)
            .map_err(|error| Mp4PipelineError::Failure(format!("Audio encoding failed: {error}")))
    }
}

fn recv_first_frame(
    receiver: &mpsc::Receiver<ExportFrame>,
    stopped: &impl Fn() -> Result<(), Mp4PipelineError>,
) -> Result<Option<ExportFrame>, Mp4PipelineError> {
    loop {
        match receiver.recv_timeout(STITCH_POLL_INTERVAL) {
            Ok(frame) => return Ok(Some(frame)),
            Err(RecvTimeoutError::Timeout) => stopped()?,
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

fn recv_chunk_message(
    receiver: &mpsc::Receiver<ChunkMessage>,
    stopped: &impl Fn() -> Result<(), Mp4PipelineError>,
    start: u32,
) -> Result<ChunkMessage, Mp4PipelineError> {
    loop {
        match receiver.recv_timeout(STITCH_POLL_INTERVAL) {
            Ok(message) => return Ok(message),
            Err(RecvTimeoutError::Timeout) => stopped()?,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Mp4PipelineError::Failure(format!(
                    "Turbo chunk starting at frame {start} ended without a result"
                )));
            }
        }
    }
}

pub(crate) fn stitch<F: FnMut(u32) -> bool>(
    input: StitchInput,
    progress: &Progress<F>,
) -> Result<(), Mp4PipelineError> {
    let StitchInput {
        path,
        reserved_path,
        settings,
        total_frames,
        reserve_frames,
        first_chunk,
        later_chunks,
        audio,
        mut streaming_audio,
        sample_timing,
    } = input;
    let sampled = sample_timing.is_some();
    let stopped = || {
        if progress.stopped() {
            Err(Mp4PipelineError::Interrupted)
        } else {
            Ok(())
        }
    };
    let failure = |error: String| Mp4PipelineError::Failure(error);

    let first_frame = recv_first_frame(&first_chunk, &stopped)?;
    stopped()?;
    let fps = settings.video_info.frame_rate.0.max(1) as u32;
    let mut output = if let Some(reserved) = &reserved_path {
        crate::check_reserved_path(reserved).map_err(|error| failure(error.to_string()))?;
        ffmpeg::format::output_as(&**reserved, "mp4")
    } else {
        let mut path = path;
        path.set_extension("mp4");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| failure(error.to_string()))?;
        }
        ffmpeg::format::output(&path)
    }
    .map_err(|error| failure(error.to_string()))?;
    let mut encoder = settings
        .builder()
        .build(&mut output)
        .map_err(|error| failure(error.to_string()))?;
    if let Some(timing) = &sample_timing {
        encoder.set_packet_stats(timing.packet_stats());
    }
    let audio_encoder = match &audio {
        Some(_) => Some(
            cap_enc_ffmpeg::aac::AACEncoder::init_for_export(AudioRenderer::info(), &mut output)
                .map_err(|error| failure(error.to_string()))?,
        ),
        None => None,
    };
    let mut options = ffmpeg::Dictionary::new();
    let moov_reserve = moov_reserve_bytes(reserve_frames, fps);
    options.set("moov_size", &moov_reserve.to_string());
    output
        .write_header_with(options)
        .map(|_| ())
        .map_err(|error| failure(error.to_string()))?;

    let mut audio_output = match (audio, audio_encoder) {
        (Some((source, project)), Some(audio_encoder)) => {
            let stream_time_base = output.stream_time_base(audio_encoder.stream_index());
            let stop = progress.stop.clone();
            let user = progress.user.clone();
            let mut worker = ExportAudioWorker::spawn(
                stream_time_base,
                audio_encoder,
                source,
                ExportAudioTimeline {
                    project,
                    fps,
                    sampled,
                },
                move || {
                    stop.load(Ordering::Relaxed)
                        || user
                            .as_ref()
                            .is_some_and(|user| user.load(Ordering::Relaxed))
                },
            )?;
            // Audio runs ahead of the video on purpose: later chunks' packet
            // queues fill only as fast as they encode, so audio rendered while
            // chunk 0 encodes keeps them from waiting on it later. The queued
            // AAC packets cost at most 40 KB per second of timeline.
            if !sampled {
                for frame in 0..total_frames {
                    worker.request(frame, frame);
                }
            }
            Some(AudioOutput { worker })
        }
        _ => None,
    };

    let mut frame = ffmpeg::frame::Video::new(
        ffmpeg::format::Pixel::NV12,
        settings.video_info.width,
        settings.video_info.height,
    );
    let mut converted = None;
    let mut sink = FirstPacketSink {
        output: &mut output,
        first: None,
    };
    let mut written = 0u32;
    let mut next_frame = first_frame;
    loop {
        let input = match next_frame.take() {
            Some(frame) => frame,
            None => match recv_first_frame(&first_chunk, &stopped)? {
                Some(frame) => frame,
                None => break,
            },
        };
        stopped()?;
        if sample_timing
            .as_ref()
            .is_some_and(|timing| timing.is_cancelled())
        {
            return Err(Mp4PipelineError::Interrupted);
        }
        if sampled && let Some(audio) = &mut audio_output {
            audio.worker.request(written, input.timeline_frame);
        }
        fill_input(&input, &mut frame, input.frame_number as i64).map_err(failure)?;
        encoder
            .queue_frame_reusable(&mut frame, &mut converted, Duration::MAX, &mut sink)
            .map_err(|error| failure(error.to_string()))?;
        if let Some(audio) = &mut audio_output {
            audio.write_through(written, &mut *sink.output)?;
        }
        if let Some(timing) = &sample_timing {
            timing.record_frame(input.timeline_frame);
        }
        written += 1;
    }
    stopped()?;
    encoder
        .flush_to(&mut sink)
        .map_err(|error| failure(format!("Video encoding failed: {error}")))?;
    let first_packet = sink.first.take();

    let video_time_base = settings.video_info.time_base;
    let stream_time_base = output.stream_time_base(0);
    for (start, end, chunk) in later_chunks {
        if written != start {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} follows {written} written frames"
            )));
        }
        stopped()?;
        let mut first_in_chunk = true;
        loop {
            match recv_chunk_message(&chunk, &stopped, start)? {
                ChunkMessage::Packet(mut packet) => {
                    if first_in_chunk {
                        if !same_parameter_sets(first_packet.as_deref(), packet.data()) {
                            return Err(failure(format!(
                                "Turbo chunk starting at frame {start} has different H.264 parameter sets"
                            )));
                        }
                        first_in_chunk = false;
                    }
                    let offset = i64::from(start);
                    packet.set_pts(packet.pts().map(|pts| pts + offset));
                    packet.set_dts(packet.dts().map(|dts| dts + offset));
                    packet.set_stream(0);
                    packet.rescale_ts(video_time_base, stream_time_base);
                    packet
                        .write_interleaved(&mut output)
                        .map_err(|error| failure(error.to_string()))?;
                    if let Some(audio) = &mut audio_output {
                        audio.write_through(written, &mut output)?;
                    }
                    written += 1;
                }
                ChunkMessage::Finished => break,
                ChunkMessage::Failed(error) => return Err(failure(error)),
            }
        }
        if written != end {
            return Err(failure(format!(
                "Turbo chunk ending at frame {end} ended after {written} written frames"
            )));
        }
    }
    if !sampled && written != total_frames {
        return Err(failure(format!(
            "Turbo export wrote {written} of {total_frames} frames"
        )));
    }

    match audio_output {
        Some(audio) => audio.finish(&mut output)?,
        None => {
            if let Some(audio) = &mut streaming_audio {
                audio.validate_to_end().map_err(Mp4PipelineError::from)?;
            }
        }
    }
    stopped()?;
    output
        .write_trailer()
        .map_err(|error| failure(error.to_string()))
}
