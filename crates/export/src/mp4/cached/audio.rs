use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool, mpsc},
};

use cap_editor::{
    AudioRenderer, AudioSegment, InputSounds, MusicTracks, SegmentMedia, get_audio_segments,
    load_music_tracks_unless_cancelled,
};
use cap_enc_ffmpeg::{
    PacketQueue, PacketSink,
    aac::{AACEncoder, AacStreamParams},
};
use cap_project::ProjectConfiguration;

use super::{
    CachedExportError, is_cancelled,
    plan::{CacheRoom, ExportCachePlan},
};
use crate::{
    ExporterBase,
    mp4::{
        ExportAudioSource, ExportAudioTimeline, ExportAudioWorker, Mp4PipelineError,
        encode_audio_for_export, join_audio_thread,
    },
    segment_cache::{CachedAudioTrack, CachedPacket, SegmentCache},
};

pub(super) struct AudioCacheTee {
    pub worker: ExportAudioWorker,
    pub params: AacStreamParams,
    pub recorded: Vec<CachedPacket>,
    pub audio_stream_idx: usize,
}

impl AudioCacheTee {
    pub(super) fn write_ready(
        &mut self,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<(), Mp4PipelineError> {
        loop {
            let packets = if self.worker.requested - self.worker.completed > self.worker.lag_limit {
                self.worker.packets.recv().ok()
            } else {
                match self.worker.packets.try_recv() {
                    Ok(packets) => Some(packets),
                    Err(mpsc::TryRecvError::Empty) => return Ok(()),
                    Err(mpsc::TryRecvError::Disconnected) => None,
                }
            };
            let Some(packets) = packets else {
                return Err(worker_stopped_error(&mut self.worker));
            };
            self.worker.completed += 1;
            record_and_write_batch(&mut self.recorded, self.audio_stream_idx, packets, output)?;
        }
    }

    pub(super) fn finish(
        mut self,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<CachedAudioTrack, Mp4PipelineError> {
        let ExportAudioWorker {
            jobs,
            packets,
            thread,
            ..
        } = self.worker;
        drop(jobs);
        for batch in packets.iter() {
            record_and_write_batch(&mut self.recorded, self.audio_stream_idx, batch, output)?;
        }
        let thread = thread.ok_or_else(|| {
            Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
        })?;
        let mut encoder = join_audio_thread(thread)?;
        let mut flush_queue = PacketQueue::new(output.stream_time_base(self.audio_stream_idx));
        encoder
            .flush_to(&mut flush_queue)
            .map_err(|e| Mp4PipelineError::Failure(format!("Audio encoding failed: {e}")))?;
        record_and_write_batch(
            &mut self.recorded,
            self.audio_stream_idx,
            flush_queue.take(),
            output,
        )?;
        Ok(CachedAudioTrack {
            params: Some(self.params),
            packets: self.recorded,
        })
    }
}

fn record_and_write_batch(
    recorded: &mut Vec<CachedPacket>,
    audio_stream_idx: usize,
    batch: Vec<ffmpeg::Packet>,
    output: &mut ffmpeg::format::context::Output,
) -> Result<(), Mp4PipelineError> {
    for mut packet in batch {
        recorded.push(CachedPacket::from_ffmpeg(&packet));
        packet.set_stream(audio_stream_idx);
        packet
            .write_interleaved(output)
            .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
    }
    Ok(())
}

pub(super) fn write_cached_audio_until(
    packets: &[CachedPacket],
    cursor: &mut usize,
    stream_idx: usize,
    in_tb: ffmpeg::Rational,
    out_tb: ffmpeg::Rational,
    target_secs: f64,
    output: &mut ffmpeg::format::context::Output,
) -> Result<(), String> {
    let in_rate = f64::from(in_tb.numerator()) / f64::from(in_tb.denominator().max(1));
    while *cursor < packets.len() {
        let ap = &packets[*cursor];
        if ap.dts as f64 * in_rate > target_secs {
            break;
        }
        ap.to_ffmpeg_rescaled(stream_idx, in_tb, out_tb)
            .write_interleaved(output)
            .map_err(|e| e.to_string())?;
        *cursor += 1;
    }
    Ok(())
}

pub(super) struct LoadedAudio {
    pub segments: Vec<AudioSegment>,
    pub music: MusicTracks,
    pub has_audio: bool,
}

pub(super) async fn load_export_audio(
    segments: &[SegmentMedia],
    project: &ProjectConfiguration,
    project_path: &Path,
    has_input_sounds: bool,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<LoadedAudio> {
    let segments = get_audio_segments(segments).await;
    let music = load_music_tracks_unless_cancelled(project, project_path, is_cancelled)?;
    let has_audio = encode_audio_for_export(
        false,
        !segments.is_empty() && !project.audio.mute,
        !music.is_empty(),
        has_input_sounds,
    );
    Some(LoadedAudio {
        segments,
        music,
        has_audio,
    })
}

fn worker_stopped_error(worker: &mut ExportAudioWorker) -> Mp4PipelineError {
    worker
        .thread
        .take()
        .and_then(|t| join_audio_thread(t).err())
        .unwrap_or_else(|| {
            Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
        })
}

fn map_audio_err(err: Mp4PipelineError) -> CachedExportError {
    match err {
        Mp4PipelineError::Interrupted => CachedExportError::Cancelled,
        Mp4PipelineError::AudioSourceFailure { message, .. } => CachedExportError::Fatal(message),
        other => CachedExportError::Fallback(other.message()),
    }
}

pub(super) async fn encode_audio_detached_to_cache(
    base: &mut ExporterBase,
    plan: &ExportCachePlan,
    fps: u32,
    cache: &SegmentCache,
    room: Arc<CacheRoom>,
    stop: Arc<AtomicBool>,
    user_cancellation: Option<Arc<AtomicBool>>,
) -> Result<CachedAudioTrack, CachedExportError> {
    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = base
        .streaming_audio
        .take()
        .map(|audio| audio.with_input_sounds(input_sounds.clone()));
    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let LoadedAudio {
        segments: audio_segments,
        music,
        has_audio,
    } = load_export_audio(
        &base.segments,
        &base.project_config,
        &base.project_path,
        input_sounds.is_some(),
        &|| is_cancelled(&stop, user_cancellation.as_ref()),
    )
    .await
    .ok_or(CachedExportError::Cancelled)?;

    let music_matches_key = plan.loaded_music_matches_key(&base.project_config, &music);
    let project = base.project_config.clone();
    let total_frames = plan.total_frames;
    let audio_key = plan.audio_key;
    let cache = cache.clone();

    tokio::task::spawn_blocking(move || {
        if let Some(validation) = unused_audio {
            validation
                .validate_to_end()
                .map_err(|err| map_audio_err(Mp4PipelineError::from(err)))?;
        }
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }

        if !has_audio {
            if let Some(mut streaming) = streaming_audio {
                streaming
                    .validate_to_end()
                    .map_err(|err| map_audio_err(Mp4PipelineError::from(err)))?;
            }
            let track = CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            };
            if music_matches_key {
                room.store_audio(&cache, &audio_key, &track);
            }
            return Ok(track);
        }

        let audio_encoder = AACEncoder::init_for_export_detached(AudioRenderer::info())
            .map_err(|e| CachedExportError::Fallback(e.to_string()))?;
        let params = audio_encoder.stream_params();
        let source = match streaming_audio.take() {
            Some(audio) => ExportAudioSource::Streaming(audio),
            None => ExportAudioSource::Renderer(
                AudioRenderer::new(audio_segments)
                    .with_music(music)
                    .with_input_sounds(input_sounds),
            ),
        };
        let worker_stop = stop.clone();
        let worker_user = user_cancellation.clone();
        let mut worker = ExportAudioWorker::spawn(
            params.time_base,
            audio_encoder,
            source,
            ExportAudioTimeline {
                project,
                fps,
                sampled: false,
            },
            move || is_cancelled(&worker_stop, worker_user.as_ref()),
        )
        .map_err(map_audio_err)?;

        let mut recorded = Vec::new();
        for frame in 0..total_frames {
            if is_cancelled(&stop, user_cancellation.as_ref()) {
                let ExportAudioWorker {
                    jobs,
                    packets,
                    thread,
                    ..
                } = worker;
                drop((jobs, packets));
                let _stopped = thread.map(join_audio_thread);
                return Err(CachedExportError::Cancelled);
            }
            worker.request(frame, frame);
            while worker.requested - worker.completed > worker.lag_limit {
                let Some(batch) = worker.packets.recv().ok() else {
                    return Err(map_audio_err(worker_stopped_error(&mut worker)));
                };
                worker.completed += 1;
                recorded.extend(batch.iter().map(CachedPacket::from_ffmpeg));
            }
        }
        let ExportAudioWorker {
            jobs,
            packets,
            thread,
            ..
        } = worker;
        drop(jobs);
        for batch in packets.iter() {
            recorded.extend(batch.iter().map(CachedPacket::from_ffmpeg));
        }
        let thread = thread.ok_or_else(|| {
            CachedExportError::Fallback("Export audio thread stopped early".to_string())
        })?;
        let mut encoder = join_audio_thread(thread).map_err(map_audio_err)?;
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        let mut flush_queue = PacketQueue::new(params.time_base);
        encoder
            .flush_to(&mut flush_queue)
            .map_err(|e| CachedExportError::Fallback(format!("Audio encoding failed: {e}")))?;
        recorded.extend(flush_queue.take().iter().map(CachedPacket::from_ffmpeg));

        let track = CachedAudioTrack {
            params: Some(params),
            packets: recorded,
        };
        if music_matches_key {
            room.store_audio(&cache, &audio_key, &track);
        }
        Ok(track)
    })
    .await
    .map_err(|e| CachedExportError::Fallback(e.to_string()))?
}
