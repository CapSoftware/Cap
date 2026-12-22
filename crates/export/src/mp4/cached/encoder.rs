use cap_enc_ffmpeg::h264::{
    DEFAULT_KEYFRAME_INTERVAL_SECS, H264Encoder, H264EncoderBuilder, SoftwareEncoderTuning,
};
use cap_media_info::{RawVideoFormat, VideoInfo, ensure_even};
use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
use crate::mp4::ExportFramePayload;
use crate::mp4::{ExportFrame, Mp4ExportSettings, turbo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheEncoderMode {
    #[cfg(target_os = "macos")]
    VideoToolboxHw { bitrate: usize, max_bitrate: usize },
    Libx264Turbo {
        threads: usize,
        capped_crf: u8,
        max_bitrate: usize,
    },
    Libx264Standard {
        threads: usize,
        bitrate: usize,
        max_bitrate: usize,
    },
}

impl CacheEncoderMode {
    pub(crate) fn resolve(
        settings: Mp4ExportSettings,
        output_size: (u32, u32),
        is_software_adapter: bool,
        turbo: bool,
    ) -> Option<Self> {
        if settings.optimize_filesize || settings.fps == 0 || output_size.0 < 2 || output_size.1 < 2
        {
            return None;
        }
        let width = ensure_even(output_size.0);
        let height = ensure_even(output_size.1);
        let bpp = settings.effective_bpp();
        let bitrate = H264EncoderBuilder::bitrate_for(width, height, settings.fps as f32, bpp);
        let max_bitrate = bitrate * 3 / 2;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        let video_info = export_video_info((width, height), settings.fps);

        if turbo {
            ffmpeg::codec::encoder::find_by_name("libx264")?;
            let capped_crf = turbo::constant_quality(bpp, settings.fps);
            return Some(Self::Libx264Turbo {
                threads: turbo::chunk_threads(threads),
                capped_crf,
                max_bitrate: bitrate,
            });
        }

        #[cfg(target_os = "macos")]
        {
            if H264EncoderBuilder::force_software_encoder_env() {
                ffmpeg::codec::encoder::find_by_name("libx264")?;
                return Some(Self::Libx264Standard {
                    threads,
                    bitrate,
                    max_bitrate,
                });
            }
            if is_software_adapter || cap_rendering::zero_copy_export_disabled() {
                return None;
            }
            let builder = H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings();
            builder
                .can_use_videotoolbox_hw_input()
                .then_some(Self::VideoToolboxHw {
                    bitrate,
                    max_bitrate,
                })
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = is_software_adapter;
            let builder = H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_priority()
                .with_export_settings();
            (builder.selected_codec_name().as_deref() == Some("libx264")).then_some(
                Self::Libx264Standard {
                    threads,
                    bitrate,
                    max_bitrate,
                },
            )
        }
    }

    pub(crate) fn bitrate(&self) -> usize {
        match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw { bitrate, .. } => bitrate,
            Self::Libx264Turbo { max_bitrate, .. } => max_bitrate,
            Self::Libx264Standard { bitrate, .. } => bitrate,
        }
    }

    pub(crate) fn is_videotoolbox_hw(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            matches!(self, Self::VideoToolboxHw { .. })
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn software_builder(
        video_info: VideoInfo,
        bpp: f32,
        threads: usize,
        capped_crf: Option<u8>,
    ) -> H264EncoderBuilder {
        H264Encoder::builder(video_info)
            .with_bpp(bpp)
            .with_export_settings()
            .with_external_conversion()
            .with_encoder_priority_override(&["libx264"])
            .with_software_tuning(SoftwareEncoderTuning {
                threads,
                capped_crf,
            })
    }

    pub(crate) fn open_detached(
        &self,
        video_info: VideoInfo,
        settings: Mp4ExportSettings,
    ) -> Result<H264Encoder, String> {
        let bpp = settings.effective_bpp();
        let encoder = match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw { .. } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .build_videotoolbox_hw_input_detached(),
            Self::Libx264Turbo {
                threads,
                capped_crf,
                ..
            } => Self::software_builder(video_info, bpp, threads, Some(capped_crf))
                .build_software_detached(),
            Self::Libx264Standard { threads, .. } => {
                Self::software_builder(video_info, bpp, threads, None).build_software_detached()
            }
        }
        .map_err(|e| e.to_string())?;
        reject_b_frames(encoder)
    }

    pub(crate) fn open_attached(
        &self,
        video_info: VideoInfo,
        settings: Mp4ExportSettings,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<H264Encoder, String> {
        let bpp = settings.effective_bpp();
        let encoder = match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw { .. } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .build_videotoolbox_hw_input(output),
            Self::Libx264Turbo {
                threads,
                capped_crf,
                ..
            } => Self::software_builder(video_info, bpp, threads, Some(capped_crf)).build(output),
            Self::Libx264Standard { threads, .. } => {
                Self::software_builder(video_info, bpp, threads, None).build(output)
            }
        }
        .map_err(|e| e.to_string())?;
        reject_b_frames(encoder)
    }

    pub(super) fn hash_into(&self, hasher: &mut Sha256, settings: Mp4ExportSettings, gop: u32) {
        hasher.update(settings.effective_bpp().to_bits().to_le_bytes());
        hasher.update(gop.to_le_bytes());
        hasher.update(DEFAULT_KEYFRAME_INTERVAL_SECS.to_le_bytes());
        hasher.update(b"bt709-mpeg-yuv420p");
        match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw {
                bitrate,
                max_bitrate,
            } => {
                hasher.update(b"h264_videotoolbox_hw:realtime=false:profile=main:allow_sw=0");
                hasher.update((bitrate as u64).to_le_bytes());
                hasher.update((max_bitrate as u64).to_le_bytes());
            }
            Self::Libx264Turbo {
                threads,
                capped_crf,
                max_bitrate,
            } => {
                hasher.update(
                    b"libx264_turbo:preset=veryfast:bf=0:rc-lookahead=10:b-adapt=0:aq-mode=1:ref=2:subme=2:trellis=0",
                );
                hasher.update((threads as u64).to_le_bytes());
                hasher.update([capped_crf]);
                hasher.update((max_bitrate as u64).to_le_bytes());
                hasher.update((max_bitrate.saturating_mul(2) as u64).to_le_bytes());
            }
            Self::Libx264Standard {
                threads,
                bitrate,
                max_bitrate,
            } => {
                hasher.update(
                    b"libx264_std:preset=veryfast:bf=0:rc-lookahead=10:b-adapt=0:aq-mode=1:ref=2:subme=2:trellis=0",
                );
                hasher.update((threads as u64).to_le_bytes());
                hasher.update((bitrate as u64).to_le_bytes());
                hasher.update((max_bitrate as u64).to_le_bytes());
            }
        }
    }
}

fn reject_b_frames(encoder: H264Encoder) -> Result<H264Encoder, String> {
    if encoder.has_b_frames() {
        return Err("Encoder uses B-frames".to_string());
    }
    Ok(encoder)
}

pub(super) fn export_video_info(output_size: (u32, u32), fps: u32) -> VideoInfo {
    let mut video_info =
        VideoInfo::from_raw(RawVideoFormat::Nv12, output_size.0, output_size.1, fps);
    video_info.time_base = ffmpeg::Rational::new(1, fps as i32);
    video_info
}

pub(super) fn require_hw_surface(
    encoder_mode: CacheEncoderMode,
    first_frame: Option<&ExportFrame>,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if encoder_mode.is_videotoolbox_hw()
        && !matches!(
            first_frame.map(|f| &f.payload),
            Some(ExportFramePayload::Surface(_))
        )
    {
        return Err(
            "Renderer did not produce IOSurface frames for zero-copy VideoToolbox".to_string(),
        );
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (encoder_mode, first_frame);
    Ok(())
}
