use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::Duration,
};

use cap_editor::SegmentMedia;
use cap_enc_ffmpeg::{PacketSink, h264::H264Encoder};
use cap_rendering::{FrameSubstitution, RenderSegment, RenderingError};
use tracing::warn;

use super::{
    CachedExportError,
    encoder::{export_video_info, require_hw_surface},
    is_cancelled,
    mux::{encode_jpeg_from_nv12, write_thumbnail_bytes},
    plan::{CacheRoom, ExportCachePlan, SegmentPlanEntry},
};
#[cfg(target_os = "macos")]
use crate::mp4::ExportFramePayload;
use crate::{
    ExporterBase,
    mp4::{
        ExportFrame, Mp4ExportSettings, export_render_to_channel,
        turbo::{self, STOPPED},
    },
    segment_cache::{CacheKey, CachedPacket, CachedVideoSegment, SegmentCache, VerifiedVideoMeta},
};

pub(super) fn render_segments_from_media(segments: &[SegmentMedia]) -> Vec<RenderSegment> {
    segments
        .iter()
        .map(|s| RenderSegment {
            cursor: s.cursor.clone(),
            hover_changes: s.hover_changes.clone(),
            keyboard: s.keyboard.clone(),
            decoders: s.decoders.clone(),
            render_display: true,
        })
        .collect()
}

pub(super) fn preroll_before(start_frame: u32, has_camera_blur: bool, fps: u32) -> u32 {
    if has_camera_blur {
        turbo::preroll_frames(fps, start_frame)
    } else {
        start_frame.min(1)
    }
}

pub(super) fn missing_run_window_and_preroll(
    plan: &ExportCachePlan,
    run_segs: Range<usize>,
    fps: u32,
) -> (cap_rendering::FrameWindows, u32) {
    let run_start_frame = plan.segments[run_segs.start].start_frame;
    let run_end_frame = plan.segments[run_segs.end - 1].end_frame;
    let any_camera_blur = plan.segments[run_segs].iter().any(|s| s.has_camera_blur);
    let preroll = preroll_before(run_start_frame, any_camera_blur, fps);
    let window = cap_rendering::FrameWindows::new(
        std::iter::once((run_start_frame - preroll)..run_end_frame).collect(),
    );
    (window, preroll)
}

pub(super) fn ensure_cacheable(
    input: &ExportFrame,
    window_start: u32,
) -> Result<(), CachedExportError> {
    match input.substituted {
        Some(FrameSubstitution::RenderFailed) => Err(CachedExportError::Fallback(
            "A frame could not be rendered".to_string(),
        )),
        None if input.timeline_frame == window_start + input.frame_number => Ok(()),
        _ => Err(CachedExportError::Unsupported),
    }
}

pub(super) fn spawn_cache_writer(
    cache: SegmentCache,
    room: Arc<CacheRoom>,
    committed_frames: Option<Arc<AtomicU32>>,
    cancelled: impl Fn() -> bool + Send + 'static,
) -> (
    mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::sync_channel::<(CacheKey, CachedVideoSegment)>(16);
    let handle = std::thread::Builder::new()
        .name("segment-cache-writer".to_string())
        .spawn(move || {
            for (key, seg) in rx {
                if cancelled() || room.already_holds(&key) {
                    continue;
                }
                let seg_bytes = seg.stored_bytes();
                if !room.has_space_for(seg_bytes) {
                    room.mark_full();
                    continue;
                }
                let writable = room.writable(&cache, seg.frame_count, seg_bytes);
                match writable.put_video_segment(&key, &seg) {
                    Ok(bytes) => {
                        room.stored(seg.frame_count, bytes);
                        if let Some(committed) = &committed_frames {
                            committed.fetch_add(seg.frame_count, Ordering::Relaxed);
                        }
                    }
                    Err(error) => {
                        warn!(%error, "Stopped caching video segments");
                        room.mark_full();
                    }
                }
            }
        })
        .expect("spawn cache writer thread");
    (tx, handle)
}

pub(super) fn spawn_thumbnail_encoder(
    input: &ExportFrame,
    screenshot_path: Option<PathBuf>,
    tx: mpsc::SyncSender<Option<Vec<u8>>>,
) -> Option<std::thread::JoinHandle<()>> {
    if let Some((data, y_stride)) = input.materialize_nv12() {
        let width = input.width;
        let height = input.height;
        std::thread::Builder::new()
            .name("segment-thumb".to_string())
            .spawn(move || {
                let jpeg = encode_jpeg_from_nv12(data, width, height, y_stride);
                if let (Some(pp), Some(bytes)) = (screenshot_path.as_deref(), jpeg.as_deref()) {
                    write_thumbnail_bytes(pp, bytes);
                }
                let _ = tx.send(jpeg);
            })
            .ok()
    } else {
        let _ = tx.send(None);
        None
    }
}

pub(super) fn queue_input_frame(
    encoder: &mut H264Encoder,
    input: &ExportFrame,
    pts: i64,
    force_keyframe: bool,
    reusable_frame: &mut ffmpeg::frame::Video,
    converted_frame: &mut Option<ffmpeg::frame::Video>,
    sink: &mut impl PacketSink,
) -> Result<(), String> {
    let kind = if force_keyframe {
        ffmpeg::picture::Type::I
    } else {
        ffmpeg::picture::Type::None
    };
    #[cfg(target_os = "macos")]
    if let ExportFramePayload::Surface(surface) = &input.payload
        && encoder.is_videotoolbox_hw_input()
    {
        let mut frame =
            unsafe { encoder.wrap_videotoolbox_pixel_buffer(surface.as_pixel_buffer_ptr()) }
                .map_err(|e| e.to_string())?;
        frame.set_pts(Some(pts));
        frame.set_kind(kind);
        return encoder
            .queue_frame_reusable(&mut frame, converted_frame, Duration::MAX, sink)
            .map_err(|e| e.to_string());
    }
    turbo::fill_input(input, reusable_frame, pts)?;
    reusable_frame.set_kind(kind);
    encoder
        .queue_frame_reusable(reusable_frame, converted_frame, Duration::MAX, sink)
        .map_err(|e| e.to_string())
}

pub(super) struct ThreadJoinGuard {
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ThreadJoinGuard {
    pub(super) fn new(handle: Option<std::thread::JoinHandle<()>>) -> Self {
        Self { handle }
    }

    pub(super) fn set(&mut self, handle: Option<std::thread::JoinHandle<()>>) {
        self.handle = handle;
    }

    pub(super) fn join_now(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ThreadJoinGuard {
    fn drop(&mut self) {
        self.join_now();
    }
}

struct RunSegmentSink {
    time_base: ffmpeg::Rational,
    plan_segments: Vec<SegmentPlanEntry>,
    extradata: Vec<u8>,
    thumbnail_rx: Option<mpsc::Receiver<Option<Vec<u8>>>>,
    current_seg_offset: usize,
    current_packets: Vec<CachedPacket>,
    cache_tx: mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    reference_first_packet: Option<Vec<u8>>,
    mismatch_detected: bool,
    b_frame_detected: bool,
    completed_segments: Vec<(usize, VerifiedVideoMeta)>,
}

impl RunSegmentSink {
    fn commit_current_segment(&mut self) {
        let Some(seg_plan) = self.plan_segments.get(self.current_seg_offset) else {
            return;
        };
        let packets = std::mem::take(&mut self.current_packets);
        if packets.len() != seg_plan.frame_count() as usize {
            self.mismatch_detected = true;
            return;
        }
        let first_packet = packets[0].data.clone();
        if !packets[0].is_key || turbo::parameter_sets(&first_packet).is_empty() {
            self.mismatch_detected = true;
            return;
        }
        if let Some(ref reference) = self.reference_first_packet {
            if !turbo::same_parameter_sets(Some(reference.as_slice()), Some(&first_packet)) {
                self.mismatch_detected = true;
                return;
            }
        } else {
            self.reference_first_packet = Some(first_packet.clone());
        }

        let thumbnail_jpeg = if seg_plan.start_frame == 0 {
            self.thumbnail_rx
                .take()
                .and_then(|rx| rx.recv().ok().flatten())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let meta = VerifiedVideoMeta {
            extradata: self.extradata.clone(),
            first_packet,
        };
        let cached = CachedVideoSegment {
            frame_count: seg_plan.frame_count(),
            extradata: self.extradata.clone(),
            thumbnail_jpeg,
            packets,
        };
        if self.cache_tx.send((seg_plan.key, cached)).is_ok() {
            self.completed_segments
                .push((self.current_seg_offset, meta));
        }
        self.current_seg_offset += 1;
    }
}

impl PacketSink for RunSegmentSink {
    fn stream_time_base(&self, _stream_index: usize) -> ffmpeg::Rational {
        self.time_base
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.mismatch_detected || self.b_frame_detected {
            return Err(ffmpeg::Error::External);
        }
        if packet.pts() != packet.dts() {
            self.b_frame_detected = true;
            return Err(ffmpeg::Error::InvalidData);
        }
        let Some(seg_plan) = self.plan_segments.get(self.current_seg_offset) else {
            return Ok(());
        };
        let local_idx = self.current_packets.len() as i64;
        self.current_packets
            .push(CachedPacket::from_local_video(local_idx, &packet));
        if self.current_packets.len() == seg_plan.frame_count() as usize {
            self.commit_current_segment();
        }
        Ok(())
    }
}

pub(super) struct MissingRunParams<'a> {
    pub settings: Mp4ExportSettings,
    pub base: &'a mut ExporterBase,
    pub plan: &'a ExportCachePlan,
    pub run_segs: Range<usize>,
    pub cache: &'a SegmentCache,
    pub reference_first_packet: Option<Vec<u8>>,
    pub committed_frames: Option<Arc<AtomicU32>>,
    pub room: Arc<CacheRoom>,
    pub stop: Arc<AtomicBool>,
    pub user_cancellation: Option<Arc<AtomicBool>>,
}

pub(super) async fn render_and_encode_missing_run(
    params: MissingRunParams<'_>,
    mut on_frame_rendered: impl FnMut() -> bool + Send + 'static,
) -> Result<(Vec<(usize, VerifiedVideoMeta)>, bool), CachedExportError> {
    let MissingRunParams {
        settings,
        base,
        plan,
        run_segs,
        cache,
        reference_first_packet,
        committed_frames,
        room,
        stop,
        user_cancellation,
    } = params;
    let run_start_frame = plan.segments[run_segs.start].start_frame;
    let (window, preroll) = missing_run_window_and_preroll(plan, run_segs.clone(), settings.fps);
    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);

    let video_info = export_video_info(plan.output_size, settings.fps);
    let run_plan_segments = plan.segments[run_segs.clone()].to_vec();
    let encoder_mode = plan.encoder_mode;
    let gop = plan.gop;
    let enc_stop = stop.clone();
    let enc_user = user_cancellation.clone();
    let enc_cache = cache.clone();
    let want_thumb = run_start_frame == 0;

    let encode_task = tokio::task::spawn_blocking(move || {
        let first_frame = frame_rx.recv().ok();
        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        require_hw_surface(encoder_mode, first_frame.as_ref())
            .map_err(CachedExportError::Fallback)?;

        let mut encoder = encoder_mode
            .open_detached(video_info, settings)
            .map_err(CachedExportError::Fallback)?;
        let extradata = encoder.extradata();
        let (writer_stop, writer_user) = (enc_stop.clone(), enc_user.clone());
        let (cache_tx, writer_handle) =
            spawn_cache_writer(enc_cache, room.clone(), committed_frames, move || {
                is_cancelled(&writer_stop, writer_user.as_ref())
            });
        let mut _writer_guard = ThreadJoinGuard::new(Some(writer_handle));
        let mut thumb_guard = ThreadJoinGuard::new(None);
        let (thumb_tx, thumb_rx) = mpsc::sync_channel::<Option<Vec<u8>>>(1);
        let mut thumb_tx = want_thumb.then_some(thumb_tx);
        let mut sink = RunSegmentSink {
            time_base: video_info.time_base,
            plan_segments: run_plan_segments,
            extradata,
            thumbnail_rx: want_thumb.then_some(thumb_rx),
            current_seg_offset: 0,
            current_packets: Vec::new(),
            cache_tx,
            reference_first_packet,
            mismatch_detected: false,
            b_frame_detected: false,
            completed_segments: Vec::new(),
        };

        let mut reusable_frame = ffmpeg::frame::Video::new(
            ffmpeg::format::Pixel::NV12,
            video_info.width,
            video_info.height,
        );
        let mut converted_frame = None;

        for input in first_frame
            .into_iter()
            .chain(std::iter::from_fn(|| frame_rx.recv().ok()))
        {
            if is_cancelled(&enc_stop, enc_user.as_ref()) {
                enc_stop.store(true, Ordering::Relaxed);
                return Err(CachedExportError::Cancelled);
            }
            if room.is_full() {
                return Err(CachedExportError::Full);
            }
            ensure_cacheable(&input, run_start_frame - preroll)?;
            let Some(run_local_frame) = input.frame_number.checked_sub(preroll) else {
                continue;
            };
            if run_local_frame == 0
                && let Some(tx) = thumb_tx.take()
            {
                thumb_guard.set(spawn_thumbnail_encoder(&input, None, tx));
            }
            let force_key = run_local_frame.is_multiple_of(gop);
            if let Err(err) = queue_input_frame(
                &mut encoder,
                &input,
                i64::from(run_local_frame),
                force_key,
                &mut reusable_frame,
                &mut converted_frame,
                &mut sink,
            ) {
                enc_stop.store(true, Ordering::Relaxed);
                return Err(CachedExportError::Fallback(err));
            }
        }

        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }

        encoder
            .flush_to(&mut sink)
            .map_err(|err| CachedExportError::Fallback(format!("Video encoding failed: {err}")))?;

        let completed = sink.completed_segments;
        let mismatch = sink.mismatch_detected || sink.b_frame_detected;
        drop(sink.cache_tx);
        thumb_guard.join_now();
        _writer_guard.join_now();
        if room.is_full() {
            return Err(CachedExportError::Full);
        }

        Ok((completed, mismatch))
    });

    let render_stop = stop.clone();
    let render_user = user_cancellation.clone();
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
        Some(window),
        None,
        None,
        move |frame_idx| {
            if is_cancelled(&render_stop, render_user.as_ref()) {
                return false;
            }
            if frame_idx < preroll {
                true
            } else {
                let keep = on_frame_rendered();
                if !keep {
                    render_stop.store(true, Ordering::Relaxed);
                }
                keep
            }
        },
        None,
    ));

    let (encode_res, render_res) = tokio::join!(encode_task, render_task);
    if matches!(
        render_res,
        Err(RenderingError::FrameDecodeFailed { .. } | RenderingError::FrameUndecodable { .. })
    ) && !is_cancelled(&stop, user_cancellation.as_ref())
    {
        return Err(CachedExportError::Unsupported);
    }
    let (completed, mismatch) =
        encode_res.map_err(|e| CachedExportError::Fallback(e.to_string()))??;
    if is_cancelled(&stop, user_cancellation.as_ref()) {
        return Err(CachedExportError::Cancelled);
    }
    if let Err(err) = render_res {
        if matches!(&err, RenderingError::ImageLoadError(msg) if msg == STOPPED) {
            return Err(CachedExportError::Cancelled);
        }
        return Err(CachedExportError::Fallback(err.to_string()));
    }

    let mapped: Vec<(usize, VerifiedVideoMeta)> = completed
        .into_iter()
        .map(|(local_offset, meta)| (run_segs.start + local_offset, meta))
        .collect();
    if mapped.len() != run_segs.len() {
        return Err(CachedExportError::Fallback(format!(
            "Encoded {} of {} segments in run",
            mapped.len(),
            run_segs.len()
        )));
    }
    Ok((mapped, mismatch))
}
