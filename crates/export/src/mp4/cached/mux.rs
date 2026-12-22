use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool, mpsc},
};

use cap_enc_ffmpeg::{PacketSink, aac::AacStreamParams, h264::H264Encoder};
use image::ImageBuffer;

use super::{
    CachedExportError, MonotonicProgress, audio::write_cached_audio_until, is_cancelled,
    plan::ExportCachePlan,
};
use crate::{
    ReservedEncoderPath,
    mp4::{TemporaryExportOutput, rgba_into_rgb},
    segment_cache::{CacheKey, CachedAudioTrack, CachedVideoSegment, SegmentCache},
};

pub(super) fn encode_jpeg_from_nv12(
    nv12_data: Vec<u8>,
    width: u32,
    height: u32,
    y_stride: u32,
) -> Option<Vec<u8>> {
    let y_plane_size = (y_stride as usize) * (height as usize);
    if y_plane_size >= nv12_data.len() {
        return None;
    }
    let (y_data, uv_data) = nv12_data.split_at(y_plane_size);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    cap_rendering::cpu_yuv::nv12_to_rgba_simd(
        y_data,
        uv_data,
        width,
        height,
        y_stride,
        width,
        &mut rgba,
        cap_rendering::cpu_yuv::YuvMatrix::Bt709,
    );
    drop(nv12_data);
    let rgb = ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(width, height, rgba_into_rgb(rgba))?;
    let mut bytes = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut bytes, image::ImageFormat::Jpeg).ok()?;
    Some(bytes.into_inner())
}

pub(super) fn write_thumbnail_bytes(project_path: &Path, jpeg: &[u8]) {
    if jpeg.is_empty() {
        return;
    }
    let dir = project_path.join("screenshots");
    if fs::create_dir(&dir).is_ok() || dir.is_dir() {
        let _ = fs::write(dir.join("display.jpg"), jpeg);
    }
}

unsafe fn set_codecpar_extradata(
    par: *mut ffmpeg::ffi::AVCodecParameters,
    data: &[u8],
) -> Result<(), String> {
    let size = data.len();
    let buf = unsafe {
        ffmpeg::ffi::av_mallocz(size + ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
            .cast::<u8>()
    };
    if buf.is_null() {
        return Err("Failed to allocate codec extradata".to_string());
    }
    unsafe {
        if !(*par).extradata.is_null() {
            ffmpeg::ffi::av_free((*par).extradata.cast());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf, size);
        (*par).extradata = buf;
        (*par).extradata_size = size as i32;
    }
    Ok(())
}

pub(super) fn open_mp4_output(
    output_path: &Path,
    reserved_path: Option<&Path>,
) -> Result<ffmpeg::format::context::Output, String> {
    if let Some(reserved) = reserved_path {
        crate::check_reserved_path(reserved).map_err(|e| e.to_string())?;
        ffmpeg::format::output_as(reserved, "mp4").map_err(|e| e.to_string())
    } else {
        let mut path = output_path.to_path_buf();
        path.set_extension("mp4");
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        ffmpeg::format::output(&path).map_err(|e| e.to_string())
    }
}

pub(super) fn add_cached_video_stream(
    output: &mut ffmpeg::format::context::Output,
    output_size: (u32, u32),
    fps: u32,
    bitrate: usize,
    extradata: &[u8],
) -> Result<usize, String> {
    let mut stream = output
        .add_stream(ffmpeg::codec::Id::H264)
        .map_err(|e| e.to_string())?;
    let index = stream.index();
    stream.set_time_base((1, H264Encoder::TIME_BASE));
    stream.set_rate((fps as i32, 1));
    unsafe {
        let raw = stream.as_mut_ptr();
        (*raw).r_frame_rate = ffmpeg::Rational::new(fps as i32, 1).into();
        (*raw).avg_frame_rate = ffmpeg::Rational::new(fps as i32, 1).into();
        let par = (*raw).codecpar;
        (*par).codec_type = ffmpeg::ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
        (*par).codec_id = ffmpeg::ffi::AVCodecID::AV_CODEC_ID_H264;
        (*par).codec_tag = 0;
        (*par).width = output_size.0 as i32;
        (*par).height = output_size.1 as i32;
        (*par).format = ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
        (*par).bit_rate = bitrate as i64;
        (*par).color_range = ffmpeg::ffi::AVColorRange::AVCOL_RANGE_MPEG;
        (*par).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*par).color_trc = ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        (*par).color_space = ffmpeg::ffi::AVColorSpace::AVCOL_SPC_BT709;
        (*par).chroma_location = ffmpeg::ffi::AVChromaLocation::AVCHROMA_LOC_LEFT;
        if !extradata.is_empty() {
            set_codecpar_extradata(par, extradata)?;
        }
    }
    Ok(index)
}

pub(super) fn add_cached_audio_stream(
    output: &mut ffmpeg::format::context::Output,
    params: &AacStreamParams,
) -> Result<usize, String> {
    let mut stream = output
        .add_stream(ffmpeg::codec::Id::AAC)
        .map_err(|e| e.to_string())?;
    let index = stream.index();
    stream.set_time_base(params.time_base);
    unsafe {
        let par = (*stream.as_mut_ptr()).codecpar;
        (*par).codec_type = ffmpeg::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO;
        (*par).codec_id = ffmpeg::ffi::AVCodecID::AV_CODEC_ID_AAC;
        (*par).codec_tag = 0;
        (*par).sample_rate = params.sample_rate as i32;
        (*par).bit_rate = params.bit_rate;
        (*par).frame_size = params.frame_size as i32;
        (*par).initial_padding = params.initial_padding;
        ffmpeg::ffi::av_channel_layout_default(&mut (*par).ch_layout, i32::from(params.channels));
        if !params.extradata.is_empty() {
            set_codecpar_extradata(par, &params.extradata)?;
        }
    }
    Ok(index)
}

pub(super) fn write_faststart_header(
    output: &mut ffmpeg::format::context::Output,
) -> Result<(), String> {
    let mut opts = ffmpeg::Dictionary::new();
    opts.set("movflags", "+faststart");
    output
        .write_header_with(opts)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(super) struct PureMuxInput<'a> {
    pub encoder_output_path: &'a Path,
    pub reserved_encoder_path: Option<&'a Path>,
    pub project_path: Option<&'a Path>,
    pub cache: &'a SegmentCache,
    pub plan: &'a ExportCachePlan,
    pub fps: u32,
    pub extradata: &'a [u8],
    pub loaded_segments: Vec<Option<CachedVideoSegment>>,
    pub cached_audio: Option<CachedAudioTrack>,
    pub stop: Arc<AtomicBool>,
    pub user_cancellation: Option<Arc<AtomicBool>>,
}

pub(super) fn pure_mux<F: FnMut(u32) -> bool>(
    input: PureMuxInput<'_>,
    progress: &MonotonicProgress<F>,
) -> Result<(), CachedExportError> {
    ffmpeg::init().map_err(|e| CachedExportError::Fallback(e.to_string()))?;

    if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
        return Err(CachedExportError::Cancelled);
    }

    let mut output = open_mp4_output(input.encoder_output_path, input.reserved_encoder_path)
        .map_err(CachedExportError::Fallback)?;

    let video_stream_idx = add_cached_video_stream(
        &mut output,
        input.plan.output_size,
        input.fps,
        input.plan.encoder_mode.bitrate(),
        input.extradata,
    )
    .map_err(CachedExportError::Fallback)?;

    let audio_stream = match input.cached_audio.as_ref().and_then(|a| a.params.as_ref()) {
        Some(params) => {
            let idx = add_cached_audio_stream(&mut output, params)
                .map_err(CachedExportError::Fallback)?;
            Some((idx, params.time_base))
        }
        None => None,
    };

    write_faststart_header(&mut output).map_err(CachedExportError::Fallback)?;

    let video_in_tb = ffmpeg::Rational::new(1, input.fps as i32);
    let video_out_tb = output.stream_time_base(video_stream_idx);
    let audio_out_tb = audio_stream.map(|(idx, _)| output.stream_time_base(idx));
    let audio_packets = input
        .cached_audio
        .as_ref()
        .map(|a| a.packets.as_slice())
        .unwrap_or(&[]);
    let mut audio_cursor = 0usize;

    let mut first_segment_thumb: Option<Vec<u8>> = None;

    let any_streaming_from_disk = input.loaded_segments.iter().any(Option::is_none);
    let (prefetch_rx, prefetch_handle, mut direct_iter) = if any_streaming_from_disk {
        let (tx, rx) = mpsc::sync_channel::<Option<CachedVideoSegment>>(4);
        let reader_cache = input.cache.clone();
        let reader_stop = Arc::clone(&input.stop);
        let reader_cancel = input.user_cancellation.clone();
        let tasks: Vec<(CacheKey, u32, Option<CachedVideoSegment>)> = input
            .plan
            .segments
            .iter()
            .zip(input.loaded_segments)
            .map(|(seg_plan, preloaded)| (seg_plan.key, seg_plan.frame_count(), preloaded))
            .collect();
        let handle = std::thread::Builder::new()
            .name("segment-cache-prefetch".to_string())
            .spawn(move || {
                for (key, frame_count, preloaded) in tasks {
                    if is_cancelled(&reader_stop, reader_cancel.as_ref()) {
                        break;
                    }
                    let seg =
                        preloaded.or_else(|| reader_cache.get_video_segment(&key, frame_count));
                    if tx.send(seg).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn segment cache prefetch thread");
        (Some(rx), Some(handle), Vec::new().into_iter())
    } else {
        (None, None, input.loaded_segments.into_iter())
    };

    let mux_result: Result<(), CachedExportError> = (|| {
        for (seg_idx, seg_plan) in input.plan.segments.iter().enumerate() {
            if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
                return Err(CachedExportError::Cancelled);
            }
            let segment = match &prefetch_rx {
                Some(rx) => rx.recv().ok().flatten(),
                None => direct_iter.next().flatten(),
            }
            .ok_or_else(|| {
                CachedExportError::Fallback(format!(
                    "Cached segment {seg_idx} disappeared during stitch"
                ))
            })?;
            if seg_idx == 0 && input.project_path.is_some() {
                first_segment_thumb = Some(segment.thumbnail_jpeg.clone());
            }

            for (local_idx, vp) in segment.packets.iter().enumerate() {
                let global_frame = seg_plan.start_frame + local_idx as u32;
                let global_i64 = i64::from(global_frame);
                let pts = ffmpeg::Rescale::rescale(&global_i64, video_in_tb, video_out_tb);
                let next_pts =
                    ffmpeg::Rescale::rescale(&(global_i64 + 1), video_in_tb, video_out_tb);
                let mut pkt = ffmpeg::Packet::copy(&vp.data);
                pkt.set_pts(Some(pts));
                pkt.set_dts(Some(pts));
                pkt.set_duration((next_pts - pts).max(1));
                if vp.is_key {
                    pkt.set_flags(ffmpeg::packet::Flags::KEY);
                }
                pkt.set_stream(video_stream_idx);
                pkt.write_interleaved(&mut output)
                    .map_err(|e| CachedExportError::Fallback(e.to_string()))?;

                if let (Some((audio_idx, audio_in_tb)), Some(audio_out_tb)) =
                    (audio_stream, audio_out_tb)
                {
                    let video_secs = f64::from(global_frame + 1) / f64::from(input.fps);
                    write_cached_audio_until(
                        audio_packets,
                        &mut audio_cursor,
                        audio_idx,
                        audio_in_tb,
                        audio_out_tb,
                        video_secs,
                        &mut output,
                    )
                    .map_err(CachedExportError::Fallback)?;
                }
            }

            if !progress.report(seg_plan.end_frame.saturating_sub(1)) {
                return Err(CachedExportError::Cancelled);
            }
        }
        Ok(())
    })();

    drop(prefetch_rx);
    if let Some(handle) = prefetch_handle {
        let _ = handle.join();
    }
    mux_result?;

    if let (Some((audio_idx, audio_in_tb)), Some(audio_out_tb)) = (audio_stream, audio_out_tb) {
        write_cached_audio_until(
            audio_packets,
            &mut audio_cursor,
            audio_idx,
            audio_in_tb,
            audio_out_tb,
            f64::INFINITY,
            &mut output,
        )
        .map_err(CachedExportError::Fallback)?;
    }

    if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
        return Err(CachedExportError::Cancelled);
    }

    output
        .write_trailer()
        .map_err(|e| CachedExportError::Fallback(e.to_string()))?;

    if let (Some(project_path), Some(thumb_jpeg)) = (input.project_path, first_segment_thumb) {
        write_thumbnail_bytes(project_path, &thumb_jpeg);
    }

    if !progress.finish() {
        return Err(CachedExportError::Cancelled);
    }

    Ok(())
}

pub(super) struct OwnedPureMuxInput {
    pub encoder_output_path: PathBuf,
    pub staged_output: Option<Arc<TemporaryExportOutput>>,
    pub reserved_encoder_path: Option<ReservedEncoderPath>,
    pub project_path: Option<PathBuf>,
    pub cache: SegmentCache,
    pub plan: ExportCachePlan,
    pub fps: u32,
    pub extradata: Vec<u8>,
    pub loaded_segments: Vec<Option<CachedVideoSegment>>,
    pub cached_audio: CachedAudioTrack,
    pub stop: Arc<AtomicBool>,
    pub user_cancellation: Option<Arc<AtomicBool>>,
}

pub(super) async fn run_pure_mux<F: FnMut(u32) -> bool + Send + 'static>(
    input: OwnedPureMuxInput,
    progress: Arc<MonotonicProgress<F>>,
) -> Result<(), CachedExportError> {
    tokio::task::spawn_blocking(move || {
        let _staged_output_guard = input.staged_output;
        pure_mux(
            PureMuxInput {
                encoder_output_path: &input.encoder_output_path,
                reserved_encoder_path: input.reserved_encoder_path.as_deref(),
                project_path: input.project_path.as_deref(),
                cache: &input.cache,
                plan: &input.plan,
                fps: input.fps,
                extradata: &input.extradata,
                loaded_segments: input.loaded_segments,
                cached_audio: Some(input.cached_audio),
                stop: input.stop,
                user_cancellation: input.user_cancellation,
            },
            &progress,
        )
    })
    .await
    .map_err(|e| CachedExportError::Fallback(e.to_string()))?
}
