use crate::{
    AudioFrame, AudioMuxer, Muxer, TaskPool, VideoFrame, VideoMuxer,
    output_pipeline::{
        HealthSender, PipelineHealthEvent, SharedHealthSender, emit_health,
        frame_pacing::{FramePacer, Paced},
        mjpeg::MjpegDecoder,
    },
    screen_capture,
};
use anyhow::{Context, anyhow};
use cap_enc_ffmpeg::aac::AACEncoder;
use cap_enc_ffmpeg::hardware_crash::{HardwareEncoderSession, hardware_encoder_disabled};
use cap_media_info::{AudioInfo, VideoInfo};
use cap_timestamp::Timestamp;
use futures::channel::oneshot;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    time::Duration,
};
use tracing::*;

const DEFAULT_MUXER_BUFFER_SIZE: usize = 240;

/// The direct Media Foundation encoder loads the same vendor transforms as
/// FFmpeg's `h264_mf`, so it shares that name for crash recovery.
const MEDIA_FOUNDATION_ENCODER: &str = "h264_mf";

fn get_muxer_buffer_size() -> usize {
    std::env::var("CAP_MUXER_BUFFER_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_MUXER_BUFFER_SIZE)
}

fn try_reference_video_frame(
    frame: &ffmpeg::frame::Video,
) -> Result<ffmpeg::frame::Video, ffmpeg::Error> {
    let mut reference = cap_media_info::try_empty_video_frame()?;
    let status = unsafe { ffmpeg::ffi::av_frame_ref(reference.as_mut_ptr(), frame.as_ptr()) };
    if status < 0 {
        return Err(status.into());
    }
    Ok(reference)
}

pub(super) fn reference_video_frame(frame: &ffmpeg::frame::Video) -> Option<ffmpeg::frame::Video> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static FAILURES: AtomicU64 = AtomicU64::new(0);
    try_reference_video_frame(frame)
        .inspect_err(|error| {
            let failures = FAILURES.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if failures.is_power_of_two() {
                warn!(%error, failures, "Failed to retain a video frame for replay");
            }
        })
        .ok()
}

struct FrameDropTracker {
    drops_in_window: u32,
    frames_in_window: u32,
    total_drops: u64,
    total_frames: u64,
    last_check: std::time::Instant,
    health_tx: Option<HealthSender>,
    source: &'static str,
}

impl FrameDropTracker {
    fn new(health_tx: Option<HealthSender>, source: &'static str) -> Self {
        Self {
            drops_in_window: 0,
            frames_in_window: 0,
            total_drops: 0,
            total_frames: 0,
            last_check: std::time::Instant::now(),
            health_tx,
            source,
        }
    }

    fn record_frame(&mut self) {
        self.frames_in_window += 1;
        self.total_frames += 1;
        self.check_drop_rate();
    }

    fn record_drop(&mut self) {
        self.drops_in_window += 1;
        self.total_drops += 1;
        self.check_drop_rate();
    }

    fn check_drop_rate(&mut self) {
        if self.last_check.elapsed() >= Duration::from_secs(5) {
            let total_in_window = self.frames_in_window + self.drops_in_window;
            if total_in_window > 0 {
                let drop_rate = 100.0 * self.drops_in_window as f64 / total_in_window as f64;
                if drop_rate > 5.0 {
                    warn!(
                        frames = self.frames_in_window,
                        drops = self.drops_in_window,
                        drop_rate_pct = format!("{:.1}%", drop_rate),
                        total_frames = self.total_frames,
                        total_drops = self.total_drops,
                        "Windows MP4 muxer frame drop rate exceeds 5% threshold"
                    );
                    if let Some(tx) = &self.health_tx {
                        emit_health(
                            tx,
                            PipelineHealthEvent::FrameDropRateHigh {
                                source: self.source.to_string(),
                                rate_pct: drop_rate,
                            },
                        );
                    }
                } else if self.drops_in_window > 0 {
                    debug!(
                        frames = self.frames_in_window,
                        drops = self.drops_in_window,
                        drop_rate_pct = format!("{:.1}%", drop_rate),
                        "Windows MP4 muxer frame stats"
                    );
                }
            }
            self.drops_in_window = 0;
            self.frames_in_window = 0;
            self.last_check = std::time::Instant::now();
        }
    }
}
use windows::{
    Foundation::TimeSpan,
    Graphics::SizeInt32,
    Win32::Graphics::{
        Direct3D11::ID3D11Device,
        Dxgi::Common::{
            DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_YUY2,
        },
    },
};

pub struct WindowsMuxer {
    video_tx: SyncSender<Option<(screen_capture::ScreenFrame, Duration)>>,
    output: Arc<Mutex<ffmpeg::format::context::Output>>,
    /// Set under the `output` lock before the trailer is written. The encoder
    /// thread can outlive `finish`, and FFmpeg crashes on a packet written
    /// after the trailer.
    ended: Arc<AtomicBool>,
    audio_encoder: Option<AACEncoder>,
    frame_drops: FrameDropTracker,
    health: SharedHealthSender,
}

pub struct WindowsMuxerConfig {
    pub pixel_format: DXGI_FORMAT,
    pub d3d_device: ID3D11Device,
    pub frame_rate: u32,
    pub bitrate_multiplier: f32,
    pub video_bitrate: Option<u32>,
    pub output_size: Option<SizeInt32>,
    pub encoder_preferences: crate::capture_pipeline::EncoderPreferences,
    pub fragmented: bool,
    pub frag_duration_us: i64,
}

impl Muxer for WindowsMuxer {
    type Config = WindowsMuxerConfig;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        tasks: &mut TaskPool,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let video_config =
            video_config.ok_or_else(|| anyhow!("invariant: video config expected"))?;
        let input_size = SizeInt32 {
            Width: video_config.width as i32,
            Height: video_config.height as i32,
        };
        let output_size = config.output_size.unwrap_or(input_size);
        let fragmented = config.fragmented;
        let frag_duration_us = config.frag_duration_us;
        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "Windows MP4 muxer encoder channel buffer size"
        );
        let (video_tx, video_rx) =
            sync_channel::<Option<(screen_capture::ScreenFrame, Duration)>>(buffer_size);

        let mut output = ffmpeg::format::output(&output_path)?;

        if fragmented {
            cap_mediafoundation_ffmpeg::set_fragmented_mp4_options(&mut output, frag_duration_us)?;
        }
        let audio_encoder = audio_config
            .map(|config| AACEncoder::init(config, &mut output))
            .transpose()?;

        let output = Arc::new(Mutex::new(output));
        let ended = Arc::new(AtomicBool::new(false));
        let health = SharedHealthSender::new();
        let (ready_tx, ready_rx) = oneshot::channel::<anyhow::Result<()>>();

        {
            let output = output.clone();
            let ended = ended.clone();
            let health = health.clone();
            let pause_flag = pause_flag.clone();

            tasks.spawn_thread("windows-encoder", move || {
                cap_mediafoundation_utils::thread_init();

                let encoder_preferences = &config.encoder_preferences;

                let encoder = (|| {
                    let fallback = |reason: Option<String>| {
                        use tracing::{info, warn};

                        encoder_preferences.force_software_only();
                        if let Some(reason) = reason.as_ref() {
                            warn!(%reason, "Media Foundation H264 unavailable; using FFmpeg");
                        } else {
                            info!("Using FFmpeg H264 encoder");
                        }

                        let fallback_width = if output_size.Width > 0 {
                            output_size.Width as u32
                        } else {
                            video_config.width
                        };
                        let fallback_height = if output_size.Height > 0 {
                            output_size.Height as u32
                        } else {
                            video_config.height
                        };

                        let mut output_guard = match output.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => {
                                return Err(anyhow!(
                                    "ScreenSoftwareEncoder: failed to lock output mutex: {}",
                                    poisoned
                                ));
                            }
                        };

                        cap_enc_ffmpeg::h264::H264Encoder::builder(video_config)
                            .with_bpp(cap_enc_ffmpeg::h264::H264EncoderBuilder::bpp_for_video_bitrate(
                                cap_enc_ffmpeg::h264::H264EncoderBuilder::QUALITY_BPP,
                                config.video_bitrate,
                                &video_config,
                                Some((fallback_width, fallback_height)),
                            ))
                            .with_output_size(fallback_width, fallback_height)
                            .and_then(|builder| builder.build(&mut output_guard))
                            .map(either::Right)
                            .map_err(|e| anyhow!("ScreenSoftwareEncoder/{e}"))
                    };

                    if encoder_preferences.should_force_software()
                        || matches!(
                            cap_frame_converter::detect_primary_gpu().map(|gpu| gpu.vendor),
                            Some(cap_frame_converter::GpuVendor::Amd)
                        )
                    {
                        return fallback(None);
                    }

                    if hardware_encoder_disabled(MEDIA_FOUNDATION_ENCODER) {
                        return fallback(Some(
                            "Media Foundation H264 disabled after it crashed Cap".to_string(),
                        ));
                    }

                    let session = HardwareEncoderSession::begin(MEDIA_FOUNDATION_ENCODER);
                    match cap_enc_mediafoundation::H264Encoder::new_with_scaled_output(
                        &config.d3d_device,
                        config.pixel_format,
                        input_size,
                        output_size,
                        config.frame_rate,
                        match config.video_bitrate {
                            Some(video_bitrate) => {
                                cap_enc_mediafoundation::video::bitrate_multiplier_for(
                                    output_size.Width.max(0) as u32,
                                    output_size.Height.max(0) as u32,
                                    config.frame_rate,
                                    video_bitrate,
                                )
                            }
                            None => config.bitrate_multiplier,
                        },
                    ) {
                        Ok(encoder) => {
                            if let Err(e) = encoder.validate() {
                                return fallback(Some(format!(
                                    "Hardware encoder validation failed: {e}"
                                )));
                            }

                            let width = match u32::try_from(output_size.Width) {
                                Ok(width) if width > 0 => width,
                                _ => {
                                    return fallback(Some(format!(
                                        "Invalid output width: {}",
                                        output_size.Width
                                    )));
                                }
                            };

                            let height = match u32::try_from(output_size.Height) {
                                Ok(height) if height > 0 => height,
                                _ => {
                                    return fallback(Some(format!(
                                        "Invalid output height: {}",
                                        output_size.Height
                                    )));
                                }
                            };

                            let muxer = {
                                let mut output_guard = match output.lock() {
                                    Ok(guard) => guard,
                                    Err(poisoned) => {
                                        return fallback(Some(format!(
                                            "Failed to lock output mutex: {poisoned}"
                                        )));
                                    }
                                };

                                cap_mediafoundation_ffmpeg::H264StreamMuxer::new(
                                    &mut output_guard,
                                    cap_mediafoundation_ffmpeg::MuxerConfig {
                                        width,
                                        height,
                                        fps: config.frame_rate,
                                        bitrate: encoder.bitrate(),
                                        fragmented,
                                        frag_duration_us,
                                    },
                                )
                            };

                            match muxer {
                                Ok(muxer) => Ok(either::Left((encoder, muxer, session))),
                                Err(err) => fallback(Some(err.to_string())),
                            }
                        }
                        Err(err) => fallback(Some(err.to_string())),
                    }
                })();

                let encoder = match encoder {
                    Ok(encoder) => {
                        if ready_tx.send(Ok(())).is_err() {
                            error!("Failed to send ready signal - receiver dropped");
                            return Ok(());
                        }
                        encoder
                    }
                    Err(e) => {
                        error!("Encoder setup failed: {:#}", e);
                        let _ = ready_tx.send(Err(anyhow!("{e}")));
                        return Err(anyhow!("{e}"));
                    }
                };

                fn normalize_timestamp(ts: Duration, first: &mut Option<Duration>) -> Duration {
                    match *first {
                        Some(first_ts) => ts.saturating_sub(first_ts),
                        None => {
                            *first = Some(ts);
                            Duration::ZERO
                        }
                    }
                }

                // Outlives the arm's encoder, so the encoder closes while it is
                // still reported live.
                let mut _media_foundation_session = None;
                match encoder {
                    either::Left((mut encoder, mut muxer, session)) => {
                        _media_foundation_session = Some(session);
                        trace!("Running native encoder with frame pacing");
                        let mut pacer = FramePacer::new(config.frame_rate);
                        let mut last_texture: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> = None;
                        let mut first_timestamp: Option<Duration> = None;
                        let mut frame_count: u64 = 0;
                        let mut frames_reused: u64 = 0;

                        let result = encoder.run(
                            Arc::new(AtomicBool::default()),
                            || loop {
                                let (texture, timestamp) = match pacer.next(&video_rx, &pause_flag) {
                                    Paced::Frame(frame, timestamp) => {
                                        let texture = frame.texture().clone();
                                        last_texture = Some(texture.clone());
                                        (texture, timestamp)
                                    }
                                    Paced::Repeat(timestamp) => {
                                        let Some(texture) = &last_texture else {
                                            continue;
                                        };
                                        frames_reused += 1;
                                        if frames_reused.is_multiple_of(30) {
                                            debug!(
                                                frames_reused = frames_reused,
                                                frame_count = frame_count,
                                                "Frame pacing: reusing frames due to slow capture"
                                            );
                                        }
                                        (texture.clone(), timestamp)
                                    }
                                    Paced::End => {
                                        trace!("End of stream signal received");
                                        return Ok(None);
                                    }
                                };
                                let normalized_ts = normalize_timestamp(timestamp, &mut first_timestamp);
                                frame_count += 1;
                                return Ok(Some((texture, duration_to_timespan(normalized_ts))));
                            },
                            |output_sample| {
                                let Ok(mut output) = output.lock() else {
                                    tracing::error!("Failed to lock output mutex - poisoned");
                                    return Ok(());
                                };

                                if !ended.load(Ordering::Acquire)
                                    && let Err(e) = muxer.write_sample(&output_sample, &mut output)
                                {
                                    tracing::error!("WriteSample failed: {e}");
                                }

                                Ok(())
                            },
                        );

                        match result {
                            Ok(health_status) => {
                                debug!(
                                    "Hardware encoder completed: {} frames encoded",
                                    health_status.total_frames_encoded
                                );
                                Ok(())
                            }
                            Err(e) => {
                                if e.should_fallback() {
                                    error!(
                                        "Hardware encoder failed with recoverable error, marking for software fallback: {}",
                                        e
                                    );
                                    encoder_preferences.force_software_only();
                                }
                                Err(anyhow!("Hardware encoder error: {}", e))
                            }
                        }
                    }
                    either::Right(mut encoder) => {
                        trace!("Running FFmpeg encoder with frame pacing");
                        let mut pacer = FramePacer::new(config.frame_rate);
                        let mut last_ffmpeg_frame: Option<ffmpeg::frame::Video> = None;
                        let mut first_timestamp: Option<Duration> = None;

                        loop {
                            let (ffmpeg_frame, ts) = match pacer.next(&video_rx, &pause_flag) {
                                Paced::Frame(frame, timestamp) => match frame.as_ffmpeg() {
                                    Ok(f) => {
                                        last_ffmpeg_frame = reference_video_frame(&f);
                                        (Some(f), timestamp)
                                    }
                                    Err(e) => {
                                        warn!("Failed to convert frame: {e:?}");
                                        (
                                            last_ffmpeg_frame.as_ref().and_then(reference_video_frame),
                                            timestamp,
                                        )
                                    }
                                },
                                Paced::Repeat(timestamp) => (
                                    last_ffmpeg_frame.as_ref().and_then(reference_video_frame),
                                    timestamp,
                                ),
                                Paced::End => break,
                            };

                            let Some(ffmpeg_frame) = ffmpeg_frame else {
                                continue;
                            };

                            let normalized_ts = normalize_timestamp(ts, &mut first_timestamp);

                            let Ok(mut output) = output.lock() else {
                                continue;
                            };
                            if ended.load(Ordering::Acquire) {
                                return Ok(());
                            }

                            encoder
                                .queue_frame(ffmpeg_frame, normalized_ts, &mut output)
                                .context("queue_frame")?;
                        }

                        write_last_frames(&mut encoder, &output, &ended, &health);

                        Ok(())
                    }
                }
            });
        }

        ready_rx
            .await
            .map_err(|_| anyhow!("Encoder thread ended unexpectedly"))??;

        output
            .lock()
            .map_err(|_| anyhow!("Output mutex poisoned during header write"))?
            .write_header()?;

        Ok(Self {
            video_tx,
            output,
            ended,
            audio_encoder,
            frame_drops: FrameDropTracker::new(None, "muxer:windows-mp4"),
            health,
        })
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health.set(tx.clone());
        self.frame_drops.health_tx = Some(tx);
    }

    fn stop(&mut self) {
        let _ = self.video_tx.send(None);
    }

    fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
        let mut output = self
            .output
            .lock()
            .map_err(|_| anyhow!("Failed to lock output"))?;
        let audio_result = self
            .audio_encoder
            .as_mut()
            .map(|enc| enc.flush(&mut output))
            .unwrap_or(Ok(()));

        self.ended.store(true, Ordering::Release);
        output.write_trailer()?;

        Ok(audio_result.map_err(Into::into))
    }
}

fn write_last_frames(
    encoder: &mut cap_enc_ffmpeg::h264::H264Encoder,
    output: &Mutex<ffmpeg::format::context::Output>,
    ended: &AtomicBool,
    health: &SharedHealthSender,
) {
    if let Ok(mut output) = output.lock()
        && !ended.load(Ordering::Acquire)
        && let Err(error) = encoder.flush(&mut output)
    {
        let encoder = encoder.codec_name();
        warn!(%encoder, %error, "Frames the encoder held at stop were lost");
        health.emit(PipelineHealthEvent::EncoderTailLost { encoder });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn software_camera(path: &std::path::Path) -> (WindowsCameraMuxer, TaskPool) {
        cap_mediafoundation_utils::thread_init();
        ffmpeg::init().unwrap();
        let encoder_preferences = crate::capture_pipeline::EncoderPreferences::new();
        encoder_preferences.force_software_only();
        let mut tasks = TaskPool::default();
        let muxer = WindowsCameraMuxer::setup(
            WindowsCameraMuxerConfig {
                encoder_preferences,
                ..Default::default()
            },
            path.to_owned(),
            Some(VideoInfo::from_raw(
                cap_media_info::RawVideoFormat::Nv12,
                320,
                240,
                30,
            )),
            None,
            Arc::new(AtomicBool::new(true)),
            &mut tasks,
        )
        .await
        .unwrap();
        (muxer, tasks)
    }

    fn send_frames(muxer: &mut WindowsCameraMuxer, indices: std::ops::Range<u32>) {
        use windows::Win32::Media::MediaFoundation::MFCreateMemoryBuffer;

        const LENGTH: u32 = 320 * 240 * 3 / 2;
        for index in indices {
            let buffer = unsafe {
                let buffer = MFCreateMemoryBuffer(LENGTH).unwrap();
                let mut data = std::ptr::null_mut();
                buffer.Lock(&mut data, None, None).unwrap();
                std::slice::from_raw_parts_mut(data, LENGTH as usize).fill(60 + index as u8);
                buffer.Unlock().unwrap();
                buffer.SetCurrentLength(LENGTH).unwrap();
                buffer
            };
            let frame = NativeCameraFrame {
                buffer: Arc::new(Mutex::new(buffer)),
                pixel_format: cap_camera_windows::PixelFormat::NV12,
                width: 320,
                height: 240,
                is_bottom_up: false,
                timestamp: Timestamp::Instant(std::time::Instant::now()),
            };
            let time = Duration::from_micros(u64::from(index) * 1_000_000 / 30);
            muxer.send_video_frame(frame, time).unwrap();
        }
    }

    #[tokio::test]
    async fn software_encoder_writes_every_frame() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("camera.mp4");
        let (mut muxer, tasks) = software_camera(&path).await;
        send_frames(&mut muxer, 0..45);
        muxer.stop();
        tasks.join().await.unwrap();
        muxer.finish(Duration::ZERO).unwrap().unwrap();

        let mut input = ffmpeg::format::input(&path).unwrap();
        assert_eq!(input.packets().count(), 45);
    }

    #[tokio::test]
    async fn late_encoder_writes_nothing_after_the_trailer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("camera.mp4");
        let (mut muxer, tasks) = software_camera(&path).await;
        send_frames(&mut muxer, 0..45);
        tokio::time::sleep(Duration::from_millis(500)).await;
        muxer.finish(Duration::ZERO).unwrap().unwrap();
        let length = std::fs::metadata(&path).unwrap().len();
        send_frames(&mut muxer, 45..120);
        muxer.stop();
        tasks.join().await.unwrap();

        assert_eq!(std::fs::metadata(&path).unwrap().len(), length);
        ffmpeg::format::input(&path).unwrap();
    }

    #[test]
    fn missing_video_planes_cannot_be_retained_for_replay() {
        let empty = ffmpeg::frame::Video::empty();
        assert!(super::try_reference_video_frame(&empty).is_err());
        assert!(reference_video_frame(&empty).is_none());
    }

    #[test]
    fn retained_software_frame_shares_pixels_and_survives_original() {
        let mut original = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 16, 12);
        original.set_pts(Some(417));
        original.data_mut(0)[..4].copy_from_slice(&[11, 22, 33, 44]);

        let retained = reference_video_frame(&original).unwrap();

        assert_eq!(retained.data(0).as_ptr(), original.data(0).as_ptr());
        assert_eq!(retained.format(), original.format());
        assert_eq!(retained.width(), original.width());
        assert_eq!(retained.height(), original.height());
        assert_eq!(retained.pts(), Some(417));
        let buffer = unsafe { (*original.as_ptr()).buf[0] };
        assert_eq!(unsafe { ffmpeg::ffi::av_buffer_get_ref_count(buffer) }, 2);

        drop(original);

        assert_eq!(&retained.data(0)[..4], &[11, 22, 33, 44]);
        let retained_buffer = unsafe { (*retained.as_ptr()).buf[0] };
        assert_eq!(
            unsafe { ffmpeg::ffi::av_buffer_get_ref_count(retained_buffer) },
            1
        );
    }

    #[test]
    fn repeated_static_software_frames_reuse_retained_pixels() {
        let original = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 16, 12);
        let retained = reference_video_frame(&original).unwrap();
        let pointer = retained.data(0).as_ptr();
        let buffer = unsafe { (*retained.as_ptr()).buf[0] };

        for _ in 0..8 {
            let replay = reference_video_frame(&retained).unwrap();
            assert_eq!(replay.data(0).as_ptr(), pointer);
            assert_eq!(unsafe { ffmpeg::ffi::av_buffer_get_ref_count(buffer) }, 3);
            drop(replay);
            assert_eq!(unsafe { ffmpeg::ffi::av_buffer_get_ref_count(buffer) }, 2);
        }
    }

    #[test]
    fn nv12_zero_copy_respects_alignment_padding_orientation_and_ref_lifetime() {
        use cap_mediafoundation_utils::IMFMediaBufferExt;
        use windows::Win32::Media::MediaFoundation::MFCreateMemoryBuffer;

        let make_frame = |width: u32, height: u32, extra_max: usize, is_bottom_up: bool| {
            let len = (width * height * 3 / 2) as usize;
            let bytes: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let buf = unsafe { MFCreateMemoryBuffer((len + extra_max) as u32) }.unwrap();
            {
                let mut lock = buf.lock_for_write().unwrap();
                lock[..len].copy_from_slice(&bytes);
            }
            unsafe { buf.SetCurrentLength(len as u32) }.unwrap();
            let frame = super::NativeCameraFrame::from_mf_buffer(
                buf,
                cap_camera_windows::PixelFormat::NV12,
                width,
                height,
                is_bottom_up,
                cap_timestamp::Timestamp::Instant(std::time::Instant::now()),
            );
            (frame, bytes)
        };

        let (aligned, expected) = make_frame(64, 64, 0, false);
        assert!(super::try_wrap_nv12_zero_copy(&aligned, true).is_none());
        let wrapped = super::try_wrap_nv12_zero_copy(&aligned, false).expect("aligned NV12 wraps");
        assert_eq!(wrapped.format(), ffmpeg::format::Pixel::NV12);
        assert_eq!(wrapped.stride(0), 64);
        assert_eq!(wrapped.stride(1), 64);
        assert!(super::try_wrap_nv12_zero_copy(&aligned, false).is_none());
        let replay = reference_video_frame(&wrapped).expect("av_frame_ref succeeds");
        drop(wrapped);
        assert!(super::try_wrap_nv12_zero_copy(&aligned, false).is_none());
        assert_eq!(&replay.data(0)[..64 * 64], &expected[..64 * 64]);
        assert_eq!(
            &replay.data(1)[..64 * 32],
            &expected[64 * 64..64 * 64 + 64 * 32]
        );
        let mut paused = replay;
        assert!(super::detach_video_frame_for_pause(&mut paused));
        assert_eq!(&paused.data(0)[..64 * 64], &expected[..64 * 64]);
        assert_eq!(
            &paused.data(1)[..64 * 32],
            &expected[64 * 64..64 * 64 + 64 * 32]
        );
        // After detaching, the COM buffer lock is released so it can be wrapped again.
        let rewrapped = super::try_wrap_nv12_zero_copy(&aligned, false)
            .expect("detached frame must release COM buffer lock");
        drop(rewrapped);
        drop(paused);

        let (unaligned_no_pad, _) = make_frame(34, 32, 0, false);
        assert!(super::try_wrap_nv12_zero_copy(&unaligned_no_pad, false).is_none());

        let (unaligned_padded, _) = make_frame(
            34,
            32,
            ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize,
            false,
        );
        assert!(super::try_wrap_nv12_zero_copy(&unaligned_padded, false).is_some());
        assert!(super::try_wrap_nv12_zero_copy(&unaligned_padded, true).is_some());

        let (bottom_up, _) = make_frame(64, 64, 0, true);
        assert!(super::try_wrap_nv12_zero_copy(&bottom_up, false).is_none());

        let (odd_width, _) = make_frame(63, 64, 0, false);
        assert!(super::try_wrap_nv12_zero_copy(&odd_width, false).is_none());

        let (shared, _) = make_frame(64, 64, 0, false);
        let _shared_clone = shared.clone();
        assert!(super::try_wrap_nv12_zero_copy(&shared, false).is_none());
    }
}

impl VideoMuxer for WindowsMuxer {
    type VideoFrame = screen_capture::VideoFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        match self.video_tx.try_send(Some((frame.frame, timestamp))) {
            Ok(()) => {
                self.frame_drops.record_frame();
            }
            Err(TrySendError::Full(_)) => {
                self.frame_drops.record_drop();
            }
            Err(TrySendError::Disconnected(_)) => {
                trace!("Windows MP4 encoder channel disconnected");
            }
        }

        Ok(())
    }
}

impl AudioMuxer for WindowsMuxer {
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()> {
        if let Some(encoder) = self.audio_encoder.as_mut()
            && let Ok(mut output) = self.output.lock()
            && !self.ended.load(Ordering::Acquire)
        {
            encoder.send_frame(frame.inner, timestamp, &mut output)?;
        }

        Ok(())
    }
}

fn duration_to_timespan(duration: Duration) -> TimeSpan {
    const TICKS_PER_SEC: u64 = 10_000_000;
    const NANOS_PER_TICK: u32 = 100;

    let secs_ticks = duration.as_secs().saturating_mul(TICKS_PER_SEC);
    let nanos_ticks = (duration.subsec_nanos() / NANOS_PER_TICK) as u64;
    let total_ticks = secs_ticks.saturating_add(nanos_ticks);
    let clamped = total_ticks.min(i64::MAX as u64);

    TimeSpan {
        Duration: clamped as i64,
    }
}

#[derive(Clone)]
pub struct NativeCameraFrame {
    pub buffer:
        std::sync::Arc<std::sync::Mutex<windows::Win32::Media::MediaFoundation::IMFMediaBuffer>>,
    pub pixel_format: cap_camera_windows::PixelFormat,
    pub width: u32,
    pub height: u32,
    pub is_bottom_up: bool,
    pub timestamp: Timestamp,
}

unsafe impl Send for NativeCameraFrame {}
unsafe impl Sync for NativeCameraFrame {}

impl VideoFrame for NativeCameraFrame {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

impl NativeCameraFrame {
    pub(crate) fn from_mf_buffer(
        buffer: windows::Win32::Media::MediaFoundation::IMFMediaBuffer,
        pixel_format: cap_camera_windows::PixelFormat,
        width: u32,
        height: u32,
        is_bottom_up: bool,
        timestamp: Timestamp,
    ) -> Self {
        #[allow(clippy::arc_with_non_send_sync)]
        let buffer = Arc::new(Mutex::new(buffer));
        Self {
            buffer,
            pixel_format,
            width,
            height,
            is_bottom_up,
            timestamp,
        }
    }

    pub fn dxgi_format(&self) -> DXGI_FORMAT {
        match self.pixel_format {
            cap_camera_windows::PixelFormat::NV12 => DXGI_FORMAT_NV12,
            cap_camera_windows::PixelFormat::YUYV422 | cap_camera_windows::PixelFormat::UYVY422 => {
                DXGI_FORMAT_YUY2
            }
            cap_camera_windows::PixelFormat::ARGB | cap_camera_windows::PixelFormat::RGB32 => {
                DXGI_FORMAT_B8G8R8A8_UNORM
            }
            cap_camera_windows::PixelFormat::RGB24 => DXGI_FORMAT_R8G8B8A8_UNORM,
            _ => DXGI_FORMAT_NV12,
        }
    }
}

pub struct WindowsCameraMuxer {
    video_tx: SyncSender<Option<(NativeCameraFrame, Duration)>>,
    output: Arc<Mutex<ffmpeg::format::context::Output>>,
    ended: Arc<AtomicBool>,
    audio_encoder: Option<AACEncoder>,
    frame_drops: FrameDropTracker,
    health: SharedHealthSender,
}

pub struct WindowsCameraMuxerConfig {
    pub output_height: Option<u32>,
    pub fragmented: bool,
    pub frag_duration_us: i64,
    pub encoder_preferences: crate::capture_pipeline::EncoderPreferences,
    pub expected_pixel_format: Option<ffmpeg::format::Pixel>,
}

impl Default for WindowsCameraMuxerConfig {
    fn default() -> Self {
        Self {
            output_height: None,
            fragmented: false,
            frag_duration_us: 2_000_000,
            encoder_preferences: crate::capture_pipeline::EncoderPreferences::new(),
            expected_pixel_format: None,
        }
    }
}

fn ffmpeg_pixel_to_dxgi(pixel: ffmpeg::format::Pixel) -> DXGI_FORMAT {
    match pixel {
        ffmpeg::format::Pixel::NV12 => DXGI_FORMAT_NV12,
        ffmpeg::format::Pixel::YUYV422 | ffmpeg::format::Pixel::UYVY422 => DXGI_FORMAT_YUY2,
        ffmpeg::format::Pixel::BGRA | ffmpeg::format::Pixel::RGBA => DXGI_FORMAT_B8G8R8A8_UNORM,
        ffmpeg::format::Pixel::BGR24 | ffmpeg::format::Pixel::RGB24 => DXGI_FORMAT_R8G8B8A8_UNORM,
        _ => DXGI_FORMAT_NV12,
    }
}

impl Muxer for WindowsCameraMuxer {
    type Config = WindowsCameraMuxerConfig;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        tasks: &mut TaskPool,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let video_config =
            video_config.ok_or_else(|| anyhow!("invariant: video config expected"))?;

        let input_size = SizeInt32 {
            Width: video_config.width as i32,
            Height: video_config.height as i32,
        };

        let output_height = config.output_height.unwrap_or(video_config.height);
        let output_width = (video_config.width * output_height) / video_config.height;
        let output_width = output_width & !1;
        let output_height = output_height & !1;

        let output_size = SizeInt32 {
            Width: output_width as i32,
            Height: output_height as i32,
        };

        let frame_rate = video_config.fps();
        let bitrate_multiplier = 0.2;
        let fragmented = config.fragmented;
        let frag_duration_us = config.frag_duration_us;

        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "Windows MP4 camera muxer encoder channel buffer size"
        );
        let (video_tx, video_rx) =
            sync_channel::<Option<(NativeCameraFrame, Duration)>>(buffer_size);

        let mut output = ffmpeg::format::output(&output_path)?;

        if fragmented {
            cap_mediafoundation_ffmpeg::set_fragmented_mp4_options(&mut output, frag_duration_us)?;
        }

        let audio_encoder = audio_config
            .map(|config| AACEncoder::init(config, &mut output))
            .transpose()?;

        let output = Arc::new(Mutex::new(output));
        let ended = Arc::new(AtomicBool::new(false));
        let health = SharedHealthSender::new();
        let (ready_tx, ready_rx) = oneshot::channel::<anyhow::Result<()>>();

        let expected_input_format = config
            .expected_pixel_format
            .map(ffmpeg_pixel_to_dxgi)
            .unwrap_or_else(|| ffmpeg_pixel_to_dxgi(video_config.pixel_format));

        {
            let output = output.clone();
            let ended = ended.clone();
            let health = health.clone();
            let pause_flag = pause_flag.clone();
            let encoder_preferences = config.encoder_preferences;

            tasks.spawn_thread("windows-camera-encoder", move || {
                cap_mediafoundation_utils::thread_init();

                let d3d_device = match crate::capture_pipeline::create_d3d_device() {
                    Ok(device) => device,
                    Err(e) => {
                        let _ = ready_tx.send(Err(anyhow!("Failed to create D3D device: {e}")));
                        return Err(anyhow!("Failed to create D3D device: {e}"));
                    }
                };

                let input_format = expected_input_format;

                let encoder = (|| {
                    let fallback = |reason: Option<String>| {
                        encoder_preferences.force_software_only();
                        if let Some(reason) = reason.as_ref() {
                            warn!(%reason, "Media Foundation camera H264 unavailable; using FFmpeg");
                        } else {
                            info!("Using FFmpeg H264 encoder for camera");
                        }

                        let mut output_guard = match output.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => {
                                return Err(anyhow!(
                                    "CameraSoftwareEncoder: failed to lock output mutex: {}",
                                    poisoned
                                ));
                            }
                        };

                        cap_enc_ffmpeg::h264::H264Encoder::builder(video_config)
                            .with_output_size(output_width, output_height)
                            .and_then(|builder| builder.build(&mut output_guard))
                            .map(either::Right)
                            .map_err(|e| anyhow!("CameraSoftwareEncoder/{e}"))
                    };

                    if encoder_preferences.should_force_software()
                        || matches!(
                            cap_frame_converter::detect_primary_gpu().map(|gpu| gpu.vendor),
                            Some(cap_frame_converter::GpuVendor::Amd)
                        )
                    {
                        return fallback(None);
                    }

                    if hardware_encoder_disabled(MEDIA_FOUNDATION_ENCODER) {
                        return fallback(Some(
                            "Media Foundation H264 disabled after it crashed Cap".to_string(),
                        ));
                    }

                    let session = HardwareEncoderSession::begin(MEDIA_FOUNDATION_ENCODER);
                    match cap_enc_mediafoundation::H264Encoder::new_with_scaled_output(
                        &d3d_device,
                        input_format,
                        input_size,
                        output_size,
                        frame_rate,
                        bitrate_multiplier,
                    ) {
                        Ok(encoder) => {
                            if let Err(e) = encoder.validate() {
                                return fallback(Some(format!(
                                    "Camera hardware encoder validation failed: {e}"
                                )));
                            }

                            let muxer = {
                                let mut output_guard = match output.lock() {
                                    Ok(guard) => guard,
                                    Err(poisoned) => {
                                        return fallback(Some(format!(
                                            "Failed to lock output mutex: {poisoned}"
                                        )));
                                    }
                                };

                                cap_mediafoundation_ffmpeg::H264StreamMuxer::new(
                                    &mut output_guard,
                                    cap_mediafoundation_ffmpeg::MuxerConfig {
                                        width: output_width,
                                        height: output_height,
                                        fps: frame_rate,
                                        bitrate: encoder.bitrate(),
                                        fragmented,
                                        frag_duration_us,
                                    },
                                )
                            };

                            match muxer {
                                Ok(muxer) => Ok(either::Left((encoder, muxer, session))),
                                Err(err) => fallback(Some(err.to_string())),
                            }
                        }
                        Err(err) => fallback(Some(err.to_string())),
                    }
                })();

                let encoder = match encoder {
                    Ok(encoder) => {
                        if ready_tx.send(Ok(())).is_err() {
                            error!("Failed to send ready signal - receiver dropped");
                            return Ok(());
                        }
                        encoder
                    }
                    Err(e) => {
                        error!("Camera encoder setup failed: {:#}", e);
                        let _ = ready_tx.send(Err(anyhow!("{e}")));
                        return Err(anyhow!("{e}"));
                    }
                };

                fn normalize_camera_timestamp(ts: Duration, first: &mut Option<Duration>) -> Duration {
                    match *first {
                        Some(first_ts) => ts.saturating_sub(first_ts),
                        None => {
                            *first = Some(ts);
                            Duration::ZERO
                        }
                    }
                }

                // Outlives the arm's encoder, so the encoder closes while it is
                // still reported live.
                let mut _media_foundation_session = None;
                match encoder {
                    either::Left((mut encoder, mut muxer, session)) => {
                        _media_foundation_session = Some(session);
                        info!(
                            "Windows camera encoder started (hardware) with frame pacing: {:?} {}x{} -> NV12 {}x{} @ {}fps",
                            input_format,
                            input_size.Width,
                            input_size.Height,
                            output_size.Width,
                            output_size.Height,
                            frame_rate
                        );

                        let mut pacer = FramePacer::new(frame_rate);
                        let mut last_frame: Option<NativeCameraFrame> = None;
                        let mut first_timestamp: Option<Duration> = None;
                        let mut frame_count = 0u64;
                        let mut camera_buffers = CameraBuffers::new();

                        let result = encoder.run(
                            Arc::new(AtomicBool::default()),
                            || loop {
                                let timestamp = match pacer.next(&video_rx, &pause_flag) {
                                    Paced::Frame(frame, timestamp) => {
                                        last_frame = Some(frame);
                                        timestamp
                                    }
                                    Paced::Repeat(timestamp) => timestamp,
                                    Paced::End => {
                                        trace!("End of camera stream signal received");
                                        return Ok(None);
                                    }
                                };
                                let Some(frame) = &last_frame else {
                                    continue;
                                };
                                let normalized_ts =
                                    normalize_camera_timestamp(timestamp, &mut first_timestamp);
                                frame_count += 1;
                                if frame_count.is_multiple_of(30) {
                                    debug!("Windows camera encoder: processed {} frames", frame_count);
                                }
                                let texture =
                                    upload_mf_buffer_to_texture(&d3d_device, frame, &mut camera_buffers)?;
                                return Ok(Some((texture, duration_to_timespan(normalized_ts))));
                            },
                            |output_sample| {
                                let mut output = match output.lock() {
                                    Ok(o) => o,
                                    Err(_) => {
                                        tracing::error!("Camera output mutex poisoned during write");
                                        return Err(windows::core::Error::new(
                                            windows::core::HRESULT(-1),
                                            "Camera output mutex poisoned"
                                        ));
                                    }
                                };
                                if !ended.load(Ordering::Acquire)
                                    && let Err(e) = muxer.write_sample(&output_sample, &mut output)
                                {
                                    tracing::error!("Camera WriteSample failed: {e}");
                                }
                                Ok(())
                            },
                        );

                        match result {
                            Ok(health_status) => {
                                info!(
                                    "Windows camera encoder finished (hardware): {} frames encoded",
                                    health_status.total_frames_encoded
                                );
                            }
                            Err(e) => {
                                if e.should_fallback() {
                                    error!(
                                        "Camera hardware encoder failed with recoverable error, marking for software fallback: {}",
                                        e
                                    );
                                    encoder_preferences.force_software_only();
                                }
                                return Err(anyhow!("Camera hardware encoder error: {}", e));
                            }
                        }

                        Ok(())
                    }
                    either::Right(mut encoder) => {
                        info!(
                            "Windows camera encoder started (FFmpeg) with frame pacing: {}x{} -> {}x{} @ {}fps",
                            video_config.width,
                            video_config.height,
                            output_width,
                            output_height,
                            frame_rate
                        );

                        let mut pacer = FramePacer::new(frame_rate);
                        let mut last_frame: Option<NativeCameraFrame> = None;
                        let mut first_timestamp: Option<Duration> = None;
                        let mut frame_count = 0u64;
                        let mut mjpeg_decoder = MjpegDecoder::default();

                        loop {
                            let ts = match pacer.next(&video_rx, &pause_flag) {
                                Paced::Frame(frame, timestamp) => {
                                    last_frame = Some(frame);
                                    timestamp
                                }
                                Paced::Repeat(timestamp) => timestamp,
                                Paced::End => break,
                            };
                            let Some(frame) = last_frame.clone() else {
                                continue;
                            };

                            let normalized_ts = normalize_camera_timestamp(ts, &mut first_timestamp);

                            let ffmpeg_frame = match camera_frame_to_ffmpeg(&frame, &mut mjpeg_decoder) {
                                Ok(f) => f,
                                Err(e) => {
                                    error!("Failed to convert camera frame: {e}");
                                    continue;
                                }
                            };

                            let Ok(mut output_guard) = output.lock() else {
                                continue;
                            };
                            if ended.load(Ordering::Acquire) {
                                return Ok(());
                            }

                            if let Err(e) = encoder
                                .queue_frame(ffmpeg_frame, normalized_ts, &mut output_guard)
                                .context("queue camera frame")
                            {
                                error!("Failed to queue camera frame: {e}");
                                continue;
                            }

                            frame_count += 1;
                            if frame_count.is_multiple_of(30) {
                                debug!(
                                    "Windows camera encoder (FFmpeg): processed {} frames",
                                    frame_count
                                );
                            }
                        }

                        info!(
                            "Windows camera encoder finished (FFmpeg): {} frames encoded",
                            frame_count
                        );
                        write_last_frames(&mut encoder, &output, &ended, &health);

                        Ok(())
                    }
                }
            });
        }

        ready_rx
            .await
            .map_err(|_| anyhow!("Camera encoder thread ended unexpectedly"))??;

        output
            .lock()
            .map_err(|_| anyhow!("Camera output mutex poisoned during header write"))?
            .write_header()?;

        Ok(Self {
            video_tx,
            output,
            ended,
            audio_encoder,
            frame_drops: FrameDropTracker::new(None, "muxer:windows-mp4-camera"),
            health,
        })
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health.set(tx.clone());
        self.frame_drops.health_tx = Some(tx);
    }

    fn stop(&mut self) {
        let _ = self.video_tx.send(None);
    }

    fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
        let mut output = self
            .output
            .lock()
            .map_err(|_| anyhow!("Failed to lock output"))?;
        let audio_result = self
            .audio_encoder
            .as_mut()
            .map(|enc| enc.flush(&mut output))
            .unwrap_or(Ok(()));

        self.ended.store(true, Ordering::Release);
        output.write_trailer()?;

        Ok(audio_result.map_err(Into::into))
    }
}

impl VideoMuxer for WindowsCameraMuxer {
    type VideoFrame = NativeCameraFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        match self.video_tx.try_send(Some((frame, timestamp))) {
            Ok(()) => {
                self.frame_drops.record_frame();
            }
            Err(TrySendError::Full(_)) => {
                self.frame_drops.record_drop();
            }
            Err(TrySendError::Disconnected(_)) => {
                trace!("Windows MP4 camera encoder channel disconnected");
            }
        }

        Ok(())
    }
}

impl AudioMuxer for WindowsCameraMuxer {
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()> {
        if let Some(encoder) = self.audio_encoder.as_mut()
            && let Ok(mut output) = self.output.lock()
            && !self.ended.load(Ordering::Acquire)
        {
            encoder.send_frame(frame.inner, timestamp, &mut output)?;
        }

        Ok(())
    }
}

pub struct CameraBuffers {
    uyvy_buffer: Vec<u8>,
    flip_buffer: Vec<u8>,
}

impl CameraBuffers {
    pub fn new() -> Self {
        Self {
            uyvy_buffer: Vec::new(),
            flip_buffer: Vec::new(),
        }
    }

    fn ensure_uyvy_capacity(&mut self, size: usize) -> &mut [u8] {
        if self.uyvy_buffer.len() < size {
            self.uyvy_buffer.resize(size, 0);
        }
        &mut self.uyvy_buffer[..size]
    }

    fn ensure_flip_capacity(&mut self, size: usize) -> &mut [u8] {
        if self.flip_buffer.len() < size {
            self.flip_buffer.resize(size, 0);
        }
        &mut self.flip_buffer[..size]
    }
}

impl Default for CameraBuffers {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct CameraBufferLayout {
    primary_stride: usize,
    secondary_stride: usize,
}

fn infer_camera_buffer_layout(
    pixel_format: cap_camera_windows::PixelFormat,
    width: usize,
    height: usize,
    data_len: usize,
) -> Option<CameraBufferLayout> {
    use cap_camera_windows::PixelFormat;

    if width == 0 || height == 0 || data_len == 0 {
        return None;
    }

    let total_rows = match pixel_format {
        PixelFormat::NV12
        | PixelFormat::NV21
        | PixelFormat::YUV420P
        | PixelFormat::YV12
        | PixelFormat::P010 => height + (height / 2),
        PixelFormat::YUYV422
        | PixelFormat::UYVY422
        | PixelFormat::GRAY16
        | PixelFormat::RGB565
        | PixelFormat::ARGB
        | PixelFormat::RGB32
        | PixelFormat::RGB24
        | PixelFormat::BGR24
        | PixelFormat::GRAY8 => height,
        PixelFormat::MJPEG | PixelFormat::H264 => return None,
    };

    if total_rows == 0 || !data_len.is_multiple_of(total_rows) {
        return None;
    }

    let primary_stride = data_len / total_rows;

    match pixel_format {
        PixelFormat::NV12 | PixelFormat::NV21 => {
            if primary_stride < width {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride: primary_stride,
            })
        }
        PixelFormat::YUV420P | PixelFormat::YV12 => {
            if primary_stride < width || !primary_stride.is_multiple_of(2) {
                return None;
            }
            let secondary_stride = primary_stride / 2;
            if secondary_stride < width / 2 {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride,
            })
        }
        PixelFormat::P010 => {
            if primary_stride < width * 2 {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride: primary_stride,
            })
        }
        PixelFormat::YUYV422 | PixelFormat::UYVY422 | PixelFormat::GRAY16 | PixelFormat::RGB565 => {
            if primary_stride < width * 2 {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride: primary_stride,
            })
        }
        PixelFormat::ARGB | PixelFormat::RGB32 => {
            if primary_stride < width * 4 {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride: primary_stride,
            })
        }
        PixelFormat::RGB24 | PixelFormat::BGR24 => {
            if primary_stride < width * 3 {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride: primary_stride,
            })
        }
        PixelFormat::GRAY8 => {
            if primary_stride < width {
                return None;
            }
            Some(CameraBufferLayout {
                primary_stride,
                secondary_stride: primary_stride,
            })
        }
        PixelFormat::MJPEG | PixelFormat::H264 => None,
    }
}

fn compact_primary_stride(pixel_format: cap_camera_windows::PixelFormat, width: usize) -> usize {
    use cap_camera_windows::PixelFormat;

    match pixel_format {
        PixelFormat::NV12 | PixelFormat::NV21 | PixelFormat::YUV420P | PixelFormat::YV12 => width,
        PixelFormat::P010 => width * 2,
        PixelFormat::YUYV422 | PixelFormat::UYVY422 | PixelFormat::GRAY16 | PixelFormat::RGB565 => {
            width * 2
        }
        PixelFormat::ARGB | PixelFormat::RGB32 => width * 4,
        PixelFormat::RGB24 | PixelFormat::BGR24 => width * 3,
        PixelFormat::GRAY8 => width,
        PixelFormat::MJPEG | PixelFormat::H264 => 0,
    }
}

fn convert_uyvy_row_to_yuyv_into(src: &[u8], dst: &mut [u8]) {
    let src_len = src.len().min(dst.len());

    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("ssse3") {
            unsafe {
                convert_uyvy_to_yuyv_ssse3(src, dst, src_len);
            }
            return;
        }
    }

    convert_uyvy_to_yuyv_scalar(src, dst, src_len);
}

fn convert_uyvy_to_yuyv_into(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    src_stride: usize,
    flip: bool,
) {
    let row_bytes = (width * 2) as usize;
    let height = height as usize;

    for row in 0..height {
        let src_row = if flip { height - 1 - row } else { row };
        let src_start = src_row.saturating_mul(src_stride);
        let dst_start = row.saturating_mul(row_bytes);
        let src_end = src_start.saturating_add(row_bytes).min(src.len());
        let dst_end = dst_start.saturating_add(row_bytes).min(dst.len());

        if src_end <= src_start || dst_end <= dst_start || dst_end - dst_start < row_bytes {
            continue;
        }

        convert_uyvy_row_to_yuyv_into(&src[src_start..src_end], &mut dst[dst_start..dst_end]);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn convert_uyvy_to_yuyv_ssse3(src: &[u8], dst: &mut [u8], len: usize) {
    use std::arch::x86_64::*;

    unsafe {
        let shuffle_mask = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);

        let mut i = 0;
        let simd_end = len & !15;

        while i < simd_end {
            let chunk = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
            let shuffled = _mm_shuffle_epi8(chunk, shuffle_mask);
            _mm_storeu_si128(dst.as_mut_ptr().add(i) as *mut __m128i, shuffled);
            i += 16;
        }

        convert_uyvy_to_yuyv_scalar(&src[i..], &mut dst[i..], len - i);
    }
}

fn convert_uyvy_to_yuyv_scalar(src: &[u8], dst: &mut [u8], len: usize) {
    for i in (0..len).step_by(4) {
        if i + 3 < src.len() && i + 3 < dst.len() {
            dst[i] = src[i + 1];
            dst[i + 1] = src[i];
            dst[i + 2] = src[i + 3];
            dst[i + 3] = src[i + 2];
        }
    }
}

fn convert_uyvy_to_yuyv(
    src: &[u8],
    width: u32,
    height: u32,
    src_stride: usize,
    flip: bool,
) -> Vec<u8> {
    let total_bytes = (width * height * 2) as usize;
    let mut dst = vec![0u8; total_bytes];
    convert_uyvy_to_yuyv_into(src, &mut dst, width, height, src_stride, flip);
    dst
}

struct Nv12ZeroCopyBacking {
    buffer: windows::Win32::Media::MediaFoundation::IMFMediaBuffer,
    _frame_buffer: Arc<Mutex<windows::Win32::Media::MediaFoundation::IMFMediaBuffer>>,
}

impl Drop for Nv12ZeroCopyBacking {
    fn drop(&mut self) {
        unsafe {
            let _ = self.buffer.Unlock();
        }
    }
}

unsafe extern "C" fn free_nv12_backing(opaque: *mut std::ffi::c_void, _data: *mut u8) {
    if !opaque.is_null() {
        // SAFETY: `opaque` came from `Box::into_raw` for `Nv12ZeroCopyBacking`
        // and FFmpeg invokes the free callback once when the last AVBufferRef drops.
        drop(unsafe { Box::from_raw(opaque.cast::<Nv12ZeroCopyBacking>()) });
    }
}

/// `feeds/camera.rs` runs preview `as_ffmpeg()` before handing the frame off,
/// and `Arc::strong_count == 1` plus retaining `_frame_buffer` prevents
/// concurrent `Lock()`s. DXGI buffers are rejected; `CAP_CAMERA_ZERO_COPY=0` opts out.
/// Ensures `frame` no longer borrows a read-only zero-copy COM backing.
/// For owned writable frames this is a no-op; for read-only `AVBufferRef`s
/// FFmpeg copies pixels into a new buffer and drops the backing (unlocking it).
pub(crate) fn detach_video_frame_for_pause(frame: &mut ffmpeg::frame::Video) -> bool {
    unsafe { ffmpeg::ffi::av_frame_make_writable(frame.as_mut_ptr()) >= 0 }
}

fn try_wrap_nv12_zero_copy(
    frame: &NativeCameraFrame,
    require_tail_padding: bool,
) -> Option<ffmpeg::frame::Video> {
    use std::ffi::c_void;
    use windows::Win32::Media::MediaFoundation::{IMFDXGIBuffer, IMFMediaBuffer};
    use windows::core::Interface;

    if frame.pixel_format != cap_camera_windows::PixelFormat::NV12 || frame.is_bottom_up {
        return None;
    }

    if Arc::strong_count(&frame.buffer) != 1 {
        return None;
    }

    let width = frame.width as usize;
    let height = frame.height as usize;
    if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return None;
    }

    let frame_buffer = Arc::clone(&frame.buffer);
    let buffer: IMFMediaBuffer = frame.buffer.lock().ok()?.clone();
    if buffer.cast::<IMFDXGIBuffer>().is_ok() {
        return None;
    }

    // Lock once; the pointer is valid until the matching Unlock performed by the
    // backing's Drop. From this point `backing` owns the unlock obligation, so
    // every early return below drops it and balances the lock.
    let mut base_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len: u32 = 0;
    let mut current_len: u32 = 0;
    unsafe { buffer.Lock(&mut base_ptr, Some(&mut max_len), Some(&mut current_len)) }.ok()?;
    let backing = Box::new(Nv12ZeroCopyBacking {
        buffer,
        _frame_buffer: frame_buffer,
    });

    if base_ptr.is_null() || !(base_ptr as usize).is_multiple_of(16) {
        return None;
    }

    let data_len = current_len as usize;
    let max_bytes = max_len as usize;
    let layout = infer_camera_buffer_layout(
        cap_camera_windows::PixelFormat::NV12,
        width,
        height,
        data_len,
    )?;
    let y_size = layout.primary_stride.checked_mul(height)?;
    let uv_size = layout.secondary_stride.checked_mul(height / 2)?;
    let total = y_size.checked_add(uv_size)?;
    if data_len < total || max_bytes < total {
        return None;
    }
    let stride_aligned =
        layout.primary_stride.is_multiple_of(32) && layout.secondary_stride.is_multiple_of(32);
    let has_tail_padding =
        max_bytes >= total.saturating_add(ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
    if require_tail_padding {
        if !has_tail_padding {
            return None;
        }
    } else if !stride_aligned && !has_tail_padding {
        return None;
    }
    let primary_linesize = i32::try_from(layout.primary_stride).ok()?;
    let secondary_linesize = i32::try_from(layout.secondary_stride).ok()?;

    // Allocate the wrapper frame before handing the backing to av_buffer_create,
    // so the only step after ownership transfer is infallible field assignment —
    // otherwise a late failure would leak the lock.
    let mut wrapped = cap_media_info::try_empty_video_frame().ok()?;

    let opaque = Box::into_raw(backing).cast::<c_void>();
    let buf = unsafe {
        ffmpeg::ffi::av_buffer_create(
            base_ptr,
            max_bytes,
            Some(free_nv12_backing),
            opaque,
            ffmpeg::ffi::AV_BUFFER_FLAG_READONLY,
        )
    };
    if buf.is_null() {
        // Reclaim the backing (its Drop Unlocks) since ownership did not transfer.
        drop(unsafe { Box::from_raw(opaque.cast::<Nv12ZeroCopyBacking>()) });
        return None;
    }

    unsafe {
        let f = wrapped.as_mut_ptr();
        (*f).buf[0] = buf;
        (*f).data[0] = base_ptr;
        (*f).data[1] = base_ptr.add(y_size);
        (*f).linesize[0] = primary_linesize;
        (*f).linesize[1] = secondary_linesize;
        (*f).extended_data = (*f).data.as_mut_ptr();
    }
    wrapped.set_format(ffmpeg::format::Pixel::NV12);
    wrapped.set_width(frame.width);
    wrapped.set_height(frame.height);

    Some(wrapped)
}

fn camera_zero_copy_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !matches!(
            std::env::var("CAP_CAMERA_ZERO_COPY").ok().as_deref(),
            Some("0") | Some("false")
        )
    })
}

pub(crate) fn camera_frame_to_ffmpeg(
    frame: &NativeCameraFrame,
    mjpeg_decoder: &mut MjpegDecoder,
) -> anyhow::Result<ffmpeg::frame::Video> {
    camera_frame_to_ffmpeg_with_padding(frame, mjpeg_decoder, true)
}

pub(crate) fn camera_frame_to_ffmpeg_with_padding(
    frame: &NativeCameraFrame,
    mjpeg_decoder: &mut MjpegDecoder,
    require_tail_padding: bool,
) -> anyhow::Result<ffmpeg::frame::Video> {
    use cap_mediafoundation_utils::IMFMediaBufferExt;

    if frame.pixel_format == cap_camera_windows::PixelFormat::MJPEG {
        return decode_mjpeg_frame(frame, mjpeg_decoder);
    }

    if camera_zero_copy_enabled()
        && let Some(zero_copy) = try_wrap_nv12_zero_copy(frame, require_tail_padding)
    {
        return Ok(zero_copy);
    }

    let ffmpeg_format = match frame.pixel_format {
        cap_camera_windows::PixelFormat::NV12 => ffmpeg::format::Pixel::NV12,
        cap_camera_windows::PixelFormat::YUYV422 => ffmpeg::format::Pixel::YUYV422,
        cap_camera_windows::PixelFormat::UYVY422 => ffmpeg::format::Pixel::UYVY422,
        cap_camera_windows::PixelFormat::ARGB | cap_camera_windows::PixelFormat::RGB32 => {
            ffmpeg::format::Pixel::BGRA
        }
        cap_camera_windows::PixelFormat::RGB24 => ffmpeg::format::Pixel::BGR24,
        cap_camera_windows::PixelFormat::BGR24 => ffmpeg::format::Pixel::BGR24,
        cap_camera_windows::PixelFormat::YUV420P => ffmpeg::format::Pixel::YUV420P,
        cap_camera_windows::PixelFormat::YV12 => ffmpeg::format::Pixel::YUV420P,
        cap_camera_windows::PixelFormat::NV21 => ffmpeg::format::Pixel::NV12,
        other => anyhow::bail!("Unsupported camera pixel format: {:?}", other),
    };

    let buffer_guard = frame
        .buffer
        .lock()
        .map_err(|_| anyhow!("Failed to lock camera buffer"))?;
    let lock = buffer_guard
        .lock()
        .map_err(|e| anyhow!("Failed to lock MF buffer: {:?}", e))?;
    let data = &*lock;
    let width = frame.width as usize;
    let height = frame.height as usize;
    let layout = infer_camera_buffer_layout(frame.pixel_format, width, height, data.len())
        .ok_or_else(|| {
            anyhow!(
                "Failed to infer camera buffer layout for {:?} {}x{} ({} bytes)",
                frame.pixel_format,
                frame.width,
                frame.height,
                data.len()
            )
        })?;

    let converted_data_storage;
    let (final_data, final_format): (&[u8], ffmpeg::format::Pixel) =
        if frame.pixel_format == cap_camera_windows::PixelFormat::UYVY422 {
            converted_data_storage = convert_uyvy_to_yuyv(
                data,
                frame.width,
                frame.height,
                layout.primary_stride,
                frame.is_bottom_up,
            );
            (
                converted_data_storage.as_slice(),
                ffmpeg::format::Pixel::YUYV422,
            )
        } else {
            (data, ffmpeg_format)
        };

    let mut ffmpeg_frame =
        cap_media_info::try_video_frame(final_format, frame.width, frame.height)?;
    let flip = frame.is_bottom_up && frame.pixel_format != cap_camera_windows::PixelFormat::UYVY422;

    match frame.pixel_format {
        cap_camera_windows::PixelFormat::NV12 => {
            let uv_height = height / 2;
            let y_size = layout.primary_stride * height;
            let uv_size = layout.secondary_stride * uv_height;
            if final_data.len() >= y_size + uv_size {
                let stride_y = ffmpeg_frame.stride(0);
                let stride_uv = ffmpeg_frame.stride(1);
                copy_plane(
                    &final_data[..y_size],
                    ffmpeg_frame.data_mut(0),
                    width,
                    height,
                    layout.primary_stride,
                    stride_y,
                    flip,
                );
                copy_plane(
                    &final_data[y_size..y_size + uv_size],
                    ffmpeg_frame.data_mut(1),
                    width,
                    uv_height,
                    layout.secondary_stride,
                    stride_uv,
                    flip,
                );
            }
        }
        cap_camera_windows::PixelFormat::NV21 => {
            let uv_height = height / 2;
            let y_size = layout.primary_stride * height;
            let uv_size = layout.secondary_stride * uv_height;
            if final_data.len() >= y_size + uv_size {
                let stride_y = ffmpeg_frame.stride(0);
                let stride_uv = ffmpeg_frame.stride(1);
                copy_plane(
                    &final_data[..y_size],
                    ffmpeg_frame.data_mut(0),
                    width,
                    height,
                    layout.primary_stride,
                    stride_y,
                    flip,
                );
                let uv_data = &final_data[y_size..y_size + uv_size];
                let dest = ffmpeg_frame.data_mut(1);
                for row in 0..uv_height {
                    let src_row = if flip { uv_height - 1 - row } else { row };
                    for x in 0..width / 2 {
                        let src_idx = src_row * layout.secondary_stride + x * 2;
                        let dst_idx = row * stride_uv + x * 2;
                        if src_idx + 1 < uv_data.len() && dst_idx + 1 < dest.len() {
                            dest[dst_idx] = uv_data[src_idx + 1];
                            dest[dst_idx + 1] = uv_data[src_idx];
                        }
                    }
                }
            }
        }
        cap_camera_windows::PixelFormat::YUYV422 | cap_camera_windows::PixelFormat::UYVY422 => {
            let row_bytes = width * 2;
            let size = if frame.pixel_format == cap_camera_windows::PixelFormat::UYVY422 {
                row_bytes * height
            } else {
                layout.primary_stride * height
            };
            if final_data.len() >= size {
                let stride = ffmpeg_frame.stride(0);
                copy_plane(
                    final_data,
                    ffmpeg_frame.data_mut(0),
                    row_bytes,
                    height,
                    if frame.pixel_format == cap_camera_windows::PixelFormat::UYVY422 {
                        row_bytes
                    } else {
                        layout.primary_stride
                    },
                    stride,
                    flip,
                );
            }
        }
        cap_camera_windows::PixelFormat::ARGB | cap_camera_windows::PixelFormat::RGB32 => {
            let row_bytes = width * 4;
            let size = layout.primary_stride * height;
            if final_data.len() >= size {
                let stride = ffmpeg_frame.stride(0);
                copy_plane(
                    final_data,
                    ffmpeg_frame.data_mut(0),
                    row_bytes,
                    height,
                    layout.primary_stride,
                    stride,
                    flip,
                );
            }
        }
        cap_camera_windows::PixelFormat::RGB24 | cap_camera_windows::PixelFormat::BGR24 => {
            let row_bytes = width * 3;
            let size = layout.primary_stride * height;
            if final_data.len() >= size {
                let stride = ffmpeg_frame.stride(0);
                copy_plane(
                    final_data,
                    ffmpeg_frame.data_mut(0),
                    row_bytes,
                    height,
                    layout.primary_stride,
                    stride,
                    flip,
                );
            }
        }
        cap_camera_windows::PixelFormat::YUV420P => {
            let uv_height = height / 2;
            let y_size = layout.primary_stride * height;
            let uv_size = layout.secondary_stride * uv_height;
            if final_data.len() >= y_size + uv_size * 2 {
                let stride_y = ffmpeg_frame.stride(0);
                let stride_u = ffmpeg_frame.stride(1);
                let stride_v = ffmpeg_frame.stride(2);
                copy_plane(
                    &final_data[..y_size],
                    ffmpeg_frame.data_mut(0),
                    width,
                    height,
                    layout.primary_stride,
                    stride_y,
                    flip,
                );
                copy_plane(
                    &final_data[y_size..y_size + uv_size],
                    ffmpeg_frame.data_mut(1),
                    width / 2,
                    uv_height,
                    layout.secondary_stride,
                    stride_u,
                    flip,
                );
                copy_plane(
                    &final_data[y_size + uv_size..y_size + uv_size * 2],
                    ffmpeg_frame.data_mut(2),
                    width / 2,
                    uv_height,
                    layout.secondary_stride,
                    stride_v,
                    flip,
                );
            }
        }
        cap_camera_windows::PixelFormat::YV12 => {
            let uv_height = height / 2;
            let y_size = layout.primary_stride * height;
            let uv_size = layout.secondary_stride * uv_height;
            if final_data.len() >= y_size + uv_size * 2 {
                let stride_y = ffmpeg_frame.stride(0);
                let stride_u = ffmpeg_frame.stride(1);
                let stride_v = ffmpeg_frame.stride(2);
                copy_plane(
                    &final_data[..y_size],
                    ffmpeg_frame.data_mut(0),
                    width,
                    height,
                    layout.primary_stride,
                    stride_y,
                    flip,
                );
                copy_plane(
                    &final_data[y_size + uv_size..y_size + uv_size * 2],
                    ffmpeg_frame.data_mut(1),
                    width / 2,
                    uv_height,
                    layout.secondary_stride,
                    stride_u,
                    flip,
                );
                copy_plane(
                    &final_data[y_size..y_size + uv_size],
                    ffmpeg_frame.data_mut(2),
                    width / 2,
                    uv_height,
                    layout.secondary_stride,
                    stride_v,
                    flip,
                );
            }
        }
        _ => {}
    }

    Ok(ffmpeg_frame)
}

fn copy_plane(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    src_stride: usize,
    dst_stride: usize,
    flip: bool,
) {
    for row in 0..height {
        let src_row = if flip { height - 1 - row } else { row };
        let src_start = src_row * src_stride;
        let dst_start = row * dst_stride;
        let copy_len = width.min(src.len().saturating_sub(src_start));
        if copy_len > 0 && dst_start + copy_len <= dst.len() {
            dst[dst_start..dst_start + copy_len]
                .copy_from_slice(&src[src_start..src_start + copy_len]);
        }
    }
}

fn decode_mjpeg_frame(
    frame: &NativeCameraFrame,
    mjpeg_decoder: &mut MjpegDecoder,
) -> anyhow::Result<ffmpeg::frame::Video> {
    use cap_mediafoundation_utils::IMFMediaBufferExt;

    let buffer_guard = frame
        .buffer
        .lock()
        .map_err(|_| anyhow!("Failed to lock camera buffer"))?;
    let lock = buffer_guard
        .lock()
        .map_err(|e| anyhow!("Failed to lock MF buffer: {:?}", e))?;
    let data = &*lock;

    mjpeg_decoder.decode(data)
}

fn flip_buffer_size(
    width: usize,
    height: usize,
    pixel_format: cap_camera_windows::PixelFormat,
) -> usize {
    use cap_camera_windows::PixelFormat;

    match pixel_format {
        PixelFormat::NV12 | PixelFormat::NV21 => {
            let y_size = width * height;
            let uv_size = y_size / 2;
            y_size + uv_size
        }
        PixelFormat::YUV420P | PixelFormat::YV12 => {
            let y_size = width * height;
            let uv_plane_size = (width / 2) * (height / 2);
            y_size + uv_plane_size * 2
        }
        PixelFormat::P010 => {
            let y_size = width * height * 2;
            let uv_size = width * (height / 2) * 2;
            y_size + uv_size
        }
        PixelFormat::YUYV422 | PixelFormat::UYVY422 | PixelFormat::GRAY16 | PixelFormat::RGB565 => {
            width * 2 * height
        }
        PixelFormat::ARGB | PixelFormat::RGB32 => width * 4 * height,
        PixelFormat::RGB24 | PixelFormat::BGR24 => width * 3 * height,
        PixelFormat::GRAY8 => width * height,
        PixelFormat::MJPEG | PixelFormat::H264 => 0,
    }
}

fn flip_camera_buffer_into(
    data: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    pixel_format: cap_camera_windows::PixelFormat,
    layout: CameraBufferLayout,
) {
    use cap_camera_windows::PixelFormat;

    match pixel_format {
        PixelFormat::NV12 | PixelFormat::NV21 => {
            let y_size = layout.primary_stride * height;
            copy_plane(data, dst, width, height, layout.primary_stride, width, true);

            let uv_height = height / 2;
            let uv_row_size = width;
            for row in 0..uv_height {
                let src_row = uv_height - 1 - row;
                let src_start = y_size + src_row * layout.secondary_stride;
                let dst_start = width * height + row * uv_row_size;
                if src_start + uv_row_size <= data.len() && dst_start + uv_row_size <= dst.len() {
                    dst[dst_start..dst_start + uv_row_size]
                        .copy_from_slice(&data[src_start..src_start + uv_row_size]);
                }
            }
        }
        PixelFormat::YUV420P | PixelFormat::YV12 => {
            let y_size = layout.primary_stride * height;
            let uv_width = width / 2;
            let uv_height = height / 2;
            let uv_plane_size = layout.secondary_stride * uv_height;

            copy_plane(data, dst, width, height, layout.primary_stride, width, true);

            let u_offset = y_size;
            let v_offset = y_size + uv_plane_size;
            for row in 0..uv_height {
                let src_row = uv_height - 1 - row;
                let src_u_start = u_offset + src_row * layout.secondary_stride;
                let dst_u_start = width * height + row * uv_width;
                if src_u_start + uv_width <= data.len() && dst_u_start + uv_width <= dst.len() {
                    dst[dst_u_start..dst_u_start + uv_width]
                        .copy_from_slice(&data[src_u_start..src_u_start + uv_width]);
                }
                let src_v_start = v_offset + src_row * layout.secondary_stride;
                let dst_v_start = width * height + (uv_width * uv_height) + row * uv_width;
                if src_v_start + uv_width <= data.len() && dst_v_start + uv_width <= dst.len() {
                    dst[dst_v_start..dst_v_start + uv_width]
                        .copy_from_slice(&data[src_v_start..src_v_start + uv_width]);
                }
            }
        }
        PixelFormat::P010 => {
            let y_size = layout.primary_stride * height;
            let y_row_size = width * 2;

            copy_plane(
                data,
                dst,
                y_row_size,
                height,
                layout.primary_stride,
                y_row_size,
                true,
            );

            let uv_height = height / 2;
            let uv_row_size = width * 2;
            for row in 0..uv_height {
                let src_row = uv_height - 1 - row;
                let src_start = y_size + src_row * layout.secondary_stride;
                let dst_start = y_row_size * height + row * uv_row_size;
                if src_start + uv_row_size <= data.len() && dst_start + uv_row_size <= dst.len() {
                    dst[dst_start..dst_start + uv_row_size]
                        .copy_from_slice(&data[src_start..src_start + uv_row_size]);
                }
            }
        }
        PixelFormat::YUYV422 | PixelFormat::UYVY422 | PixelFormat::GRAY16 | PixelFormat::RGB565 => {
            copy_plane(
                data,
                dst,
                width * 2,
                height,
                layout.primary_stride,
                width * 2,
                true,
            );
        }
        PixelFormat::ARGB | PixelFormat::RGB32 => {
            copy_plane(
                data,
                dst,
                width * 4,
                height,
                layout.primary_stride,
                width * 4,
                true,
            );
        }
        PixelFormat::RGB24 | PixelFormat::BGR24 => {
            copy_plane(
                data,
                dst,
                width * 3,
                height,
                layout.primary_stride,
                width * 3,
                true,
            );
        }
        PixelFormat::GRAY8 => {
            copy_plane(data, dst, width, height, layout.primary_stride, width, true);
        }
        PixelFormat::MJPEG | PixelFormat::H264 => {
            let copy_len = data.len().min(dst.len());
            dst[..copy_len].copy_from_slice(&data[..copy_len]);
        }
    }
}

pub fn upload_mf_buffer_to_texture(
    device: &ID3D11Device,
    frame: &NativeCameraFrame,
    buffers: &mut CameraBuffers,
) -> windows::core::Result<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> {
    use cap_mediafoundation_utils::IMFMediaBufferExt;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    let dxgi_format = frame.dxgi_format();

    let buffer_guard = frame
        .buffer
        .lock()
        .map_err(|_| windows::core::Error::from(windows::core::HRESULT(-1)))?;
    let lock = buffer_guard.lock()?;
    let original_data = &*lock;
    let layout = infer_camera_buffer_layout(
        frame.pixel_format,
        frame.width as usize,
        frame.height as usize,
        original_data.len(),
    )
    .ok_or_else(|| {
        windows::core::Error::new(
            windows::core::HRESULT(-1),
            format!(
                "Failed to infer camera buffer layout for {:?} {}x{} ({} bytes)",
                frame.pixel_format,
                frame.width,
                frame.height,
                original_data.len()
            ),
        )
    })?;

    let needs_uyvy_conversion = frame.pixel_format == cap_camera_windows::PixelFormat::UYVY422;
    let needs_flip = frame.is_bottom_up;
    let mut row_pitch = layout.primary_stride as u32;

    let data: &[u8] = match (needs_uyvy_conversion, needs_flip) {
        (false, false) => original_data,
        (true, false) => {
            let uyvy_size = (frame.width * frame.height * 2) as usize;
            let dst = buffers.ensure_uyvy_capacity(uyvy_size);
            convert_uyvy_to_yuyv_into(
                original_data,
                dst,
                frame.width,
                frame.height,
                layout.primary_stride,
                false,
            );
            row_pitch = compact_primary_stride(
                cap_camera_windows::PixelFormat::YUYV422,
                frame.width as usize,
            ) as u32;
            dst
        }
        (false, true) => {
            let flip_size = flip_buffer_size(
                frame.width as usize,
                frame.height as usize,
                frame.pixel_format,
            );
            let dst = buffers.ensure_flip_capacity(flip_size);
            flip_camera_buffer_into(
                original_data,
                dst,
                frame.width as usize,
                frame.height as usize,
                frame.pixel_format,
                layout,
            );
            row_pitch = compact_primary_stride(frame.pixel_format, frame.width as usize) as u32;
            dst
        }
        (true, true) => {
            let uyvy_size = (frame.width * frame.height * 2) as usize;
            let flip_size = flip_buffer_size(
                frame.width as usize,
                frame.height as usize,
                frame.pixel_format,
            );

            if buffers.uyvy_buffer.len() < uyvy_size {
                buffers.uyvy_buffer.resize(uyvy_size, 0);
            }
            if buffers.flip_buffer.len() < flip_size {
                buffers.flip_buffer.resize(flip_size, 0);
            }

            convert_uyvy_to_yuyv_into(
                original_data,
                &mut buffers.uyvy_buffer[..uyvy_size],
                frame.width,
                frame.height,
                layout.primary_stride,
                false,
            );

            flip_camera_buffer_into(
                &buffers.uyvy_buffer[..uyvy_size],
                &mut buffers.flip_buffer[..flip_size],
                frame.width as usize,
                frame.height as usize,
                cap_camera_windows::PixelFormat::YUYV422,
                CameraBufferLayout {
                    primary_stride: frame.width as usize * 2,
                    secondary_stride: frame.width as usize * 2,
                },
            );
            row_pitch = compact_primary_stride(
                cap_camera_windows::PixelFormat::YUYV422,
                frame.width as usize,
            ) as u32;
            &buffers.flip_buffer[..flip_size]
        }
    };

    let texture_desc = D3D11_TEXTURE2D_DESC {
        Width: frame.width,
        Height: frame.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: dxgi_format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };

    let subresource_data = D3D11_SUBRESOURCE_DATA {
        pSysMem: data.as_ptr() as *const _,
        SysMemPitch: row_pitch,
        SysMemSlicePitch: 0,
    };

    unsafe {
        let mut texture = None;
        device.CreateTexture2D(&texture_desc, Some(&subresource_data), Some(&mut texture))?;
        texture.ok_or_else(|| {
            windows::core::Error::new(
                windows::core::HRESULT(-1),
                "CreateTexture2D succeeded but returned no texture",
            )
        })
    }
}
