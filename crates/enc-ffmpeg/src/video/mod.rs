use std::ffi::CStr;
use std::ptr;

use ffmpeg::{format, frame, software::scaling::flag::Flags};

pub mod colour;
pub mod h264;
pub mod h264_packet;
pub mod hardware_crash;
pub mod hevc;
pub mod isolated_self_test;
mod packed_yuv;
pub mod prores;
#[cfg(windows)]
pub mod retired_encoder;
mod rgb_to_yuv;
pub mod standin;
#[cfg(target_os = "linux")]
pub mod vaapi;
#[cfg(target_os = "linux")]
pub use vaapi::decode_render_nodes as vaapi_decode_render_nodes;
#[cfg(target_os = "linux")]
pub use vaapi::render_nodes as vaapi_render_nodes;
#[cfg(target_os = "macos")]
pub mod videotoolbox_hw;

/// Hands an encoder the frame it takes: a GPU surface for encoders that only
/// encode those (VA-API), the software frame itself for every other.
#[derive(Default)]
pub(crate) struct HwUpload {
    #[cfg(target_os = "linux")]
    pub(crate) vaapi: Option<vaapi::VaapiFrames>,
}

impl HwUpload {
    pub(crate) fn frame<'a>(
        &'a mut self,
        frame: &'a frame::Video,
    ) -> Result<&'a frame::Video, ffmpeg::Error> {
        #[cfg(target_os = "linux")]
        if let Some(vaapi) = &mut self.vaapi {
            return vaapi.upload(frame);
        }
        Ok(frame)
    }
}

const MAX_HARDWARE_SCALER_THREADS: usize = 8;
const MAX_SOFTWARE_SCALER_THREADS: usize = 4;
const MIN_THREADED_SCALER_HEIGHT: u32 = 64;

pub(crate) fn has_simd_fast_path(
    src_format: format::Pixel,
    src_width: u32,
    src_height: u32,
    dst_format: format::Pixel,
    dst_width: u32,
    dst_height: u32,
) -> bool {
    packed_yuv::supports(
        src_format, src_width, src_height, dst_format, dst_width, dst_height,
    ) || rgb_to_yuv::supports(
        src_format, src_width, src_height, dst_format, dst_width, dst_height,
    )
}

pub(crate) fn scaler_thread_count(
    cores: usize,
    dst_height: u32,
    hardware_encoder: bool,
    has_simd_fast_path: bool,
) -> usize {
    if has_simd_fast_path || dst_height < MIN_THREADED_SCALER_HEIGHT || cores <= 1 {
        return 1;
    }
    if hardware_encoder {
        cores.min(MAX_HARDWARE_SCALER_THREADS)
    } else {
        (cores / 2).clamp(1, MAX_SOFTWARE_SCALER_THREADS)
    }
}

pub(crate) struct VideoScaler {
    context: *mut ffmpeg::ffi::SwsContext,
    src: (format::Pixel, u32, u32),
    dst: (format::Pixel, u32, u32),
}

// SAFETY: `VideoScaler` uniquely owns `context` and requires `&mut self` for
// every call into libswscale, so the context is never accessed concurrently.
unsafe impl Send for VideoScaler {}

impl Drop for VideoScaler {
    fn drop(&mut self) {
        unsafe {
            ffmpeg::ffi::sws_freeContext(self.context);
        }
    }
}

impl VideoScaler {
    pub(crate) fn new(
        src: (format::Pixel, u32, u32),
        dst: (format::Pixel, u32, u32),
        flags: Flags,
        threads: usize,
    ) -> Result<Self, ffmpeg::Error> {
        let context = unsafe { ffmpeg::ffi::sws_alloc_context() };
        if context.is_null() {
            return Err(ffmpeg::Error::Other {
                errno: ffmpeg::ffi::ENOMEM,
            });
        }
        let scaler = Self { context, src, dst };
        let (src_format, src_width, src_height) = src;
        let (dst_format, dst_width, dst_height) = dst;
        let options: [(&CStr, i64); 8] = [
            (c"srcw", i64::from(src_width)),
            (c"srch", i64::from(src_height)),
            (
                c"src_format",
                ffmpeg::ffi::AVPixelFormat::from(src_format) as i64,
            ),
            (c"dstw", i64::from(dst_width)),
            (c"dsth", i64::from(dst_height)),
            (
                c"dst_format",
                ffmpeg::ffi::AVPixelFormat::from(dst_format) as i64,
            ),
            (c"sws_flags", i64::from(flags.bits())),
            (c"threads", threads.max(1) as i64),
        ];
        for (name, value) in options {
            let status =
                unsafe { ffmpeg::ffi::av_opt_set_int(context.cast(), name.as_ptr(), value, 0) };
            if status < 0 {
                return Err(ffmpeg::Error::from(status));
            }
        }
        let status =
            unsafe { ffmpeg::ffi::sws_init_context(context, ptr::null_mut(), ptr::null_mut()) };
        if status < 0 {
            return Err(ffmpeg::Error::from(status));
        }
        Ok(scaler)
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut ffmpeg::ffi::SwsContext {
        self.context
    }

    pub(crate) fn run(
        &mut self,
        input: &frame::Video,
        output: &mut frame::Video,
    ) -> Result<(), ffmpeg::Error> {
        let (src_format, src_width, src_height) = self.src;
        if input.format() != src_format
            || input.width() != src_width
            || input.height() != src_height
        {
            return Err(ffmpeg::Error::InputChanged);
        }
        let (dst_format, dst_width, dst_height) = self.dst;
        unsafe {
            if output.is_empty() {
                output.alloc(dst_format, dst_width, dst_height);
            }
        }
        if output.format() != dst_format
            || output.width() != dst_width
            || output.height() != dst_height
        {
            return Err(ffmpeg::Error::OutputChanged);
        }
        let status = unsafe {
            let writable = ffmpeg::ffi::av_frame_make_writable(output.as_mut_ptr());
            if writable < 0 {
                return Err(ffmpeg::Error::from(writable));
            }
            ffmpeg::ffi::sws_scale_frame(self.context, output.as_mut_ptr(), input.as_ptr())
        };
        if status < 0 {
            return Err(ffmpeg::Error::from(status));
        }
        Ok(())
    }
}

pub(crate) trait FrameScaler {
    fn scale(&mut self, src: &frame::Video, dst: &mut frame::Video) -> Result<(), ffmpeg::Error>;
}

impl FrameScaler for VideoScaler {
    fn scale(&mut self, src: &frame::Video, dst: &mut frame::Video) -> Result<(), ffmpeg::Error> {
        self.run(src, dst)
    }
}

#[cfg(test)]
impl FrameScaler for ffmpeg::software::scaling::Context {
    fn scale(&mut self, src: &frame::Video, dst: &mut frame::Video) -> Result<(), ffmpeg::Error> {
        self.run(src, dst)
    }
}

pub(crate) fn convert_or_scale(
    src: &frame::Video,
    dst: &mut frame::Video,
    scaler: &mut impl FrameScaler,
) -> Result<(), ffmpeg::Error> {
    if packed_yuv::try_convert(src, dst) || rgb_to_yuv::try_convert(src, dst) {
        Ok(())
    } else {
        scaler.scale(src, dst)
    }
}

#[cfg(test)]
mod scaler_tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::PacketQueue;
    use ffmpeg::{Rational, format::Pixel};

    fn fill_pattern(frame: &mut frame::Video) {
        for plane in 0..frame.planes() {
            let height = frame.plane_height(plane) as usize;
            let stride = frame.stride(plane);
            let data = frame.data_mut(plane);
            for y in 0..height {
                for x in 0..stride {
                    data[y * stride + x] = ((x * 17 + y * 31 + plane * 73) & 0xFF) as u8;
                }
            }
        }
    }

    fn max_plane_diff(actual: &frame::Video, expected: &frame::Video) -> u8 {
        assert_eq!(actual.format(), expected.format());
        assert_eq!(actual.planes(), expected.planes());
        let mut max_diff = 0u8;
        for plane in 0..expected.planes() {
            let row_bytes = if expected.format() == Pixel::NV12 && plane == 1 {
                expected.width() as usize
            } else {
                expected.plane_width(plane) as usize
            };
            let height = expected.plane_height(plane) as usize;
            let a_stride = actual.stride(plane);
            let e_stride = expected.stride(plane);
            let a = actual.data(plane);
            let e = expected.data(plane);
            for y in 0..height {
                for x in 0..row_bytes {
                    max_diff = max_diff.max(a[y * a_stride + x].abs_diff(e[y * e_stride + x]));
                }
            }
        }
        max_diff
    }

    #[test]
    fn video_scaler_matches_swscale_context_across_thread_counts() {
        ffmpeg::init().unwrap();
        let cases = [
            (Pixel::BGRA, 320, 180, Pixel::NV12, 160, 90, Flags::BICUBIC),
            (Pixel::BGRA, 301, 199, Pixel::NV12, 300, 198, Flags::BICUBIC),
            (
                Pixel::BGRA,
                320,
                180,
                Pixel::YUV420P,
                320,
                180,
                Flags::FAST_BILINEAR,
            ),
            (
                Pixel::RGBA,
                257,
                145,
                Pixel::YUV420P,
                192,
                108,
                Flags::BICUBIC,
            ),
            (Pixel::NV12, 320, 180, Pixel::NV12, 240, 136, Flags::BICUBIC),
            (Pixel::NV12, 321, 181, Pixel::NV12, 320, 180, Flags::BICUBIC),
            (
                Pixel::UYVY422,
                320,
                180,
                Pixel::NV12,
                320,
                180,
                Flags::FAST_BILINEAR,
            ),
        ];
        for (sf, sw, sh, df, dw, dh, flags) in cases {
            let mut src = frame::Video::new(sf, sw, sh);
            assert!(!unsafe { (*src.as_ptr()).buf[0] }.is_null());
            fill_pattern(&mut src);

            let mut reference =
                ffmpeg::software::scaling::Context::get(sf, sw, sh, df, dw, dh, flags).unwrap();
            colour::use_bt709_for_rgb_input(&mut reference, sf, df).unwrap();
            let mut expected = frame::Video::new(df, dw, dh);
            reference.run(&src, &mut expected).unwrap();

            for threads in [1, 3, 8] {
                let mut scaler =
                    VideoScaler::new((sf, sw, sh), (df, dw, dh), flags, threads).unwrap();
                unsafe { colour::use_bt709_for_rgb_input_ptr(scaler.as_mut_ptr(), sf, df) }
                    .unwrap();
                let mut actual = frame::Video::new(df, dw, dh);
                scaler.run(&src, &mut actual).unwrap();
                assert_eq!(
                    max_plane_diff(&actual, &expected),
                    0,
                    "{sf:?} {sw}x{sh} -> {df:?} {dw}x{dh} ({flags:?}) threads={threads}"
                );
            }
        }
    }

    #[test]
    fn video_scaler_preserves_bt709_limited_range_with_multiple_threads() {
        ffmpeg::init().unwrap();
        let mut src = frame::Video::new(Pixel::BGRA, 128, 128);
        unsafe {
            (*src.as_mut_ptr()).color_range = ffmpeg::ffi::AVColorRange::AVCOL_RANGE_MPEG;
            (*src.as_mut_ptr()).colorspace = ffmpeg::ffi::AVColorSpace::AVCOL_SPC_BT470BG;
        }
        let stride = src.stride(0);
        for y in 0..128 {
            for x in 0..128 {
                let offset = y * stride + x * 4;
                src.data_mut(0)[offset..offset + 4].copy_from_slice(&[40, 40, 220, 255]);
            }
        }
        for dst_format in [Pixel::NV12, Pixel::YUV420P] {
            let mut scaler = VideoScaler::new(
                (Pixel::BGRA, 128, 128),
                (dst_format, 96, 96),
                Flags::BICUBIC,
                8,
            )
            .unwrap();
            unsafe {
                colour::use_bt709_for_rgb_input_ptr(scaler.as_mut_ptr(), Pixel::BGRA, dst_format)
            }
            .unwrap();
            let mut out = frame::Video::empty();
            scaler.run(&src, &mut out).unwrap();
            let (y, cb, cr) = if dst_format == Pixel::NV12 {
                (
                    out.data(0)[48 * out.stride(0) + 48],
                    out.data(1)[24 * out.stride(1) + 48],
                    out.data(1)[24 * out.stride(1) + 49],
                )
            } else {
                (
                    out.data(0)[48 * out.stride(0) + 48],
                    out.data(1)[24 * out.stride(1) + 24],
                    out.data(2)[24 * out.stride(2) + 24],
                )
            };
            assert!(
                y.abs_diff(83) <= 1 && cb.abs_diff(110) <= 1 && cr.abs_diff(207) <= 1,
                "{dst_format:?} got Y={y} Cb={cb} Cr={cr}"
            );
        }
    }

    #[test]
    fn video_scaler_rejects_mismatched_frames_and_handles_shared_output() {
        ffmpeg::init().unwrap();
        let mut scaler = VideoScaler::new(
            (Pixel::BGRA, 64, 64),
            (Pixel::NV12, 64, 64),
            Flags::FAST_BILINEAR,
            2,
        )
        .unwrap();
        let wrong_input = frame::Video::new(Pixel::BGRA, 32, 64);
        let mut dst = frame::Video::new(Pixel::NV12, 64, 64);
        assert!(matches!(
            scaler.run(&wrong_input, &mut dst),
            Err(ffmpeg::Error::InputChanged)
        ));
        let valid_input = frame::Video::new(Pixel::BGRA, 64, 64);
        let mut wrong_output = frame::Video::new(Pixel::YUV420P, 64, 64);
        assert!(matches!(
            scaler.run(&valid_input, &mut wrong_output),
            Err(ffmpeg::Error::OutputChanged)
        ));
        dst.data_mut(0).fill(0xAA);
        let original_ptr = dst.data(0).as_ptr();
        let mut shared = frame::Video::empty();
        unsafe {
            assert!(ffmpeg::ffi::av_frame_ref(shared.as_mut_ptr(), dst.as_ptr()) >= 0);
            assert_eq!(ffmpeg::ffi::av_frame_is_writable(dst.as_mut_ptr()), 0);
        }
        scaler.run(&valid_input, &mut dst).unwrap();
        assert_ne!(dst.data(0).as_ptr(), original_ptr);
        assert!(shared.data(0).iter().all(|&byte| byte == 0xAA));

        let mut unrefcounted = frame::Video::empty();
        unsafe {
            let raw = unrefcounted.as_mut_ptr();
            (*raw).format = ffmpeg::ffi::AVPixelFormat::from(Pixel::NV12) as i32;
            (*raw).width = 64;
            (*raw).height = 64;
            assert!((*raw).buf[0].is_null());
        }
        scaler.run(&valid_input, &mut unrefcounted).unwrap();
        assert!(!unsafe { (*unrefcounted.as_ptr()).buf[0] }.is_null());
    }

    #[test]
    fn scaler_thread_count_respects_encoder_kind_height_and_fast_path() {
        assert_eq!(scaler_thread_count(16, 1080, true, false), 8);
        assert_eq!(scaler_thread_count(6, 1080, true, false), 6);
        assert_eq!(scaler_thread_count(4, 1080, true, false), 4);
        assert_eq!(scaler_thread_count(16, 1080, false, false), 4);
        assert_eq!(scaler_thread_count(4, 1080, false, false), 2);
        assert_eq!(scaler_thread_count(2, 1080, false, false), 1);
        assert_eq!(scaler_thread_count(1, 1080, true, false), 1);
        assert_eq!(scaler_thread_count(16, 32, true, false), 1);
        assert_eq!(scaler_thread_count(16, 1080, true, true), 1);
    }

    #[test]
    #[ignore = "release timing bench, run with --ignored --nocapture"]
    fn bench_video_scaler_interleaved() {
        ffmpeg::init().unwrap();
        let cases = [
            (
                "BGRA 2560x1440->NV12 1920x1080 BICUBIC",
                Pixel::BGRA,
                2560u32,
                1440u32,
                Pixel::NV12,
                1920u32,
                1080u32,
                Flags::BICUBIC,
            ),
            (
                "BGRA 3840x2160->NV12 1920x1080 BICUBIC",
                Pixel::BGRA,
                3840,
                2160,
                Pixel::NV12,
                1920,
                1080,
                Flags::BICUBIC,
            ),
            (
                "BGRA 3440x1440->NV12 1920x804 BICUBIC",
                Pixel::BGRA,
                3440,
                1440,
                Pixel::NV12,
                1920,
                804,
                Flags::BICUBIC,
            ),
            (
                "NV12 5120x2880->NV12 4096x2304 BICUBIC",
                Pixel::NV12,
                5120,
                2880,
                Pixel::NV12,
                4096,
                2304,
                Flags::BICUBIC,
            ),
            (
                "BGRA 5120x2880->YUV420P 4096x2304 BICUBIC",
                Pixel::BGRA,
                5120,
                2880,
                Pixel::YUV420P,
                4096,
                2304,
                Flags::BICUBIC,
            ),
            (
                "BGRA 3024x1964->NV12 3024x1964 FAST_BIL",
                Pixel::BGRA,
                3024,
                1964,
                Pixel::NV12,
                3024,
                1964,
                Flags::FAST_BILINEAR,
            ),
        ];
        let warmup = 5usize;
        let runs = 31usize;
        for (label, sf, sw, sh, df, dw, dh, flags) in cases {
            let mut src = frame::Video::new(sf, sw, sh);
            fill_pattern(&mut src);
            let mut ctx_ref =
                ffmpeg::software::scaling::Context::get(sf, sw, sh, df, dw, dh, flags).unwrap();
            colour::use_bt709_for_rgb_input(&mut ctx_ref, sf, df).unwrap();
            let mut s1 = VideoScaler::new((sf, sw, sh), (df, dw, dh), flags, 1).unwrap();
            let mut s4 = VideoScaler::new((sf, sw, sh), (df, dw, dh), flags, 4).unwrap();
            let mut s8 = VideoScaler::new((sf, sw, sh), (df, dw, dh), flags, 8).unwrap();
            for s in [&mut s1, &mut s4, &mut s8] {
                unsafe { colour::use_bt709_for_rgb_input_ptr(s.as_mut_ptr(), sf, df) }.unwrap();
            }
            let mut d_ref = frame::Video::new(df, dw, dh);
            let mut d1 = frame::Video::new(df, dw, dh);
            let mut d4 = frame::Video::new(df, dw, dh);
            let mut d8 = frame::Video::new(df, dw, dh);
            for _ in 0..warmup {
                ctx_ref.run(&src, &mut d_ref).unwrap();
                s1.run(&src, &mut d1).unwrap();
                s4.run(&src, &mut d4).unwrap();
                s8.run(&src, &mut d8).unwrap();
            }
            let mut t_ref = Vec::with_capacity(runs);
            let mut t1 = Vec::with_capacity(runs);
            let mut t4 = Vec::with_capacity(runs);
            let mut t8 = Vec::with_capacity(runs);
            for _ in 0..runs {
                let t = Instant::now();
                ctx_ref.run(&src, &mut d_ref).unwrap();
                t_ref.push(t.elapsed().as_secs_f64() * 1000.0);
                let t = Instant::now();
                s1.run(&src, &mut d1).unwrap();
                t1.push(t.elapsed().as_secs_f64() * 1000.0);
                let t = Instant::now();
                s4.run(&src, &mut d4).unwrap();
                t4.push(t.elapsed().as_secs_f64() * 1000.0);
                let t = Instant::now();
                s8.run(&src, &mut d8).unwrap();
                t8.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let stats = |mut v: Vec<f64>| {
                v.sort_by(f64::total_cmp);
                (v[v.len() / 2], v[0], v[v.len() - 1])
            };
            let (rm, rlo, rhi) = stats(t_ref);
            let (m1, _, _) = stats(t1);
            let (m4, lo4, hi4) = stats(t4);
            let (m8, lo8, hi8) = stats(t8);
            println!(
                "{label}\n  ref={rm:.2}ms [{rlo:.2}..{rhi:.2}]  1T={m1:.2}ms  4T={m4:.2}ms [{lo4:.2}..{hi4:.2}] ({:.2}x)  8T={m8:.2}ms [{lo8:.2}..{hi8:.2}] ({:.2}x)  diff={}",
                rm / m4,
                rm / m8,
                max_plane_diff(&d8, &d_ref),
            );
        }

        for (codecs, label, sf, sw, sh, dw, dh, frames) in [
            (
                &["h264_videotoolbox"][..],
                "VT BGRA 2560x1440->1920x1080",
                Pixel::BGRA,
                2560u32,
                1440u32,
                1920u32,
                1080u32,
                60u64,
            ),
            (
                &["h264_videotoolbox"][..],
                "VT BGRA 3840x2160->1920x1080",
                Pixel::BGRA,
                3840,
                2160,
                1920,
                1080,
                60,
            ),
            (
                &["h264_videotoolbox"][..],
                "VT NV12 5120x2880->4096x2304",
                Pixel::NV12,
                5120,
                2880,
                4096,
                2304,
                30,
            ),
            (
                &["libx264"][..],
                "x264 BGRA 2560x1440->1920x1080",
                Pixel::BGRA,
                2560,
                1440,
                1920,
                1080,
                60,
            ),
        ] {
            let codec = codecs[0];
            if ffmpeg::codec::encoder::find_by_name(codec).is_none() {
                continue;
            }
            let mut src = frame::Video::new(sf, sw, sh);
            fill_pattern(&mut src);
            let mut run_encode = |threads: usize| -> f64 {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("out.mp4");
                let mut output = ffmpeg::format::output_as(&path, "mp4").unwrap();
                let info = cap_media_info::VideoInfo::from_raw_ffmpeg(sf, sw, sh, 30);
                let mut enc = h264::H264Encoder::builder(info)
                    .with_output_size(dw, dh)
                    .unwrap()
                    .with_preset(h264::H264Preset::Ultrafast)
                    .with_encoder_priority_override(codecs)
                    .build(&mut output)
                    .unwrap();
                let dst_fmt = if codec == "libx264" {
                    Pixel::YUV420P
                } else {
                    Pixel::NV12
                };
                let mut custom =
                    VideoScaler::new((sf, sw, sh), (dst_fmt, dw, dh), Flags::BICUBIC, threads)
                        .unwrap();
                unsafe { colour::use_bt709_for_rgb_input_ptr(custom.as_mut_ptr(), sf, dst_fmt) }
                    .unwrap();
                enc.replace_converter_for_test(custom);
                let mut sink = PacketQueue::new(Rational(1, 90_000));
                let mut converted = None;
                let t = Instant::now();
                for i in 0..frames {
                    enc.queue_frame_reusable(
                        &mut src,
                        &mut converted,
                        Duration::from_nanos(i * 1_000_000_000 / 30),
                        &mut sink,
                    )
                    .unwrap();
                }
                enc.flush_to(&mut sink).unwrap();
                t.elapsed().as_secs_f64() * 1000.0
            };
            let _ = run_encode(1);
            let mut e1 = Vec::new();
            let mut e4 = Vec::new();
            let mut e8 = Vec::new();
            for _ in 0..5 {
                e1.push(run_encode(1));
                e4.push(run_encode(4));
                e8.push(run_encode(8));
            }
            let med = |mut v: Vec<f64>| {
                v.sort_by(f64::total_cmp);
                (v[v.len() / 2], v[0], v[v.len() - 1])
            };
            let (m1, lo1, hi1) = med(e1);
            let (m4, lo4, hi4) = med(e4);
            let (m8, lo8, hi8) = med(e8);
            println!(
                "{label} ({frames}f)\n  1T={m1:.1}ms [{lo1:.1}..{hi1:.1}]  4T={m4:.1}ms [{lo4:.1}..{hi4:.1}] ({:.2}x)  8T={m8:.1}ms [{lo8:.1}..{hi8:.1}] ({:.2}x)",
                m1 / m4,
                m1 / m8,
            );
        }
    }
}
