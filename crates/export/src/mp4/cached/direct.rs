use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use cap_editor::{AudioRenderer, InputSounds, get_audio_segments, load_music_tracks_uncached};
use cap_enc_ffmpeg::{PacketSink, aac::AACEncoder};
use futures::FutureExt;
use tokio::sync::Notify;

use super::{
    CachedExportError, MonotonicProgress,
    audio::{AudioCacheTee, write_cached_audio_until},
    encoder::{export_video_info, require_hw_surface},
    is_cancelled,
    mux::{add_cached_audio_stream, open_mp4_output, write_faststart_header},
    plan::{CacheRoom, ExportCachePlan, SegmentPlanEntry},
    render::{
        ThreadJoinGuard, queue_input_frame, render_segments_from_media, spawn_cache_writer,
        spawn_thumbnail_encoder,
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
    extradata: Vec<u8>,
    thumbnail_rx: Option<mpsc::Receiver<Option<Vec<u8>>>>,
    current_seg_idx: usize,
    current_packets: Vec<CachedPacket>,
    cache_tx: mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    room: Arc<CacheRoom>,
    caching_enabled: bool,
}

impl PacketSink for DirectTeeSink<'_> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.caching_enabled && self.room.is_full() {
            self.caching_enabled = false;
            self.current_packets = Vec::new();
        }
        if self.caching_enabled {
            if packet.pts() != packet.dts() {
                self.caching_enabled = false;
                self.current_packets.clear();
            } else if let Some(seg_plan) = self.plan_segments.get(self.current_seg_idx) {
                let local_idx = self.current_packets.len() as i64;
                self.current_packets
                    .push(CachedPacket::from_local_video(local_idx, &packet));
                if self.current_packets.len() == seg_plan.frame_count() as usize {
                    let packets = std::mem::take(&mut self.current_packets);
                    if packets[0].is_key && !turbo::parameter_sets(&packets[0].data).is_empty() {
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
                    } else {
                        self.caching_enabled = false;
                    }
                    self.current_seg_idx += 1;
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
        base.streaming_audio.take();
        None
    };
    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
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

    let (audio_segments, music) =
        if cached_audio.is_none() && streaming_audio.is_none() && plan.has_audio {
            (
                get_audio_segments(&base.segments).await,
                load_music_tracks_uncached(&base.project_config, &base.project_path),
            )
        } else {
            (Vec::new(), Default::default())
        };

    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);
    let video_info = export_video_info(plan.output_size, settings.fps);
    let plan_segments = plan.segments.clone();
    let encoder_mode = plan.encoder_mode;
    let gop = plan.gop;
    let has_audio = plan.has_audio;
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
        } else if has_audio {
            let audio_encoder = AACEncoder::init_for_export(AudioRenderer::info(), &mut output)
                .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
            let mut params = audio_encoder.stream_params();
            let stream_idx = audio_encoder.stream_index();
            params.time_base = output.stream_time_base(stream_idx);
            live_audio_init = Some((audio_encoder, params, stream_idx));
        }

        write_faststart_header(&mut output).map_err(Mp4PipelineError::Failure)?;

        let mut audio_tee = match live_audio_init {
            Some((audio_encoder, mut params, stream_idx)) => {
                let out_tb = output.stream_time_base(stream_idx);
                params.time_base = out_tb;
                let source = match streaming_audio.take() {
                    Some(audio) => ExportAudioSource::Streaming(audio),
                    None => ExportAudioSource::Renderer(
                        AudioRenderer::new(audio_segments)
                            .with_music(music)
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

        let (cache_tx, writer_handle) = spawn_cache_writer(enc_cache, enc_room.clone());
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
            extradata,
            thumbnail_rx: Some(thumb_rx),
            current_seg_idx: 0,
            current_packets: Vec::new(),
            cache_tx,
            room: enc_room,
            caching_enabled: true,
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
            if input.frame_number == 0
                && let Some(tx) = thumb_tx.take()
            {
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
        && !room.is_full()
    {
        let _ = cache.put_audio_track(&key, &track);
    }

    if !progress.finish() {
        return Err(CachedExportError::Cancelled);
    }

    Ok(())
}
