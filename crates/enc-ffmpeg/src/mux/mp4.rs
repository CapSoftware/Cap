use cap_media_info::RawVideoFormat;
use ffmpeg::{format, frame};
use std::{ffi::CStr, path::PathBuf, time::Duration};
use tracing::*;

use crate::{
    PacketSink,
    audio::AudioEncoder,
    h264,
    video::h264::{H264Encoder, H264EncoderError},
};

pub const MAX_RESERVED_MOOV_SIZE: u32 = 256 * 1024 * 1024;
const MIN_RESERVED_MOOV_SIZE: u32 = 8;
const RESERVED_MOOV_BASE_BYTES: u64 = 8_192;
const RESERVED_MOOV_BYTES_PER_VIDEO_FRAME: u64 = 48;
const RESERVED_MOOV_BYTES_PER_AUDIO_PACKET: u64 = 32;
const AAC_SAMPLES_PER_PACKET: u64 = 1_024;
const AAC_FLUSH_PACKET_HEADROOM: u64 = 16;
const MDAT_PLACEHOLDER_BYTES: i64 = 16;
const MOOV_FILE_FIXED_OVERHEAD_BYTES: u64 = 2_048;
const MOOV_STREAM_FIXED_OVERHEAD_BYTES: u64 = 1_536;
const TRAILING_FREE_BOX_HEADER_BYTES: u64 = 8;
const AVIO_SEEK_SET: i32 = 0;
const AVIO_SEEK_CUR: i32 = 1;

unsafe fn avio_tell(pb: *mut ffmpeg::ffi::AVIOContext) -> i64 {
    unsafe { ffmpeg::ffi::avio_seek(pb, 0, AVIO_SEEK_CUR) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mp4Faststart {
    Disabled,
    SecondPass,
    ReserveMoov(u32),
}

impl From<bool> for Mp4Faststart {
    fn from(faststart: bool) -> Self {
        if faststart {
            Self::SecondPass
        } else {
            Self::Disabled
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ReservedMoov {
    reserved_bytes: u32,
    reserved_header_pos: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mp4Header {
    reserved_moov: Option<ReservedMoov>,
}

impl Mp4Header {
    pub fn reserved_moov_size(&self) -> Option<u32> {
        self.reserved_moov.map(|reserved| reserved.reserved_bytes)
    }
}

pub fn estimate_reserved_moov_size(
    video_frames: u64,
    fps: u32,
    audio_sample_rate: Option<u32>,
) -> u32 {
    let audio_packets = match audio_sample_rate {
        Some(sample_rate) if sample_rate > 0 => {
            let total_samples = u128::from(video_frames)
                .saturating_mul(u128::from(sample_rate))
                .div_ceil(u128::from(fps.max(1)));
            let packets = total_samples.div_ceil(u128::from(AAC_SAMPLES_PER_PACKET));
            u64::try_from(packets)
                .unwrap_or(u64::MAX)
                .saturating_add(AAC_FLUSH_PACKET_HEADROOM)
        }
        _ => 0,
    };

    RESERVED_MOOV_BASE_BYTES
        .saturating_add(video_frames.saturating_mul(RESERVED_MOOV_BYTES_PER_VIDEO_FRAME))
        .saturating_add(audio_packets.saturating_mul(RESERVED_MOOV_BYTES_PER_AUDIO_PACKET))
        .clamp(
            u64::from(MIN_RESERVED_MOOV_SIZE),
            u64::from(MAX_RESERVED_MOOV_SIZE),
        ) as u32
}

fn is_seekable_output(output: &mut format::context::Output) -> bool {
    unsafe {
        let ctx = output.as_mut_ptr();
        let pb = (*ctx).pb;
        !pb.is_null() && ((*pb).seekable & ffmpeg::ffi::AVIO_SEEKABLE_NORMAL) != 0
    }
}

fn dictionary_overhead_bytes(dict: *const ffmpeg::ffi::AVDictionary) -> u64 {
    if dict.is_null() {
        return 0;
    }
    let mut total = 0u64;
    let mut entry = std::ptr::null_mut();
    loop {
        entry = unsafe {
            ffmpeg::ffi::av_dict_get(
                dict,
                c"".as_ptr(),
                entry,
                ffmpeg::ffi::AV_DICT_IGNORE_SUFFIX,
            )
        };
        if entry.is_null() {
            break;
        }
        let key_len = if unsafe { (*entry).key }.is_null() {
            0
        } else {
            unsafe { CStr::from_ptr((*entry).key) }.to_bytes().len() as u64
        };
        let value_len = if unsafe { (*entry).value }.is_null() {
            0
        } else {
            unsafe { CStr::from_ptr((*entry).value) }.to_bytes().len() as u64
        };
        total = total
            .saturating_add(key_len)
            .saturating_add(value_len)
            .saturating_add(64);
    }
    total
}

fn max_moov_size_for_output(output: &mut format::context::Output, eof_pos: u64) -> u64 {
    unsafe {
        let ctx = output.as_mut_ptr();
        if (*ctx).nb_chapters > 0 || (*ctx).nb_stream_groups > 0 {
            return u64::MAX;
        }

        let chunk_offset_bytes = if eof_pos > u64::from(u32::MAX) {
            8u64
        } else {
            4u64
        };

        let mut total = MOOV_FILE_FIXED_OVERHEAD_BYTES
            .saturating_add(TRAILING_FREE_BOX_HEADER_BYTES)
            .saturating_add(dictionary_overhead_bytes((*ctx).metadata));

        for index in 0..(*ctx).nb_streams {
            let stream = *(*ctx).streams.add(index as usize);
            if stream.is_null() {
                continue;
            }
            let nb_frames = (*stream).nb_frames.max(0) as u64;
            let codecpar = (*stream).codecpar;
            let bytes_per_sample = if codecpar.is_null() {
                37 + chunk_offset_bytes
            } else {
                match (*codecpar).codec_type {
                    ffmpeg::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO => {
                        if (*codecpar).codec_id == ffmpeg::ffi::AVCodecID::AV_CODEC_ID_AAC
                            && (*codecpar).profile != ffmpeg::ffi::AV_PROFILE_AAC_USAC
                        {
                            24 + chunk_offset_bytes
                        } else {
                            28 + chunk_offset_bytes
                        }
                    }
                    _ => 37 + chunk_offset_bytes,
                }
            };

            total = total
                .saturating_add(MOOV_STREAM_FIXED_OVERHEAD_BYTES)
                .saturating_add(nb_frames.saturating_mul(bytes_per_sample))
                .saturating_add(dictionary_overhead_bytes((*stream).metadata));

            if !codecpar.is_null() {
                total = total.saturating_add((*codecpar).extradata_size.max(0) as u64);
                let side_data_count = (*codecpar).nb_coded_side_data.max(0) as usize;
                if side_data_count > 0 && !(*codecpar).coded_side_data.is_null() {
                    for sd_index in 0..side_data_count {
                        let sd = &*(*codecpar).coded_side_data.add(sd_index);
                        total = total.saturating_add(sd.size as u64).saturating_add(64);
                    }
                }
            }
        }

        total
    }
}

fn fallback_to_faststart(
    output: &mut format::context::Output,
    reserved: ReservedMoov,
    eof_pos: i64,
) -> Result<(), ffmpeg::Error> {
    // In FFmpeg's movenc.c, mov_write_trailer writes moov directly over the
    // reserved slot before checking `size < 8`, which would corrupt mdat on
    // overflow. When our packet-count upper bound exceeds the reserved slot,
    // stamp the skipped gap with a valid `free` box header, clear `moov_size`
    // (so mov_write_trailer leaves pb at EOF for ff_format_shift_data), and
    // enable `+faststart` to let FFmpeg shift cleanly without corruption.
    unsafe {
        let ctx = output.as_mut_ptr();
        let pb = (*ctx).pb;
        if pb.is_null()
            || (*ctx).priv_data.is_null()
            || ((*pb).seekable & ffmpeg::ffi::AVIO_SEEKABLE_NORMAL) == 0
            || reserved.reserved_header_pos < 8
            || eof_pos < reserved.reserved_header_pos + i64::from(reserved.reserved_bytes)
        {
            return Err(ffmpeg::Error::InvalidData);
        }

        let seek_ret = ffmpeg::ffi::avio_seek(pb, reserved.reserved_header_pos, AVIO_SEEK_SET);
        if seek_ret < 0 {
            return Err(ffmpeg::Error::from(seek_ret as i32));
        }

        let mut free_header = [0u8; 8];
        free_header[0..4].copy_from_slice(&reserved.reserved_bytes.to_be_bytes());
        free_header[4..8].copy_from_slice(b"free");
        ffmpeg::ffi::avio_write(pb, free_header.as_ptr(), free_header.len() as i32);

        let restore_ret = ffmpeg::ffi::avio_seek(pb, eof_pos, AVIO_SEEK_SET);
        if restore_ret < 0 {
            return Err(ffmpeg::Error::from(restore_ret as i32));
        }
        ffmpeg::ffi::avio_flush(pb);
        if (*pb).error < 0 {
            return Err(ffmpeg::Error::from((*pb).error));
        }

        let clear_ret = ffmpeg::ffi::av_opt_set_int((*ctx).priv_data, c"moov_size".as_ptr(), 0, 0);
        if clear_ret < 0 {
            return Err(ffmpeg::Error::from(clear_ret));
        }

        let flag_ret = ffmpeg::ffi::av_opt_set(
            (*ctx).priv_data,
            c"movflags".as_ptr(),
            c"+faststart".as_ptr(),
            0,
        );
        if flag_ret < 0 {
            return Err(ffmpeg::Error::from(flag_ret));
        }
    }

    Ok(())
}

pub fn write_mp4_header(
    output: &mut format::context::Output,
    faststart: Mp4Faststart,
) -> Result<Mp4Header, ffmpeg::Error> {
    match faststart {
        Mp4Faststart::Disabled => {
            output.write_header()?;
            Ok(Mp4Header::default())
        }
        Mp4Faststart::SecondPass => {
            let mut opts = ffmpeg::Dictionary::new();
            opts.set("movflags", "+faststart");
            output.write_header_with(opts)?;
            Ok(Mp4Header::default())
        }
        Mp4Faststart::ReserveMoov(bytes) => {
            if bytes < MIN_RESERVED_MOOV_SIZE || !is_seekable_output(output) {
                return write_mp4_header(output, Mp4Faststart::SecondPass);
            }
            let reserved_bytes = bytes.min(MAX_RESERVED_MOOV_SIZE);
            // FFmpeg's mov_init overwrites `reserved_moov_size = -1` whenever
            // `movflags=+faststart` is set, disabling pre-reservation and
            // forcing a full-file second pass. Set only `moov_size` here and
            // switch to `+faststart` before write_trailer if overflow is possible.
            let mut opts = ffmpeg::Dictionary::new();
            opts.set("moov_size", &reserved_bytes.to_string());
            let option_consumed = output.write_header_with(opts)?.get("moov_size").is_none();
            let reserved_moov = if option_consumed {
                let post_header_pos = unsafe {
                    let pb = (*output.as_mut_ptr()).pb;
                    if pb.is_null() { -1 } else { avio_tell(pb) }
                };
                let reserved_header_pos =
                    post_header_pos - i64::from(reserved_bytes) - MDAT_PLACEHOLDER_BYTES;
                (reserved_header_pos >= 8).then_some(ReservedMoov {
                    reserved_bytes,
                    reserved_header_pos,
                })
            } else {
                None
            };
            Ok(Mp4Header { reserved_moov })
        }
    }
}

pub fn write_mp4_trailer(
    output: &mut format::context::Output,
    header: &mut Mp4Header,
) -> Result<(), ffmpeg::Error> {
    if let Some(reserved) = header.reserved_moov.take() {
        let flush_ret = unsafe {
            ffmpeg::ffi::av_interleaved_write_frame(output.as_mut_ptr(), std::ptr::null_mut())
        };
        if flush_ret < 0 {
            return Err(ffmpeg::Error::from(flush_ret));
        }

        let eof_pos = unsafe {
            let pb = (*output.as_mut_ptr()).pb;
            if pb.is_null() {
                return Err(ffmpeg::Error::InvalidData);
            }
            avio_tell(pb)
        };
        if eof_pos < 0 {
            return Err(ffmpeg::Error::from(eof_pos as i32));
        }

        let required_max = max_moov_size_for_output(output, eof_pos as u64);
        if required_max > u64::from(reserved.reserved_bytes) {
            warn!(
                reserved_bytes = reserved.reserved_bytes,
                required_max,
                "Reserved MP4 moov space may be insufficient; falling back to faststart second pass"
            );
            fallback_to_faststart(output, reserved, eof_pos)?;
        }
    }

    output.write_trailer()
}

pub struct MP4File {
    #[allow(unused)]
    tag: &'static str,
    output: format::context::Output,
    header: Mp4Header,
    video: H264Encoder,
    audio: Option<Box<dyn AudioEncoder + Send>>,
    is_finished: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("{0:?}")]
    Ffmpeg(ffmpeg::Error),
    #[error("Video/{0}")]
    VideoInit(H264EncoderError),
    #[error("Audio/{0}")]
    AudioInit(Box<dyn std::error::Error>),
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("Already finished")]
    AlreadyFinished,
    #[error("{0}")]
    WriteTrailerFailed(ffmpeg::Error),
}

pub struct FinishResult {
    pub video_finish: Result<(), ffmpeg::Error>,
    pub audio_finish: Result<(), ffmpeg::Error>,
}

impl MP4File {
    pub fn init(
        tag: &'static str,
        output: PathBuf,
        faststart: bool,
        video: impl FnOnce(&mut format::context::Output) -> Result<H264Encoder, H264EncoderError>,
        audio: impl FnOnce(
            &mut format::context::Output,
        )
            -> Option<Result<Box<dyn AudioEncoder + Send>, Box<dyn std::error::Error>>>,
    ) -> Result<Self, InitError> {
        Self::init_with_faststart(
            tag,
            output,
            None,
            Mp4Faststart::from(faststart),
            video,
            audio,
        )
    }

    pub fn init_with_reserved_path(
        tag: &'static str,
        output: PathBuf,
        reserved_path: Option<&std::path::Path>,
        faststart: bool,
        video: impl FnOnce(&mut format::context::Output) -> Result<H264Encoder, H264EncoderError>,
        audio: impl FnOnce(
            &mut format::context::Output,
        )
            -> Option<Result<Box<dyn AudioEncoder + Send>, Box<dyn std::error::Error>>>,
    ) -> Result<Self, InitError> {
        Self::init_with_faststart(
            tag,
            output,
            reserved_path,
            Mp4Faststart::from(faststart),
            video,
            audio,
        )
    }

    pub fn init_with_faststart(
        tag: &'static str,
        mut output: PathBuf,
        reserved_path: Option<&std::path::Path>,
        faststart: Mp4Faststart,
        video: impl FnOnce(&mut format::context::Output) -> Result<H264Encoder, H264EncoderError>,
        audio: impl FnOnce(
            &mut format::context::Output,
        )
            -> Option<Result<Box<dyn AudioEncoder + Send>, Box<dyn std::error::Error>>>,
    ) -> Result<Self, InitError> {
        let mut output = if let Some(path) = reserved_path {
            format::output_as(path, "mp4")
        } else {
            output.set_extension("mp4");
            if let Some(parent) = output.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            format::output(&output)
        }
        .map_err(InitError::Ffmpeg)?;

        trace!("Preparing encoders for mp4 file");

        let video = video(&mut output).map_err(InitError::VideoInit)?;
        let audio = audio(&mut output)
            .transpose()
            .map_err(InitError::AudioInit)?;

        info!("Prepared encoders for mp4 file");

        let header = write_mp4_header(&mut output, faststart).map_err(InitError::Ffmpeg)?;

        Ok(Self {
            tag,
            output,
            header,
            video,
            audio,
            is_finished: false,
        })
    }

    pub fn video_format() -> RawVideoFormat {
        RawVideoFormat::Yuv420p
    }

    pub fn video_encoder(&self) -> &H264Encoder {
        &self.video
    }

    pub fn queue_video_frame(
        &mut self,
        frame: frame::Video,
        timestamp: Duration,
    ) -> Result<(), h264::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video.queue_frame(frame, timestamp, &mut self.output)
    }

    pub fn queue_video_frame_reusable(
        &mut self,
        frame: &mut frame::Video,
        converted_frame: &mut Option<frame::Video>,
        timestamp: Duration,
    ) -> Result<(), h264::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video
            .queue_frame_reusable(frame, converted_frame, timestamp, &mut self.output)
    }

    pub fn queue_audio_frame(&mut self, frame: frame::Audio) {
        if self.is_finished {
            return;
        }

        let Some(audio) = &mut self.audio else {
            return;
        };

        audio.send_frame(frame, &mut self.output);
    }

    pub fn try_queue_audio_frame(&mut self, frame: frame::Audio) -> Result<(), ffmpeg::Error> {
        if self.is_finished {
            return Err(ffmpeg::Error::Eof);
        }

        let Some(audio) = &mut self.audio else {
            return Err(ffmpeg::Error::StreamNotFound);
        };

        audio.try_send_frame(frame, &mut self.output)
    }

    pub fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    pub fn write_packets(
        &mut self,
        packets: impl IntoIterator<Item = ffmpeg::Packet>,
    ) -> Result<(), ffmpeg::Error> {
        if self.is_finished {
            return Err(ffmpeg::Error::Eof);
        }

        for packet in packets {
            self.output.write_packet(packet)?;
        }
        Ok(())
    }

    /// Hands back an audio encoder that ran off this file's thread so
    /// [`Self::finish`] flushes it after the video encoder, as it would
    /// have if the file had owned it throughout.
    pub fn attach_audio(&mut self, audio: Box<dyn AudioEncoder + Send>) {
        self.audio = Some(audio);
    }

    pub fn finish(&mut self) -> Result<FinishResult, FinishError> {
        if self.is_finished {
            return Err(FinishError::AlreadyFinished);
        }

        self.is_finished = true;

        tracing::info!("MP4Encoder: Finishing encoding");

        let video_finish = self.video.flush(&mut self.output).inspect_err(|e| {
            error!("Failed to finish video encoder: {e:#}");
        });

        let audio_finish = self
            .audio
            .as_mut()
            .map(|enc| {
                tracing::info!("MP4Encoder: Flushing audio encoder");
                enc.flush(&mut self.output).inspect_err(|e| {
                    error!("Failed to finish audio encoder: {e:#}");
                })
            })
            .unwrap_or(Ok(()));

        tracing::info!("MP4Encoder: Writing trailer");
        write_mp4_trailer(&mut self.output, &mut self.header)
            .map_err(FinishError::WriteTrailerFailed)?;

        Ok(FinishResult {
            video_finish,
            audio_finish,
        })
    }

    pub fn video(&self) -> &H264Encoder {
        &self.video
    }

    pub fn video_mut(&mut self) -> &mut H264Encoder {
        &mut self.video
    }
}

impl Drop for MP4File {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub struct MP4Input {
    pub video: frame::Video,
    pub audio: Option<frame::Audio>,
}

unsafe impl Send for H264Encoder {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aac::AACEncoder;
    use cap_media_info::{AudioInfo, VideoInfo};
    use std::{
        io::{Read, Seek, SeekFrom},
        path::Path,
    };

    #[derive(Debug, PartialEq, Eq)]
    struct Mp4Box {
        kind: [u8; 4],
        offset: u64,
        size: u64,
    }

    fn parse_top_level_boxes(path: &Path) -> Vec<Mp4Box> {
        let mut file = std::fs::File::open(path).unwrap();
        let len = file.metadata().unwrap().len();
        let mut boxes = Vec::new();
        let mut offset = 0u64;
        while offset < len {
            assert!(
                offset + 8 <= len,
                "truncated box header at offset {offset} of {len}"
            );
            file.seek(SeekFrom::Start(offset)).unwrap();
            let mut header = [0u8; 8];
            file.read_exact(&mut header).unwrap();
            let raw_size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
            let size = match raw_size {
                0 => len - offset,
                1 => {
                    let mut large = [0u8; 8];
                    file.read_exact(&mut large).unwrap();
                    u64::from_be_bytes(large)
                }
                size => u64::from(size),
            };
            assert!(
                size >= 8 && offset + size <= len,
                "invalid box {:?} at {offset} with size {size} (file len {len})",
                String::from_utf8_lossy(&header[4..8])
            );
            boxes.push(Mp4Box {
                kind: [header[4], header[5], header[6], header[7]],
                offset,
                size,
            });
            offset += size;
        }
        assert_eq!(offset, len);
        boxes
    }

    #[derive(Debug, PartialEq, Eq)]
    struct DemuxedPacket {
        stream: usize,
        pts: Option<i64>,
        dts: Option<i64>,
        duration: i64,
        is_key: bool,
        data: Vec<u8>,
    }

    fn demux_all_packets(path: &Path) -> Vec<DemuxedPacket> {
        let mut input = format::input(path).unwrap();
        input
            .packets()
            .map(|(stream, packet)| DemuxedPacket {
                stream: stream.index(),
                pts: packet.pts(),
                dts: packet.dts(),
                duration: packet.duration(),
                is_key: packet.is_key(),
                data: packet.data().unwrap_or_default().to_vec(),
            })
            .collect()
    }

    fn test_audio_info() -> AudioInfo {
        AudioInfo::new_raw(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            48_000,
            2,
        )
    }

    fn make_video_frame(index: u32, width: u32, height: u32) -> frame::Video {
        let mut frame = frame::Video::new(format::Pixel::NV12, width, height);
        let y_val = 24u8.wrapping_add((index * 7) as u8);
        let uv_val = 96u8.wrapping_add((index * 5) as u8);
        frame.data_mut(0).fill(y_val);
        frame.data_mut(1).fill(uv_val);
        frame.set_pts(Some(i64::from(index)));
        frame
    }

    fn make_audio_frame(index: usize) -> frame::Audio {
        let mut frame = frame::Audio::new(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            1024,
            ffmpeg::ChannelLayout::STEREO,
        );
        frame.set_rate(48_000);
        frame.set_pts(Some((index * 1024) as i64));
        for plane in 0..frame.planes() {
            for (sample_idx, bytes) in frame
                .data_mut(plane)
                .chunks_exact_mut(std::mem::size_of::<f32>())
                .enumerate()
            {
                let phase = ((index * 1024 + sample_idx) as f32) * 0.05;
                let sample = (phase.sin() * 0.25).clamp(-1.0, 1.0);
                bytes.copy_from_slice(&sample.to_ne_bytes());
            }
        }
        frame
    }

    fn encode_mp4(
        path: &Path,
        reserved_path: Option<&Path>,
        faststart: Mp4Faststart,
        frame_count: u32,
        with_audio: bool,
    ) {
        ffmpeg::init().unwrap();
        let width = 160;
        let height = 120;
        let fps = 30u32;
        let mut video_info = VideoInfo::from_raw(RawVideoFormat::Nv12, width, height, fps);
        video_info.time_base = ffmpeg::Rational::new(1, fps as i32);

        let mut file = MP4File::init_with_faststart(
            "test",
            path.to_path_buf(),
            reserved_path,
            faststart,
            |o| {
                H264Encoder::builder(video_info)
                    .with_bpp(0.15)
                    .with_export_settings()
                    .with_encoder_priority_override(&["libx264"])
                    .build(o)
            },
            |o| {
                if !with_audio {
                    return None;
                }
                Some(
                    AACEncoder::init_for_export(test_audio_info(), o)
                        .map(|encoder| Box::new(encoder) as Box<dyn AudioEncoder + Send>)
                        .map_err(|error| Box::new(error) as Box<dyn std::error::Error>),
                )
            },
        )
        .unwrap();

        let audio_packets = if with_audio {
            ((u64::from(frame_count) * 48_000) / u64::from(fps)).div_ceil(1024) as usize
        } else {
            0
        };
        let mut next_audio = 0usize;
        for index in 0..frame_count {
            let frame = make_video_frame(index, width, height);
            file.queue_video_frame(frame, Duration::MAX).unwrap();
            let target_audio =
                (((u64::from(index) + 1) * 48_000) / u64::from(fps)).div_ceil(1024) as usize;
            while next_audio < target_audio.min(audio_packets) {
                file.queue_audio_frame(make_audio_frame(next_audio));
                next_audio += 1;
            }
        }
        while next_audio < audio_packets {
            file.queue_audio_frame(make_audio_frame(next_audio));
            next_audio += 1;
        }

        let res = file.finish().unwrap();
        res.video_finish.unwrap();
        res.audio_finish.unwrap();
    }

    #[test]
    fn estimate_reserved_moov_size_scales_linearly_and_caps_safely() {
        assert_eq!(
            estimate_reserved_moov_size(0, 0, None),
            RESERVED_MOOV_BASE_BYTES as u32
        );
        let one_sec_video_only = estimate_reserved_moov_size(30, 30, None);
        assert_eq!(one_sec_video_only, 8_192 + 30 * 48);
        assert!(one_sec_video_only < 16_384);

        let one_sec_av = estimate_reserved_moov_size(30, 30, Some(48_000));
        assert!(one_sec_av > one_sec_video_only);
        assert!(one_sec_av < 16_384);

        let ten_min_60fps_av = estimate_reserved_moov_size(36_000, 60, Some(48_000));
        let expected_audio_pkts = (36_000u64 * 48_000 / 60).div_ceil(1_024) + 16;
        assert_eq!(
            ten_min_60fps_av,
            (8_192 + 36_000 * 48 + expected_audio_pkts * 32) as u32
        );

        assert_eq!(
            estimate_reserved_moov_size(u64::MAX, 1, Some(48_000)),
            MAX_RESERVED_MOOV_SIZE
        );
    }

    #[test]
    fn reserved_moov_places_moov_before_mdat_and_matches_faststart_packets() {
        let dir = tempfile::tempdir().unwrap();
        for with_audio in [false, true] {
            let suffix = if with_audio { "av" } else { "v" };
            let baseline_path = dir.path().join(format!("baseline_{suffix}.mp4"));
            let reserved_path = dir.path().join(format!("reserved_{suffix}.mp4"));
            let frame_count = 90u32;
            let reserved_size = estimate_reserved_moov_size(
                u64::from(frame_count),
                30,
                with_audio.then_some(48_000),
            );

            encode_mp4(
                &baseline_path,
                None,
                Mp4Faststart::SecondPass,
                frame_count,
                with_audio,
            );
            encode_mp4(
                &reserved_path,
                None,
                Mp4Faststart::ReserveMoov(reserved_size),
                frame_count,
                with_audio,
            );

            let boxes = parse_top_level_boxes(&reserved_path);
            let moov_idx = boxes.iter().position(|b| &b.kind == b"moov").unwrap();
            let mdat_idx = boxes.iter().position(|b| &b.kind == b"mdat").unwrap();
            assert!(moov_idx < mdat_idx, "moov must precede mdat, got {boxes:?}");
            let padding_box = &boxes[moov_idx + 1];
            assert_eq!(&padding_box.kind, b"free");
            assert_eq!(
                boxes[moov_idx].size + padding_box.size,
                u64::from(reserved_size),
                "moov + free padding should exactly fill the reserved slot"
            );

            let baseline_packets = demux_all_packets(&baseline_path);
            let reserved_packets = demux_all_packets(&reserved_path);
            assert!(!baseline_packets.is_empty());
            assert_eq!(
                baseline_packets, reserved_packets,
                "demuxed packets must be 100% bit-exact for with_audio={with_audio}"
            );
        }
    }

    #[test]
    fn reserved_moov_overflow_falls_back_cleanly_to_faststart_without_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let baseline_path = dir.path().join("baseline.mp4");
        let frame_count = 90u32;
        encode_mp4(
            &baseline_path,
            None,
            Mp4Faststart::SecondPass,
            frame_count,
            true,
        );
        let baseline_packets = demux_all_packets(&baseline_path);

        for tiny_reserve in [0u32, 4, 8, 64, 1_500] {
            let overflow_path = dir.path().join(format!("overflow_{tiny_reserve}.mp4"));
            encode_mp4(
                &overflow_path,
                None,
                Mp4Faststart::ReserveMoov(tiny_reserve),
                frame_count,
                true,
            );

            let boxes = parse_top_level_boxes(&overflow_path);
            let moov_idx = boxes.iter().position(|b| &b.kind == b"moov").unwrap();
            let mdat_idx = boxes.iter().position(|b| &b.kind == b"mdat").unwrap();
            assert!(
                moov_idx < mdat_idx,
                "fallback must still place moov before mdat for reserve={tiny_reserve}: {boxes:?}"
            );
            if tiny_reserve >= MIN_RESERVED_MOOV_SIZE {
                assert_eq!(&boxes[moov_idx + 1].kind, b"free");
                assert_eq!(boxes[moov_idx + 1].size, u64::from(tiny_reserve));
            }

            let overflow_packets = demux_all_packets(&overflow_path);
            assert_eq!(
                baseline_packets, overflow_packets,
                "fallback output must be 100% bit-exact for reserve={tiny_reserve}"
            );
        }
    }

    #[test]
    fn reserved_moov_works_with_precreated_reserved_path() {
        let dir = tempfile::tempdir().unwrap();
        let baseline_path = dir.path().join("baseline.mp4");
        encode_mp4(&baseline_path, None, Mp4Faststart::SecondPass, 45, true);
        let baseline_packets = demux_all_packets(&baseline_path);

        for (name, mode) in [
            (
                "fit.tmp",
                Mp4Faststart::ReserveMoov(estimate_reserved_moov_size(45, 30, Some(48_000))),
            ),
            ("overflow.tmp", Mp4Faststart::ReserveMoov(64)),
        ] {
            let precreated = dir.path().join(name);
            std::fs::File::create(&precreated).unwrap();
            encode_mp4(&precreated, Some(&precreated), mode, 45, true);
            let boxes = parse_top_level_boxes(&precreated);
            let moov_idx = boxes.iter().position(|b| &b.kind == b"moov").unwrap();
            let mdat_idx = boxes.iter().position(|b| &b.kind == b"mdat").unwrap();
            assert!(moov_idx < mdat_idx, "{name}: {boxes:?}");
            assert_eq!(demux_all_packets(&precreated), baseline_packets);
        }
    }

    #[test]
    fn disabled_faststart_places_moov_after_mdat() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no_faststart.mp4");
        encode_mp4(&path, None, Mp4Faststart::Disabled, 30, false);
        let boxes = parse_top_level_boxes(&path);
        let moov_idx = boxes.iter().position(|b| &b.kind == b"moov").unwrap();
        let mdat_idx = boxes.iter().position(|b| &b.kind == b"mdat").unwrap();
        assert!(moov_idx > mdat_idx, "{boxes:?}");
    }

    #[test]
    fn zero_frame_reserved_moov_finishes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        for (name, reserve) in [("fit", 16_384u32), ("overflow", 16u32)] {
            let path = dir.path().join(format!("empty_{name}.mp4"));
            encode_mp4(&path, None, Mp4Faststart::ReserveMoov(reserve), 0, false);
            let boxes = parse_top_level_boxes(&path);
            let moov_idx = boxes.iter().position(|b| &b.kind == b"moov").unwrap();
            let mdat_idx = boxes.iter().position(|b| &b.kind == b"mdat").unwrap();
            assert!(moov_idx < mdat_idx, "{name}: {boxes:?}");
        }
    }

    #[test]
    fn direct_header_and_trailer_helpers_match_faststart() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut video_info = VideoInfo::from_raw(RawVideoFormat::Nv12, 160, 120, 30);
        video_info.time_base = ffmpeg::Rational::new(1, 30);

        let write_direct = |path: &Path, faststart: Mp4Faststart| {
            let mut output = format::output(path).unwrap();
            let mut encoder = H264Encoder::builder(video_info)
                .with_bpp(0.15)
                .with_export_settings()
                .with_encoder_priority_override(&["libx264"])
                .build(&mut output)
                .unwrap();
            let mut header = write_mp4_header(&mut output, faststart).unwrap();
            for index in 0..45u32 {
                let frame = make_video_frame(index, 160, 120);
                encoder
                    .queue_frame(frame, Duration::MAX, &mut output)
                    .unwrap();
            }
            encoder.flush(&mut output).unwrap();
            write_mp4_trailer(&mut output, &mut header).unwrap();
        };

        let baseline = dir.path().join("direct_baseline.mp4");
        let reserved = dir.path().join("direct_reserved.mp4");
        let overflow = dir.path().join("direct_overflow.mp4");

        write_direct(&baseline, Mp4Faststart::SecondPass);
        write_direct(
            &reserved,
            Mp4Faststart::ReserveMoov(estimate_reserved_moov_size(45, 30, None)),
        );
        write_direct(&overflow, Mp4Faststart::ReserveMoov(64));

        let baseline_packets = demux_all_packets(&baseline);
        for path in [&reserved, &overflow] {
            let boxes = parse_top_level_boxes(path);
            let moov_idx = boxes.iter().position(|b| &b.kind == b"moov").unwrap();
            let mdat_idx = boxes.iter().position(|b| &b.kind == b"mdat").unwrap();
            assert!(moov_idx < mdat_idx, "{path:?}: {boxes:?}");
            assert_eq!(demux_all_packets(path), baseline_packets);
        }
    }

    #[test]
    fn reserved_moov_with_b_frames_and_metadata_overflow_is_bit_exact() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let width = 160;
        let height = 120;
        let fps = 30u32;
        let frame_count = 90u32;
        let mut video_info = VideoInfo::from_raw(RawVideoFormat::Nv12, width, height, fps);
        video_info.time_base = ffmpeg::Rational::new(1, fps as i32);

        let encode_crf_with_metadata = |path: &Path,
                                        faststart: Mp4Faststart,
                                        comment_len: usize| {
            let mut output = format::output(path).unwrap();
            if comment_len > 0 {
                let comment = "x".repeat(comment_len);
                let mut metadata = ffmpeg::Dictionary::new();
                metadata.set("comment", &comment);
                output.set_metadata(metadata);
            }
            let mut encoder = H264Encoder::builder(video_info)
                .with_bpp(0.15)
                .with_export_settings()
                .with_crf(28)
                .with_encoder_priority_override(&["libx264"])
                .build(&mut output)
                .unwrap();
            let mut audio = AACEncoder::init_for_export(test_audio_info(), &mut output).unwrap();
            let mut header = write_mp4_header(&mut output, faststart).unwrap();

            let audio_packets =
                ((u64::from(frame_count) * 48_000) / u64::from(fps)).div_ceil(1024) as usize;
            let mut next_audio = 0usize;
            for index in 0..frame_count {
                let frame = make_video_frame(index, width, height);
                encoder
                    .queue_frame(frame, Duration::MAX, &mut output)
                    .unwrap();
                let target_audio =
                    (((u64::from(index) + 1) * 48_000) / u64::from(fps)).div_ceil(1024) as usize;
                while next_audio < target_audio.min(audio_packets) {
                    let _ =
                        audio.send_frame(make_audio_frame(next_audio), Duration::MAX, &mut output);
                    next_audio += 1;
                }
            }
            while next_audio < audio_packets {
                let _ = audio.send_frame(make_audio_frame(next_audio), Duration::MAX, &mut output);
                next_audio += 1;
            }
            encoder.flush(&mut output).unwrap();
            audio.flush(&mut output).unwrap();
            write_mp4_trailer(&mut output, &mut header).unwrap();
        };

        let baseline = dir.path().join("bframes_baseline.mp4");
        let reserved = dir.path().join("bframes_reserved.mp4");
        let metadata_overflow = dir.path().join("bframes_meta_overflow.mp4");
        let reserved_size = estimate_reserved_moov_size(u64::from(frame_count), fps, Some(48_000));

        encode_crf_with_metadata(&baseline, Mp4Faststart::SecondPass, 0);
        encode_crf_with_metadata(&reserved, Mp4Faststart::ReserveMoov(reserved_size), 0);
        encode_crf_with_metadata(
            &metadata_overflow,
            Mp4Faststart::ReserveMoov(reserved_size),
            32_768,
        );

        let baseline_packets = demux_all_packets(&baseline);
        assert!(
            baseline_packets
                .iter()
                .any(|pkt| pkt.stream == 0 && pkt.pts != pkt.dts),
            "CRF slow encode should produce B-frames with ctts offsets"
        );

        let reserved_boxes = parse_top_level_boxes(&reserved);
        let moov_idx = reserved_boxes
            .iter()
            .position(|b| &b.kind == b"moov")
            .unwrap();
        let mdat_idx = reserved_boxes
            .iter()
            .position(|b| &b.kind == b"mdat")
            .unwrap();
        assert!(moov_idx < mdat_idx, "{reserved_boxes:?}");
        assert_eq!(
            reserved_boxes[moov_idx].size + reserved_boxes[moov_idx + 1].size,
            u64::from(reserved_size)
        );
        assert_eq!(demux_all_packets(&reserved), baseline_packets);

        let overflow_boxes = parse_top_level_boxes(&metadata_overflow);
        let moov_idx = overflow_boxes
            .iter()
            .position(|b| &b.kind == b"moov")
            .unwrap();
        let mdat_idx = overflow_boxes
            .iter()
            .position(|b| &b.kind == b"mdat")
            .unwrap();
        assert!(moov_idx < mdat_idx, "{overflow_boxes:?}");
        assert_eq!(overflow_boxes[moov_idx + 1].size, u64::from(reserved_size));
        assert_eq!(demux_all_packets(&metadata_overflow), baseline_packets);
    }
}
