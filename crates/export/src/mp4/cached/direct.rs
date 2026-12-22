use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use cap_editor::{AudioRenderer, InputSounds};
use cap_enc_ffmpeg::{PacketSink, aac::AACEncoder};
use futures::FutureExt;
use tokio::sync::Notify;

use super::{
    CachedExportError, MonotonicProgress,
    audio::{AudioCacheTee, load_export_audio, write_cached_audio_until},
    encoder::{export_video_info, require_hw_surface},
    is_cancelled,
    mux::{add_cached_audio_stream, open_mp4_output, write_faststart_header},
    plan::{CacheRoom, ExportCachePlan, SegmentPlanEntry},
    render::{
        ThreadJoinGuard, preroll_before, queue_input_frame, render_segments_from_media,
        spawn_cache_writer, spawn_thumbnail_encoder,
    },
};
use crate::{
    ExporterBase,
    mp4::{
        ExportAudioSource, ExportAudioTimeline, ExportAudioWorker, ExportFrame, Mp4ExportSettings,
        Mp4PipelineError, complete_audio_validation, export_render_to_channel,
        render_until_audio_failure, resolve_pipeline_results,
        turbo::{self, STOPPED},
    },
    segment_cache::{CacheKey, CachedAudioTrack, CachedPacket, CachedVideoSegment, SegmentCache},
};

struct DirectTeeSink<'a> {
    output: &'a mut ffmpeg::format::context::Output,
    plan_segments: &'a [SegmentPlanEntry],
    fps: u32,
    extradata: Vec<u8>,
    thumbnail_rx: Option<mpsc::Receiver<Option<Vec<u8>>>>,
    current_seg_idx: usize,
    current_packets: Vec<CachedPacket>,
    cache_tx: mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    room: Arc<CacheRoom>,
    caching_enabled: bool,
    next_frame: u32,
    substituted_frames: Vec<u32>,
}

impl DirectTeeSink<'_> {
    fn before_encoding(&mut self, input: &ExportFrame) {
        if input.frame_number != self.next_frame {
            self.caching_enabled = false;
        }
        self.next_frame = input.frame_number + 1;
        if input.substituted.is_some() {
            self.substituted_frames.push(input.frame_number);
        }
    }

    fn finish_segment(&mut self, seg_plan: &SegmentPlanEntry) {
        let packets = std::mem::take(&mut self.current_packets);
        let preroll = preroll_before(seg_plan.start_frame, seg_plan.has_camera_blur, self.fps);
        let rendered_from = seg_plan.start_frame - preroll..seg_plan.end_frame;
        let substituted = self
            .substituted_frames
            .iter()
            .any(|frame| rendered_from.contains(frame));
        self.current_seg_idx += 1;
        if !packets[0].is_key || turbo::parameter_sets(&packets[0].data).is_empty() {
            self.caching_enabled = false;
            return;
        }
        if substituted {
            return;
        }
        let thumbnail_jpeg = if seg_plan.start_frame == 0 {
            self.thumbnail_rx
                .take()
                .and_then(|rx| rx.recv().ok().flatten())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let cached = CachedVideoSegment {
            frame_count: seg_plan.frame_count(),
            extradata: self.extradata.clone(),
            thumbnail_jpeg,
            packets,
        };
        let _ = self.cache_tx.send((seg_plan.key, cached));
    }
}

impl PacketSink for DirectTeeSink<'_> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        let plan_segments = self.plan_segments;
        if self.caching_enabled && self.room.is_full() {
            self.caching_enabled = false;
            self.current_packets = Vec::new();
        }
        if self.caching_enabled {
            if packet.pts() != packet.dts() {
                self.caching_enabled = false;
                self.current_packets.clear();
            } else if let Some(seg_plan) = plan_segments.get(self.current_seg_idx) {
                let local_idx = self.current_packets.len() as i64;
                self.current_packets
                    .push(CachedPacket::from_local_video(local_idx, &packet));
                if self.current_packets.len() == seg_plan.frame_count() as usize {
                    self.finish_segment(seg_plan);
                }
            }
        }
        packet.write_interleaved(self.output)
    }
}

pub(super) struct DirectMuxParams<'a, F> {
    pub settings: Mp4ExportSettings,
    pub plan: &'a ExportCachePlan,
    pub cached_audio: Option<CachedAudioTrack>,
    pub cache: &'a SegmentCache,
    pub room: Arc<CacheRoom>,
    pub progress: Arc<MonotonicProgress<F>>,
    pub stop: Arc<AtomicBool>,
    pub user_cancellation: Option<Arc<AtomicBool>>,
}

pub(super) async fn direct_mux_and_tee<F: FnMut(u32) -> bool + Send + 'static>(
    base: &mut ExporterBase,
    params: DirectMuxParams<'_, F>,
) -> Result<(), CachedExportError> {
    let DirectMuxParams {
        settings,
        plan,
        cached_audio,
        cache,
        room,
        progress,
        stop,
        user_cancellation,
    } = params;
    let output_path = base.output_path.clone();
    let temporary_output = base.staged_output.clone();
    let reserved_encoder_path = base.reserved_encoder_path.clone();
    let encoder_output_path = temporary_output
        .as_ref()
        .map(|p| p.to_path_buf())
        .unwrap_or(output_path);

    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = if cached_audio.is_none() {
        base.streaming_audio
            .take()
            .map(|audio| audio.with_input_sounds(input_sounds.clone()))
    } else {
        base.streaming_audio = None;
        None
    };
    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let loaded_audio = match cached_audio {
        Some(_) => None,
        None => Some(
            load_export_audio(
                &base.segments,
                &base.project_config,
                &base.project_path,
                input_sounds.is_some(),
                &|| is_cancelled(&stop, user_cancellation.as_ref()),
            )
            .await
            .ok_or(CachedExportError::Cancelled)?,
        ),
    };

    let music_matches_key = loaded_audio
        .as_ref()
        .is_none_or(|audio| plan.loaded_music_matches_key(&base.project_config, &audio.music));

    let validation_failure = unused_audio.as_ref().map(|_| Arc::new(Notify::new()));
    let audio_validation = unused_audio.map(|validation| {
        let abort = stop.clone();
        let failure = validation_failure.as_ref().unwrap().clone();
        let worker_abort = abort.clone();
        let worker_failure = failure.clone();
        let temporary_output_guard = temporary_output.clone();
        let task = tokio::task::spawn_blocking(move || {
            let _temporary_output_guard = temporary_output_guard;
            let result = validation.validate_to_end().map_err(Mp4PipelineError::from);
            if result.is_err() {
                worker_abort.store(true, Ordering::Relaxed);
                worker_failure.notify_one();
            }
            result
        });
        (task, abort, failure)
    });

    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);
    let video_info = export_video_info(plan.output_size, settings.fps);
    let plan_segments = plan.segments.clone();
    let encoder_mode = plan.encoder_mode;
    let gop = plan.gop;
    let audio_key = plan.audio_key;
    let project_for_audio = base.project_config.clone();
    let enc_stop = stop.clone();
    let enc_user = user_cancellation.clone();
    let enc_cache = cache.clone();
    let enc_room = room.clone();
    let enc_temp_guard = temporary_output.clone();
    let screenshot_project_path = base
        .reserved_encoder_path
        .is_none()
        .then(|| base.project_path.clone());

    let encoder_task = tokio::task::spawn_blocking(move || {
        let _temporary_output_guard = enc_temp_guard;
        let first_frame = frame_rx.recv().ok();
        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(Mp4PipelineError::Interrupted);
        }
        require_hw_surface(encoder_mode, first_frame.as_ref())
            .map_err(Mp4PipelineError::Failure)?;

        let mut output = open_mp4_output(&encoder_output_path, reserved_encoder_path.as_deref())
            .map_err(Mp4PipelineError::Failure)?;
        let mut video_encoder = encoder_mode
            .open_attached(video_info, settings, &mut output)
            .map_err(Mp4PipelineError::Failure)?;
        let extradata = video_encoder.extradata();

        let mut live_audio_init = None;
        let mut cached_audio_stream: Option<(usize, ffmpeg::Rational)> = None;
        if let Some(ref cached_track) = cached_audio {
            if let Some(ref params) = cached_track.params {
                let idx = add_cached_audio_stream(&mut output, params)
                    .map_err(Mp4PipelineError::Failure)?;
                cached_audio_stream = Some((idx, params.time_base));
            }
        } else if let Some(audio) = loaded_audio.filter(|audio| audio.has_audio) {
            let audio_encoder = AACEncoder::init_for_export(AudioRenderer::info(), &mut output)
                .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
            let mut params = audio_encoder.stream_params();
            let stream_idx = audio_encoder.stream_index();
            params.time_base = output.stream_time_base(stream_idx);
            live_audio_init = Some((audio_encoder, params, stream_idx, audio));
        }

        write_faststart_header(&mut output).map_err(Mp4PipelineError::Failure)?;

        let mut audio_tee = match live_audio_init {
            Some((audio_encoder, mut params, stream_idx, loaded)) => {
                let out_tb = output.stream_time_base(stream_idx);
                params.time_base = out_tb;
                let source = match streaming_audio.take() {
                    Some(audio) => ExportAudioSource::Streaming(audio),
                    None => ExportAudioSource::Renderer(
                        AudioRenderer::new(loaded.segments)
                            .with_music(loaded.music)
                            .with_input_sounds(input_sounds),
                    ),
                };
                let worker_stop = enc_stop.clone();
                let worker_user = enc_user.clone();
                let worker = ExportAudioWorker::spawn(
                    out_tb,
                    audio_encoder,
                    source,
                    ExportAudioTimeline {
                        project: project_for_audio,
                        fps: settings.fps,
                        sampled: false,
                    },
                    move || is_cancelled(&worker_stop, worker_user.as_ref()),
                )?;
                Some(AudioCacheTee {
                    worker,
                    params,
                    recorded: Vec::new(),
                    audio_stream_idx: stream_idx,
                })
            }
            None => None,
        };

        let cached_audio_out_tb = cached_audio_stream.map(|(idx, _)| output.stream_time_base(idx));
        let cached_audio_packets = cached_audio
            .as_ref()
            .map(|a| a.packets.as_slice())
            .unwrap_or(&[]);
        let mut cached_audio_cursor = 0usize;

        let (writer_stop, writer_user) = (enc_stop.clone(), enc_user.clone());
        let (cache_tx, writer_handle) =
            spawn_cache_writer(enc_cache, enc_room.clone(), None, move || {
                is_cancelled(&writer_stop, writer_user.as_ref())
            });
        let mut writer_guard = ThreadJoinGuard::new(Some(writer_handle));
        let mut thumb_guard = ThreadJoinGuard::new(None);
        let (thumb_tx, thumb_rx) = mpsc::sync_channel::<Option<Vec<u8>>>(1);
        let mut thumb_tx = Some(thumb_tx);

        let mut reusable_frame = ffmpeg::frame::Video::new(
            ffmpeg::format::Pixel::NV12,
            video_info.width,
            video_info.height,
        );
        let mut converted_frame = None;

        let mut tee_sink = DirectTeeSink {
            output: &mut output,
            plan_segments: &plan_segments,
            fps: settings.fps,
            extradata,
            thumbnail_rx: Some(thumb_rx),
            current_seg_idx: 0,
            current_packets: Vec::new(),
            cache_tx,
            room: enc_room,
            caching_enabled: true,
            next_frame: 0,
            substituted_frames: Vec::new(),
        };

        let mut failed_or_cancelled: Option<Mp4PipelineError> = None;

        for input in first_frame
            .into_iter()
            .chain(std::iter::from_fn(|| frame_rx.recv().ok()))
        {
            if is_cancelled(&enc_stop, enc_user.as_ref()) {
                failed_or_cancelled = Some(Mp4PipelineError::Interrupted);
                break;
            }
            if let Some(tx) = thumb_tx.take() {
                thumb_guard.set(spawn_thumbnail_encoder(
                    &input,
                    screenshot_project_path.clone(),
                    tx,
                ));
            }
            if let Some(ref mut audio) = audio_tee {
                audio
                    .worker
                    .request(input.frame_number, input.timeline_frame);
            }

            tee_sink.before_encoding(&input);
            let force_key = input.frame_number.is_multiple_of(gop);
            if let Err(err) = queue_input_frame(
                &mut video_encoder,
                &input,
                i64::from(input.frame_number),
                force_key,
                &mut reusable_frame,
                &mut converted_frame,
                &mut tee_sink,
            ) {
                failed_or_cancelled = Some(Mp4PipelineError::Failure(err));
                break;
            }

            if let Some(ref mut audio) = audio_tee
                && let Err(err) = audio.write_ready(tee_sink.output)
            {
                failed_or_cancelled = Some(err);
                break;
            }
            if let (Some((audio_idx, audio_in_tb)), Some(audio_out_tb)) =
                (cached_audio_stream, cached_audio_out_tb)
            {
                let target_secs = f64::from(input.frame_number + 1) / f64::from(settings.fps);
                if let Err(err) = write_cached_audio_until(
                    cached_audio_packets,
                    &mut cached_audio_cursor,
                    audio_idx,
                    audio_in_tb,
                    audio_out_tb,
                    target_secs,
                    tee_sink.output,
                ) {
                    failed_or_cancelled = Some(Mp4PipelineError::Failure(err));
                    break;
                }
            }
        }

        if let Some(err) = failed_or_cancelled {
            enc_stop.store(true, Ordering::Relaxed);
            drop(tee_sink);
            thumb_guard.join_now();
            writer_guard.join_now();
            return Err(err);
        }
        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            drop(tee_sink);
            thumb_guard.join_now();
            writer_guard.join_now();
            return Err(Mp4PipelineError::Interrupted);
        }

        let video_flush = video_encoder.flush_to(&mut tee_sink);
        drop(tee_sink);
        thumb_guard.join_now();
        writer_guard.join_now();
        video_flush
            .map_err(|e| Mp4PipelineError::Failure(format!("Video encoding failed: {e}")))?;

        let mut recorded_audio: Option<CachedAudioTrack> = None;
        if let Some(audio) = audio_tee.take() {
            recorded_audio = Some(audio.finish(&mut output)?);
        } else if let (Some((audio_idx, audio_in_tb)), Some(audio_out_tb)) =
            (cached_audio_stream, cached_audio_out_tb)
        {
            write_cached_audio_until(
                cached_audio_packets,
                &mut cached_audio_cursor,
                audio_idx,
                audio_in_tb,
                audio_out_tb,
                f64::INFINITY,
                &mut output,
            )
            .map_err(Mp4PipelineError::Failure)?;
        } else if let Some(ref mut streaming) = streaming_audio {
            streaming
                .validate_to_end()
                .map_err(Mp4PipelineError::from)?;
            recorded_audio = Some(CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            });
        } else if cached_audio.is_none() {
            recorded_audio = Some(CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            });
        }

        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(Mp4PipelineError::Interrupted);
        }

        output
            .write_trailer()
            .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;

        Ok::<_, Mp4PipelineError>((recorded_audio, audio_key))
    })
    .then({
        let stop = stop.clone();
        move |res| async move {
            let result = res
                .map_err(|e| Mp4PipelineError::Failure(e.to_string()))
                .and_then(|v| v);
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            result
        }
    });

    let render_stop = stop.clone();
    let render_user = user_cancellation.clone();
    let render_progress = progress.clone();
    let render_task = Box::pin(export_render_to_channel(
        &base.render_constants,
        &base.project_config,
        frame_tx,
        &base.recording_meta,
        &base.studio_meta,
        render_segments_from_media(&base.segments),
        settings.fps,
        settings.resolution_base,
        &base.recordings,
        None,
        None,
        None,
        move |frame| {
            let keep =
                !is_cancelled(&render_stop, render_user.as_ref()) && render_progress.report(frame);
            if !keep {
                render_stop.store(true, Ordering::Relaxed);
            }
            keep
        },
        None,
    ))
    .then({
        let stop = stop.clone();
        move |res| async move {
            let result = res.map_err(|error| match &error {
                cap_rendering::RenderingError::ImageLoadError(msg) if msg == STOPPED => {
                    Mp4PipelineError::Interrupted
                }
                _ => Mp4PipelineError::Failure(error.to_string()),
            });
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            result
        }
    });

    let validation_fut = async move {
        match audio_validation {
            Some((task, abort, failure)) => complete_audio_validation(task, abort, failure).await,
            None => Ok(()),
        }
    };

    let (encoder_res, render_res, validation_res) = tokio::join!(
        encoder_task,
        render_until_audio_failure(render_task, validation_failure),
        validation_fut,
    );

    let (recorded_audio, enc_err) = match encoder_res {
        Ok(recorded) => (Some(recorded), Ok(PathBuf::new())),
        Err(err) => (None, Err(err)),
    };

    if let Err(err) = resolve_pipeline_results(enc_err, render_res, validation_res) {
        if err == STOPPED
            || progress.was_cancelled()
            || user_cancellation
                .as_ref()
                .is_some_and(|u| u.load(Ordering::Relaxed))
        {
            return Err(CachedExportError::Cancelled);
        }
        return Err(CachedExportError::Fallback(err));
    }

    if is_cancelled(&stop, user_cancellation.as_ref()) || progress.was_cancelled() {
        return Err(CachedExportError::Cancelled);
    }

    if let Some((Some(track), key)) = recorded_audio
        && music_matches_key
    {
        room.store_audio(cache, &key, &track);
    }

    if !progress.finish() {
        return Err(CachedExportError::Cancelled);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::{ExportCompression, ExportFramePayload};
    use cap_project::XY;
    use cap_rendering::{FrameSubstitution, SharedNv12Buffer};

    const GOP: u32 = 4;

    fn cached_segments(
        pictures: impl Iterator<Item = (u32, bool)>,
        has_camera_blur: bool,
    ) -> Vec<bool> {
        let dir = tempfile::tempdir().unwrap();
        let settings = Mp4ExportSettings {
            fps: 4,
            resolution_base: XY::new(64, 64),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };
        let mode = super::super::encoder::CacheEncoderMode::resolve(settings, (64, 64), true, true)
            .unwrap();
        let segments: Vec<SegmentPlanEntry> = (0..3u8)
            .map(|index| SegmentPlanEntry {
                start_frame: u32::from(index) * GOP,
                end_frame: (u32::from(index) + 1) * GOP,
                key: [index; 32],
                has_camera_blur,
            })
            .collect();
        let plan = ExportCachePlan {
            encoder_mode: mode,
            output_size: (64, 64),
            fps: settings.fps,
            gop: GOP,
            total_frames: 3 * GOP,
            segments,
            audio_key: [9; 32],
            missing_music: Default::default(),
        };
        let cache = SegmentCache::open(dir.path().join("cache"), 1_000_000).unwrap();
        let room = Arc::new(CacheRoom::for_preparation(&cache, &plan, &[]));

        let video_info = export_video_info((64, 64), settings.fps);
        let mut output = open_mp4_output(&dir.path().join("out.mp4"), None).unwrap();
        let mut encoder = mode
            .open_attached(video_info, settings, &mut output)
            .unwrap();
        write_faststart_header(&mut output).unwrap();
        let (cache_tx, writer) =
            spawn_cache_writer(cache.clone(), Arc::clone(&room), None, || false);
        let mut sink = DirectTeeSink {
            output: &mut output,
            plan_segments: &plan.segments,
            fps: settings.fps,
            extradata: encoder.extradata(),
            thumbnail_rx: None,
            current_seg_idx: 0,
            current_packets: Vec::new(),
            cache_tx,
            room,
            caching_enabled: true,
            next_frame: 0,
            substituted_frames: Vec::new(),
        };
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 64, 64);
        for (frame_number, substituted) in pictures {
            let input = ExportFrame {
                payload: ExportFramePayload::Cpu(SharedNv12Buffer::from_vec(vec![
                    frame_number
                        as u8
                        * 16;
                    64 * 64 * 3 / 2
                ])),
                width: 64,
                height: 64,
                y_stride: 64,
                frame_number,
                timeline_frame: frame_number,
                substituted: substituted.then_some(FrameSubstitution::DecodeFailed),
            };
            sink.before_encoding(&input);
            queue_input_frame(
                &mut encoder,
                &input,
                i64::from(frame_number),
                frame_number.is_multiple_of(GOP),
                &mut frame,
                &mut None,
                &mut sink,
            )
            .unwrap();
        }
        encoder.flush_to(&mut sink).unwrap();
        drop(sink);
        writer.join().unwrap();

        plan.segments
            .iter()
            .map(|segment| cache.get_video_segment(&segment.key, GOP).is_some())
            .collect()
    }

    #[test]
    fn segments_with_repeated_pictures_are_not_cached() {
        let cached = |repeated, has_camera_blur| {
            let pictures = (0..3 * GOP).map(|frame| (frame, frame == repeated));
            cached_segments(pictures, has_camera_blur)
        };
        assert_eq!(cached(GOP + 1, false), [true, false, true]);
        assert_eq!(cached(2 * GOP - 1, false), [true, false, false]);
        assert_eq!(cached(GOP + 1, true), [true, false, false]);
    }

    #[test]
    fn nothing_is_cached_when_the_first_picture_is_missing() {
        let pictures = (1..3 * GOP).map(|frame| (frame, false));
        assert_eq!(cached_segments(pictures, false), [false; 3]);
    }
}
