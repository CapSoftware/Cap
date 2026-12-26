use super::{KeepPlan, avformat, h264_bitrate, keep_stream_ineligibility};
use ffmpeg::ffi;
use std::sync::atomic::{AtomicBool, Ordering};

// VideoToolbox imports can alternate groups of 6 and 12 frames, averaging
// 10. A one-second group at 30 fps made random editor seeks a third slower.
const MAX_GOP_FRAMES: usize = 12;
const MAX_MEAN_GOP_FRAMES: usize = 10;

#[derive(Debug)]
pub(super) struct DisplayCopy {
    width: u32,
    height: u32,
    ticks: i64,
    keys: Vec<bool>,
}

impl DisplayCopy {
    pub fn plan(
        input: &avformat::context::Input,
        cancelled: Option<&AtomicBool>,
    ) -> Option<(u32, KeepPlan)> {
        let stream = input.streams().best(ffmpeg::media::Type::Video)?;
        if keep_stream_ineligibility(input, &stream, ffi::AVPixelFormat::AV_PIX_FMT_YUV420P)
            .is_some()
        {
            return None;
        }
        let parameters = stream.parameters();
        let info = unsafe { &*parameters.as_ptr() };
        let rate = stream.avg_frame_rate();
        let base = stream.time_base();
        if info.color_range != ffi::AVColorRange::AVCOL_RANGE_MPEG
            || info.color_space != ffi::AVColorSpace::AVCOL_SPC_BT709
            || info.color_trc != ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709
            || info.color_primaries != ffi::AVColorPrimaries::AVCOL_PRI_BT709
            || info.video_delay != 0
            || !matches!(
                info.profile,
                ffi::AV_PROFILE_H264_BASELINE
                    | ffi::AV_PROFILE_H264_CONSTRAINED_BASELINE
                    | ffi::AV_PROFILE_H264_MAIN
                    | ffi::AV_PROFILE_H264_HIGH
            )
            || !(1..=42).contains(&info.level)
            || info.width.max(info.height) > 1920
            || info.width.min(info.height) > 1080
            || info.bit_rate <= 0
            || info.bit_rate
                > h264_bitrate(
                    info.width as u32,
                    info.height as u32,
                    rate.numerator() as f32,
                ) as i64
            || rate.denominator() != 1
            || !matches!(rate.numerator(), 24 | 25 | 30 | 50 | 60)
            || stream.rate() != rate
            || base.numerator() != 1
            || base.denominator() <= 0
            || base.denominator() % rate.numerator() != 0
            || stream.start_time() != 0
        {
            return None;
        }
        let ticks = i64::from(base.denominator() / rate.numerator());
        let raw = unsafe { stream.as_ptr() };
        let count = unsafe { ffi::avformat_index_get_entries_count(raw) };
        if count <= 0
            || i64::from(count) != stream.frames()
            || stream.duration() != i64::from(count) * ticks
        {
            return None;
        }
        let mut keys = Vec::new();
        let mut last_key = None;
        let mut key_count = 0;
        for index in 0..count {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return None;
            }
            let entry = unsafe { ffi::avformat_index_get_entry(raw.cast_mut(), index).as_ref()? };
            if entry.timestamp != i64::from(index) * ticks {
                return None;
            }
            let key = entry.flags() & ffi::AVINDEX_KEYFRAME != 0;
            if key {
                last_key = Some(keys.len());
                key_count += 1;
            }
            if keys.len() - last_key? >= MAX_GOP_FRAMES {
                return None;
            }
            keys.push(key);
        }
        if keys.len() > key_count * MAX_MEAN_GOP_FRAMES {
            return None;
        }
        Some((
            rate.numerator() as u32,
            KeepPlan {
                stream_index: stream.index(),
                first_pts: 0,
                packets: keys.len() as u64,
                untagged_matrix: None,
                display: Some(Self {
                    width: info.width as u32,
                    height: info.height as u32,
                    ticks,
                    keys,
                }),
            },
        ))
    }

    pub fn accepts_packet(&self, packet: &ffmpeg::Packet, index: u64) -> bool {
        self.keys.get(index as usize) == Some(&packet.is_key())
            && packet.pts() == Some(index as i64 * self.ticks)
            && packet.dts() == packet.pts()
            && packet.duration() == self.ticks
            && packet.size() != 0
            && packet.side_data().next().is_none()
            && unsafe { (*ffmpeg::packet::Ref::as_ptr(packet)).flags } & ffi::AV_PKT_FLAG_DISCARD
                == 0
    }

    pub fn accepts_frame(&self, frame: &ffmpeg::frame::Video, index: u64) -> bool {
        let aspect = frame.aspect_ratio();
        self.keys.get(index as usize) == Some(&frame.is_key())
            && frame.pts() == Some(index as i64 * self.ticks)
            && frame.width() == self.width
            && frame.height() == self.height
            && !frame.is_interlaced()
            && unsafe { (*frame.as_ptr()).decode_error_flags } == 0
            && (aspect.numerator() == 0 || aspect.numerator() == aspect.denominator())
            && frame.format() == avformat::Pixel::YUV420P
            && frame.color_space() == ffmpeg::color::Space::BT709
            && frame.color_range() == ffmpeg::color::Range::MPEG
            && frame.color_primaries() == ffmpeg::color::Primaries::BT709
            && frame.color_transfer_characteristic() == ffmpeg::color::TransferCharacteristic::BT709
    }
}
