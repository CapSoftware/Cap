#![allow(dead_code)]

use std::sync::{Arc, Mutex, PoisonError};

use ffmpeg::{format, frame, software};

use crate::cpu_yuv::YuvMatrix;

/// Spare packed YUV and RGBA planes for one software decoder.
///
/// A seek drops the whole cache at once; the cap keeps that from retaining
/// every frame's buffer.
pub(crate) struct PlanePool {
    spare: Mutex<Vec<Vec<u8>>>,
}

const MAX_SPARE_PACKED_PLANES: usize = 2;
const MAX_SPARE_PLANE_BYTES: usize = super::FULL_CHROMA_MAX_PIXELS * 4;

impl PlanePool {
    pub(crate) fn new() -> Self {
        Self {
            spare: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn take(&self, min_capacity: usize) -> Vec<u8> {
        if min_capacity == 0 {
            return Vec::new();
        }
        let mut spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner);
        let index = spare
            .iter()
            .enumerate()
            .filter(|(_, buf)| buf.capacity() >= min_capacity)
            .min_by_key(|(_, buf)| buf.capacity())
            .map(|(index, _)| index);
        if let Some(index) = index {
            let mut buf = spare.swap_remove(index);
            buf.clear();
            buf
        } else {
            drop(spare);
            Vec::with_capacity(min_capacity)
        }
    }

    pub(crate) fn recycle(&self, mut buf: Vec<u8>) {
        if buf.capacity() == 0 || buf.capacity() > MAX_SPARE_PLANE_BYTES {
            return;
        }
        buf.clear();
        let mut spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner);
        if spare.len() < MAX_SPARE_PACKED_PLANES {
            spare.push(buf);
            return;
        }
        let Some(index) = spare
            .iter()
            .enumerate()
            .min_by_key(|(_, existing)| existing.capacity())
            .map(|(index, _)| index)
        else {
            return;
        };
        if spare[index].capacity() < buf.capacity() {
            spare.swap_remove(index);
            spare.push(buf);
        }
    }

    #[cfg(test)]
    pub(crate) fn spare_count(&self) -> usize {
        self.spare
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

pub struct FrameConverter {
    scaler: Option<ScalerState>,
    rgba_frame: frame::Video,
    planes: Arc<PlanePool>,
}

struct ScalerState {
    context: FrameScaler,
    input_format: format::Pixel,
    matrix: YuvMatrix,
    width: u32,
    height: u32,
}

struct FrameScaler {
    context: *mut ffmpeg::ffi::SwsContext,
}

// SAFETY: `SwsContext` is only accessed through `&mut self` (including its
// internal slice-threading pool, which synchronizes before returning).
unsafe impl Send for FrameScaler {}

impl Drop for FrameScaler {
    fn drop(&mut self) {
        unsafe { ffmpeg::ffi::sws_freeContext(self.context) };
    }
}

unsafe extern "C" fn noop_buffer_free(_opaque: *mut std::ffi::c_void, _data: *mut u8) {}

fn is_planar_8bit_420_or_422(format: format::Pixel) -> bool {
    matches!(
        format,
        format::Pixel::YUV420P
            | format::Pixel::YUVJ420P
            | format::Pixel::YUV422P
            | format::Pixel::YUVJ422P
    )
}

fn can_write_direct_rgba(width: u32) -> bool {
    // FFmpeg 7.1's unscaled 8-bit yuv2rgb fast path requires 16-pixel-aligned
    // rows when given a tightly packed output buffer; narrower widths can skip
    // trailing columns or write past the end of the row.
    width.is_multiple_of(16)
}

fn vertical_chroma_align(format: format::Pixel) -> usize {
    format
        .descriptor()
        .map_or(1, |descriptor| 1usize << descriptor.log2_chroma_h())
}

fn clamp_scaler_threads(
    input_format: format::Pixel,
    width: u32,
    height: u32,
    max_threads: usize,
) -> i64 {
    if u64::from(width) * u64::from(height) < 128 * 128 {
        return 1;
    }
    // FFmpeg 7.1's slice-threaded 8-bit planar yuv2rgb produces slice-boundary
    // mismatches when the width is not a multiple of 16 (e.g. 1366x768).
    if is_planar_8bit_420_or_422(input_format) && !width.is_multiple_of(16) {
        return 1;
    }
    let max_threads = max_threads.clamp(1, 8);
    // Multi-threaded sws_scale_frame can corrupt vertically subsampled formats
    // when per-thread slice heights split chroma rows unevenly (e.g. 1080p at
    // 8 threads or 3024x1964 at 4).
    let align = vertical_chroma_align(input_format);
    if align <= 1 {
        return max_threads as i64;
    }
    let height = height as usize;
    (1..=max_threads)
        .rev()
        .find(|&threads| height.is_multiple_of(threads * align))
        .unwrap_or(1) as i64
}

fn scaler_thread_count(input_format: format::Pixel, width: u32, height: u32) -> i64 {
    let max_threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    clamp_scaler_threads(input_format, width, height, max_threads)
}

impl FrameScaler {
    fn new(
        input_format: format::Pixel,
        width: u32,
        height: u32,
        flags: software::scaling::Flags,
        matrix: YuvMatrix,
    ) -> Result<Self, ffmpeg::Error> {
        let threads = scaler_thread_count(input_format, width, height);
        Self::new_with_threads(input_format, width, height, flags, matrix, threads)
    }

    fn new_with_threads(
        input_format: format::Pixel,
        width: u32,
        height: u32,
        flags: software::scaling::Flags,
        matrix: YuvMatrix,
        threads: i64,
    ) -> Result<Self, ffmpeg::Error> {
        let context = unsafe { ffmpeg::ffi::sws_alloc_context() };
        if context.is_null() {
            return Err(ffmpeg::Error::Other {
                errno: ffmpeg::ffi::ENOMEM,
            });
        }
        let scaler = Self { context };
        let options: [(&std::ffi::CStr, i64); 8] = [
            (c"srcw", i64::from(width)),
            (c"srch", i64::from(height)),
            (
                c"src_format",
                ffmpeg::ffi::AVPixelFormat::from(input_format) as i64,
            ),
            (c"dstw", i64::from(width)),
            (c"dsth", i64::from(height)),
            (
                c"dst_format",
                ffmpeg::ffi::AVPixelFormat::from(format::Pixel::RGBA) as i64,
            ),
            (c"sws_flags", i64::from(flags.bits())),
            (c"threads", threads),
        ];
        for (name, value) in options {
            let status =
                unsafe { ffmpeg::ffi::av_opt_set_int(context.cast(), name.as_ptr(), value, 0) };
            if status < 0 {
                return Err(ffmpeg::Error::from(status));
            }
        }
        let status = unsafe {
            ffmpeg::ffi::sws_init_context(context, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if status < 0 {
            return Err(ffmpeg::Error::from(status));
        }
        if matrix == YuvMatrix::Bt709 {
            use_bt709_source(context);
        }
        Ok(scaler)
    }

    fn run_into_frame(
        &mut self,
        source: &frame::Video,
        dst: &mut frame::Video,
    ) -> Result<(), ffmpeg::Error> {
        let status = unsafe { ffmpeg::ffi::av_frame_make_writable(dst.as_mut_ptr()) };
        if status < 0 {
            return Err(ffmpeg::Error::from(status));
        }
        let status = unsafe {
            ffmpeg::ffi::sws_scale_frame(self.context, dst.as_mut_ptr(), source.as_ptr())
        };
        if status < 0 {
            return Err(ffmpeg::Error::from(status));
        }
        Ok(())
    }

    fn run_into_vec(
        &mut self,
        source: &frame::Video,
        output: &mut Vec<u8>,
        width: u32,
        height: u32,
    ) -> Result<(), ffmpeg::Error> {
        let row_bytes = (width as usize)
            .checked_mul(4)
            .expect("RGBA row bytes overflow");
        let total = row_bytes
            .checked_mul(height as usize)
            .expect("RGBA frame bytes overflow");
        let linesize = i32::try_from(row_bytes).expect("RGBA linesize exceeds i32::MAX");
        output.clear();
        if total == 0 {
            return Ok(());
        }
        output.reserve(total);

        let mut dst = frame::Video::empty();
        // SAFETY: `output` stays alive and unmoved for the entire lifetime of
        // `dst`; `av_frame_unref` releases the non-owning buffer wrapper before
        // returning (and `dst` drops before `output` on unwind).
        let result = unsafe {
            let orig_ptr = output.as_mut_ptr();
            let buf_ref = ffmpeg::ffi::av_buffer_create(
                orig_ptr,
                total,
                Some(noop_buffer_free),
                std::ptr::null_mut(),
                0,
            );
            if buf_ref.is_null() {
                return Err(ffmpeg::Error::Other {
                    errno: ffmpeg::ffi::ENOMEM,
                });
            }
            let raw = dst.as_mut_ptr();
            (*raw).buf[0] = buf_ref;
            (*raw).data[0] = orig_ptr;
            (*raw).linesize[0] = linesize;
            (*raw).width = width as i32;
            (*raw).height = height as i32;
            (*raw).format = ffmpeg::ffi::AVPixelFormat::from(format::Pixel::RGBA) as i32;

            let status = ffmpeg::ffi::sws_scale_frame(self.context, raw, source.as_ptr());
            if status >= 0 {
                let active_buf = (*raw).buf[0];
                let same_ptr = !active_buf.is_null() && (*raw).data[0] == orig_ptr;
                if same_ptr {
                    assert_eq!(
                        ffmpeg::ffi::av_buffer_get_ref_count(active_buf),
                        1,
                        "sws_scale_frame retained a reference to output buffer"
                    );
                    output.set_len(total);
                } else {
                    let stride = usize::try_from((*raw).linesize[0])
                        .expect("sws_scale_frame produced non-positive linesize");
                    let data = std::slice::from_raw_parts((*raw).data[0], stride * height as usize);
                    fill_rgba_plane(output, data, stride, width as usize, height as usize);
                }
            }
            ffmpeg::ffi::av_frame_unref(raw);
            status
        };
        if result < 0 {
            return Err(ffmpeg::Error::from(result));
        }
        Ok(())
    }
}

impl FrameConverter {
    pub fn new() -> Self {
        Self {
            scaler: None,
            rgba_frame: frame::Video::empty(),
            planes: Arc::new(PlanePool::new()),
        }
    }

    pub(crate) fn plane_pool(&self) -> &Arc<PlanePool> {
        &self.planes
    }

    pub fn convert(&mut self, frame: &mut frame::Video) -> Vec<u8> {
        if frame.format() == format::Pixel::RGBA {
            let width = frame.width() as usize;
            let height = frame.height() as usize;
            let stride = frame.stride(0);

            return copy_rgba_plane_pooled(&self.planes, frame.data(0), stride, width, height);
        }

        // swscale's exact 4:4:4 path took more time than decoding the frame.
        if frame.format() == format::Pixel::YUV444P
            && frame.color_range() != ffmpeg::color::Range::JPEG
            && within_full_chroma_limit(frame.width(), frame.height())
        {
            let (width, height) = (frame.width() as usize, frame.height() as usize);
            let mut output = self.planes.take(width * height * 4);
            output.resize(width * height * 4, 0);
            crate::cpu_yuv::yuv444p_to_rgba_with_matrix(
                [0, 1, 2].map(|plane| (frame.data(plane), frame.stride(plane))),
                width,
                height,
                &mut output,
                YuvMatrix::from_color_space(frame.color_space()),
            );
            return output;
        }

        let width = frame.width();
        let height = frame.height();

        self.ensure_scaler(
            frame.format(),
            YuvMatrix::from_color_space(frame.color_space()),
            width,
            height,
        );

        if can_write_direct_rgba(width) {
            let mut output = self.planes.take(width as usize * height as usize * 4);
            self.scaler
                .as_mut()
                .expect("scaler must be initialised")
                .context
                .run_into_vec(frame, &mut output, width, height)
                .expect("frame conversion should succeed");
            return output;
        }

        self.ensure_rgba_frame(width, height);
        {
            let rgba_frame = &mut self.rgba_frame;
            self.scaler
                .as_mut()
                .expect("scaler must be initialised")
                .context
                .run_into_frame(frame, rgba_frame)
                .expect("frame conversion should succeed");
        }
        let rgba_frame = &self.rgba_frame;
        copy_rgba_plane_pooled(
            &self.planes,
            rgba_frame.data(0),
            rgba_frame.stride(0),
            rgba_frame.width() as usize,
            rgba_frame.height() as usize,
        )
    }

    fn ensure_rgba_frame(&mut self, width: u32, height: u32) {
        if self.rgba_frame.width() != width || self.rgba_frame.height() != height {
            self.rgba_frame = frame::Video::new(format::Pixel::RGBA, width, height);
        }
    }

    fn ensure_scaler(
        &mut self,
        input_format: format::Pixel,
        matrix: YuvMatrix,
        width: u32,
        height: u32,
    ) {
        let needs_new = self.scaler.as_ref().is_none_or(|state| {
            state.input_format != input_format
                || state.matrix != matrix
                || state.width != width
                || state.height != height
        });

        if needs_new {
            // FAST_BILINEAR makes swscale skip work on chroma it treats as
            // subsampled, which blurs and shifts full-resolution chroma
            // (a 4:4:4 import drops from 53.9 to 35.8 dB against its source).
            // BILINEAR converts it exactly; other layouts, and frames above
            // the full-chroma limit, keep the flags they always had.
            let flags = scaler_flags(input_format, width, height);
            let context = FrameScaler::new(input_format, width, height, flags, matrix)
                .expect("failed to create frame scaler");
            self.scaler = Some(ScalerState {
                context,
                input_format,
                matrix,
                width,
                height,
            });
        }
    }
}

fn within_full_chroma_limit(width: u32, height: u32) -> bool {
    width as usize * height as usize <= super::FULL_CHROMA_MAX_PIXELS
}

fn scaler_flags(input_format: format::Pixel, width: u32, height: u32) -> software::scaling::Flags {
    if format_has_full_chroma(input_format) && within_full_chroma_limit(width, height) {
        software::scaling::Flags::BILINEAR
    } else {
        software::scaling::Flags::FAST_BILINEAR
    }
}

fn format_has_full_chroma(input_format: format::Pixel) -> bool {
    input_format.descriptor().is_some_and(|descriptor| {
        descriptor.nb_components() >= 3
            && descriptor.log2_chroma_w() == 0
            && descriptor.log2_chroma_h() == 0
            && !is_rgb(input_format)
    })
}

fn is_rgb(input_format: format::Pixel) -> bool {
    input_format.descriptor().is_some_and(|descriptor| unsafe {
        (*descriptor.as_ptr()).flags & ffmpeg::ffi::AV_PIX_FMT_FLAG_RGB as u64 != 0
    })
}

/// swscale converts YUV with BT.601 unless told otherwise: switch the source
/// matrix to BT.709 and keep the ranges and adjustments it chose.
fn use_bt709_source(context: *mut ffmpeg::ffi::SwsContext) {
    unsafe {
        let mut inv_table = std::ptr::null_mut();
        let mut table = std::ptr::null_mut();
        let (mut src_range, mut dst_range) = (0, 0);
        let (mut brightness, mut contrast, mut saturation) = (0, 0, 0);
        if ffmpeg::ffi::sws_getColorspaceDetails(
            context,
            &mut inv_table,
            &mut src_range,
            &mut table,
            &mut dst_range,
            &mut brightness,
            &mut contrast,
            &mut saturation,
        ) < 0
        {
            return;
        }
        let bt709 = ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709);
        ffmpeg::ffi::sws_setColorspaceDetails(
            context, bt709, src_range, table, dst_range, brightness, contrast, saturation,
        );
    }
}

pub fn copy_rgba_plane(data: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
    let mut frame_buffer = Vec::with_capacity(width * 4 * height);
    fill_rgba_plane(&mut frame_buffer, data, stride, width, height);
    frame_buffer
}

fn copy_rgba_plane_pooled(
    pool: &PlanePool,
    data: &[u8],
    stride: usize,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let mut frame_buffer = pool.take(width * 4 * height);
    fill_rgba_plane(&mut frame_buffer, data, stride, width, height);
    frame_buffer
}

fn fill_rgba_plane(
    frame_buffer: &mut Vec<u8>,
    data: &[u8],
    stride: usize,
    width: usize,
    height: usize,
) {
    debug_assert!(stride >= width * 4, "stride too small for RGBA frame");

    let row_len = width * 4;
    let total = row_len * height;
    frame_buffer.clear();

    if stride == row_len && data.len() >= total {
        frame_buffer.extend_from_slice(&data[..total]);
        return;
    }

    for row in data.chunks(stride).take(height) {
        frame_buffer.extend_from_slice(&row[..row_len]);
    }
}

#[cfg(target_os = "macos")]
pub fn copy_bgra_to_rgba(data: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
    debug_assert!(stride >= width * 4, "stride too small for BGRA frame");

    let row_len = width * 4;
    let total = row_len * height;
    let mut frame_buffer = vec![0u8; total];

    let mut dst_offset = 0;
    for row in data.chunks(stride).take(height) {
        let src = &row[..row_len];
        let dst = &mut frame_buffer[dst_offset..dst_offset + row_len];

        for (d, s) in dst.chunks_exact_mut(32).zip(src.chunks_exact(32)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
            d[4] = s[6];
            d[5] = s[5];
            d[6] = s[4];
            d[7] = s[7];
            d[8] = s[10];
            d[9] = s[9];
            d[10] = s[8];
            d[11] = s[11];
            d[12] = s[14];
            d[13] = s[13];
            d[14] = s[12];
            d[15] = s[15];
            d[16] = s[18];
            d[17] = s[17];
            d[18] = s[16];
            d[19] = s[19];
            d[20] = s[22];
            d[21] = s[21];
            d[22] = s[20];
            d[23] = s[23];
            d[24] = s[26];
            d[25] = s[25];
            d[26] = s[24];
            d[27] = s[27];
            d[28] = s[30];
            d[29] = s[29];
            d[30] = s[28];
            d[31] = s[31];
        }

        let processed = (row_len / 32) * 32;
        for (d, s) in dst[processed..]
            .chunks_exact_mut(4)
            .zip(src[processed..].chunks_exact(4))
        {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }

        dst_offset += row_len;
    }

    frame_buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_copy_drops_stride_padding() {
        let mut data = vec![0u8; 24];
        data[..8].fill(1);
        data[12..20].fill(2);
        let out = copy_rgba_plane(&data, 12, 2, 2);
        assert_eq!(out.len(), 16);
        assert_eq!(&out[..8], &[1; 8]);
        assert_eq!(&out[8..], &[2; 8]);
    }

    #[test]
    fn pooled_rgba_copy_reuses_the_released_buffer() {
        let pool = PlanePool::new();
        let pixels = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let first = copy_rgba_plane_pooled(&pool, &pixels, 8, 2, 1);
        let ptr = first.as_ptr();
        let capacity = first.capacity();
        pool.recycle(first);
        let second = copy_rgba_plane_pooled(&pool, &pixels, 8, 2, 1);
        assert_eq!(second.as_ptr(), ptr);
        assert_eq!(second.capacity(), capacity);
        assert_eq!(second, pixels);
    }

    #[test]
    fn live_rgba_buffer_is_not_handed_out_again() {
        let pool = PlanePool::new();
        let pixels = [9u8; 8];
        let first = copy_rgba_plane_pooled(&pool, &pixels, 8, 2, 1);
        let ptr = first.as_ptr();
        let second = copy_rgba_plane_pooled(&pool, &pixels, 8, 2, 1);
        assert_ne!(second.as_ptr(), ptr);
        assert_eq!(first, pixels);
    }

    #[test]
    fn full_chroma_frames_keep_every_column_of_chroma() {
        ffmpeg::init().unwrap();
        let (width, height) = (64u32, 8u32);
        let mut source = frame::Video::new(format::Pixel::YUV444P, width, height);
        let chroma = |x: usize| -> (u8, u8) { if x % 2 == 0 { (60, 200) } else { (200, 60) } };
        for plane in 0..3 {
            let stride = source.stride(plane);
            let data = source.data_mut(plane);
            for y in 0..height as usize {
                for x in 0..width as usize {
                    data[y * stride + x] = match plane {
                        0 => 120,
                        1 => chroma(x).0,
                        _ => chroma(x).1,
                    };
                }
            }
        }
        let rgba = FrameConverter::new().convert(&mut source);
        for x in 0..width as usize {
            let (cb, cr) = chroma(x);
            let expected =
                YuvMatrix::Bt601.ycbcr_to_rgb(120 - 16, i32::from(cb) - 128, i32::from(cr) - 128);
            let actual = &rgba[x * 4..x * 4 + 3];
            for channel in 0..3 {
                assert!(
                    actual[channel].abs_diff(expected[channel]) <= 2,
                    "column {x}: {actual:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn spare_planes_are_capped_and_prefer_a_fit() {
        let pool = PlanePool::new();
        for size in [32, 64, 128, 256] {
            pool.recycle(Vec::with_capacity(size));
        }
        assert_eq!(pool.spare_count(), MAX_SPARE_PACKED_PLANES);
        let taken = pool.take(200);
        assert!(taken.capacity() >= 200);
        assert_eq!(pool.spare_count(), 1);
    }

    #[test]
    fn full_chroma_frames_above_the_limit_convert_as_before() {
        ffmpeg::init().unwrap();
        use software::scaling::Flags;
        assert_eq!(
            scaler_flags(format::Pixel::YUV444P, 8000, 5000),
            Flags::BILINEAR
        );
        assert_eq!(
            scaler_flags(format::Pixel::YUV444P, 8002, 5000),
            Flags::FAST_BILINEAR
        );
        assert_eq!(
            scaler_flags(format::Pixel::YUV420P, 8000, 5000),
            Flags::FAST_BILINEAR
        );
        for ((width, height), fast_path) in [((8000, 5000), true), ((8002, 5000), false)] {
            let mut converter = FrameConverter::new();
            let mut source = frame::Video::new(format::Pixel::YUV444P, width, height);
            source.set_color_range(ffmpeg::color::Range::MPEG);
            for plane in 0..3 {
                source
                    .data_mut(plane)
                    .fill(if plane == 0 { 120 } else { 128 });
            }
            let rgba = converter.convert(&mut source);
            assert_eq!(rgba.len(), width as usize * height as usize * 4);
            assert_eq!(converter.scaler.is_none(), fast_path, "{width}x{height}");
        }
    }

    #[test]
    fn spare_planes_never_keep_a_buffer_above_the_frame_limit() {
        let limit = MAX_SPARE_PLANE_BYTES;
        let pool = PlanePool::new();
        pool.recycle(Vec::with_capacity(limit + 1));
        assert_eq!(pool.spare_count(), 0);
        pool.recycle(Vec::with_capacity(limit));
        assert_eq!(pool.spare_count(), 1);
    }

    fn reference_convert(source: &frame::Video) -> Vec<u8> {
        let (width, height) = (source.width(), source.height());
        let flags = scaler_flags(source.format(), width, height);
        let mut context = software::scaling::Context::get(
            source.format(),
            width,
            height,
            format::Pixel::RGBA,
            width,
            height,
            flags,
        )
        .unwrap();
        if YuvMatrix::from_color_space(source.color_space()) == YuvMatrix::Bt709 {
            unsafe { use_bt709_source(context.as_mut_ptr()) };
        }
        let mut rgba = frame::Video::new(format::Pixel::RGBA, width, height);
        context.run(source, &mut rgba).unwrap();
        copy_rgba_plane(
            rgba.data(0),
            rgba.stride(0),
            width as usize,
            height as usize,
        )
    }

    fn fill_test_frame(frame: &mut frame::Video, fmt: format::Pixel, seed: usize) {
        let is_10bit = matches!(fmt, format::Pixel::YUV420P10LE | format::Pixel::P010LE);
        for plane in 0..frame.planes() {
            let data = frame.data_mut(plane);
            if is_10bit {
                for (i, ch) in data.chunks_exact_mut(2).enumerate() {
                    let v = if fmt == format::Pixel::P010LE {
                        (((i * 37 + plane * 73 + seed) % 900) as u16) << 6
                    } else {
                        ((i * 37 + plane * 73 + seed) % 940) as u16
                    };
                    ch.copy_from_slice(&v.to_le_bytes());
                }
            } else {
                for (i, b) in data.iter_mut().enumerate() {
                    *b = ((i * 37 + plane * 73 + seed) & 0xff) as u8;
                }
            }
        }
    }

    #[test]
    fn threaded_direct_scaler_matches_swscale_across_formats_and_sizes() {
        ffmpeg::init().unwrap();
        let cases = [
            (
                format::Pixel::NV12,
                320,
                180,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT709,
            ),
            (
                format::Pixel::YUV420P,
                322,
                182,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT470BG,
            ),
            (
                format::Pixel::YUV420P,
                1366,
                768,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT470BG,
            ),
            (
                format::Pixel::YUV420P,
                328,
                182,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT470BG,
            ),
            (
                format::Pixel::YUV420P,
                320,
                182,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT470BG,
            ),
            (
                format::Pixel::YUV420P,
                336,
                182,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT470BG,
            ),
            (
                format::Pixel::YUV420P,
                320,
                180,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT709,
            ),
            (
                format::Pixel::YUV420P10LE,
                320,
                180,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT709,
            ),
            (
                format::Pixel::P010LE,
                320,
                180,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT709,
            ),
            (
                format::Pixel::YUV422P,
                320,
                180,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT709,
            ),
            (
                format::Pixel::YUV422P,
                63,
                17,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::Unspecified,
            ),
            (
                format::Pixel::YUV444P,
                320,
                180,
                ffmpeg::color::Range::JPEG,
                ffmpeg::color::Space::BT709,
            ),
            (
                format::Pixel::BGRA,
                320,
                180,
                ffmpeg::color::Range::Unspecified,
                ffmpeg::color::Space::Unspecified,
            ),
            (
                format::Pixel::YUV420P10LE,
                65,
                19,
                ffmpeg::color::Range::MPEG,
                ffmpeg::color::Space::BT709,
            ),
        ];

        let mut converter = FrameConverter::new();
        for (fmt, width, height, range, space) in cases {
            let mut source = frame::Video::new(fmt, width, height);
            source.set_color_range(range);
            source.set_color_space(space);
            fill_test_frame(&mut source, fmt, 64);

            // Seed the pool with sentinel bytes so any unwritten pixel shows up.
            let total = width as usize * height as usize * 4;
            let mut dirty = vec![0xAAu8; total];
            dirty.clear();
            converter.plane_pool().recycle(dirty);

            let expected = reference_convert(&source);
            let actual = converter.convert(&mut source);
            assert_eq!(
                actual, expected,
                "{fmt:?} {width}x{height} {range:?} {space:?}"
            );
        }
    }

    #[test]
    fn threaded_direct_scaler_preserves_reused_color_details_and_writes_full_buffer() {
        ffmpeg::init().unwrap();
        let (width, height) = (320u32, 180u32);
        let mut scaler = FrameScaler::new(
            format::Pixel::YUV444P,
            width,
            height,
            scaler_flags(format::Pixel::YUV444P, width, height),
            YuvMatrix::Bt709,
        )
        .unwrap();
        let mut reference_scaler = software::scaling::Context::get(
            format::Pixel::YUV444P,
            width,
            height,
            format::Pixel::RGBA,
            width,
            height,
            scaler_flags(format::Pixel::YUV444P, width, height),
        )
        .unwrap();
        unsafe { use_bt709_source(reference_scaler.as_mut_ptr()) };

        for (step, range) in [
            ffmpeg::color::Range::MPEG,
            ffmpeg::color::Range::JPEG,
            ffmpeg::color::Range::MPEG,
        ]
        .into_iter()
        .enumerate()
        {
            let mut source = frame::Video::new(format::Pixel::YUV444P, width, height);
            source.set_color_range(range);
            source.set_color_space(ffmpeg::color::Space::BT709);
            fill_test_frame(&mut source, format::Pixel::YUV444P, 19 + step * 11);

            let mut ref_rgba = frame::Video::new(format::Pixel::RGBA, width, height);
            reference_scaler.run(&source, &mut ref_rgba).unwrap();
            let expected = copy_rgba_plane(
                ref_rgba.data(0),
                ref_rgba.stride(0),
                width as usize,
                height as usize,
            );

            let mut output = vec![if step % 2 == 0 { 0xAAu8 } else { 0x55u8 }; expected.len()];
            output.clear();
            scaler
                .run_into_vec(&source, &mut output, width, height)
                .unwrap();
            assert_eq!(output, expected, "step {step} range {range:?}");
        }
    }

    #[test]
    fn frame_scaler_handles_odd_1x1_and_does_not_write_past_buffer() {
        ffmpeg::init().unwrap();
        for (width, height) in [(16u32, 16u32), (320, 180), (336, 182)] {
            let mut source = frame::Video::new(format::Pixel::YUV420P, width, height);
            fill_test_frame(&mut source, format::Pixel::YUV420P, 31);
            let expected = reference_convert(&source);
            let total = width as usize * height as usize * 4;
            let mut output = vec![0xCCu8; total + 64];
            let mut scaler = FrameScaler::new(
                format::Pixel::YUV420P,
                width,
                height,
                scaler_flags(format::Pixel::YUV420P, width, height),
                YuvMatrix::Bt601,
            )
            .unwrap();
            scaler
                .run_into_vec(&source, &mut output, width, height)
                .unwrap();
            assert_eq!(&output[..total], expected.as_slice(), "{width}x{height}");
            assert!(
                output.spare_capacity_mut()[..64]
                    .iter()
                    .all(|b| unsafe { b.assume_init() } == 0xCC),
                "buffer overrun past {total} bytes for {width}x{height}"
            );
        }
        let mut converter = FrameConverter::new();
        for (width, height) in [(1u32, 1u32), (3, 3), (63, 17), (129, 131)] {
            let mut source = frame::Video::new(format::Pixel::BGRA, width, height);
            fill_test_frame(&mut source, format::Pixel::BGRA, 31);
            assert_eq!(converter.convert(&mut source), reference_convert(&source));
        }
    }

    #[test]
    fn even_slice_heights_keep_420_parity_at_1080p_and_3024x1964() {
        ffmpeg::init().unwrap();
        for fmt in [
            format::Pixel::NV12,
            format::Pixel::NV21,
            format::Pixel::YUV420P,
            format::Pixel::YUVJ420P,
            format::Pixel::YUV420P10LE,
            format::Pixel::P010LE,
        ] {
            assert_eq!(clamp_scaler_threads(fmt, 1920, 1080, 8), 6, "{fmt:?}");
            assert_eq!(clamp_scaler_threads(fmt, 1920, 1080, 4), 4, "{fmt:?}");
            assert_eq!(clamp_scaler_threads(fmt, 3024, 1964, 4), 2, "{fmt:?}");
            assert_eq!(clamp_scaler_threads(fmt, 3024, 1964, 8), 2, "{fmt:?}");
            assert_eq!(clamp_scaler_threads(fmt, 3840, 2160, 8), 8, "{fmt:?}");
            assert_eq!(clamp_scaler_threads(fmt, 1920, 1082, 8), 1, "{fmt:?}");
            assert_eq!(clamp_scaler_threads(fmt, 1920, 1081, 8), 1, "{fmt:?}");
        }
        assert_eq!(
            clamp_scaler_threads(format::Pixel::YUV420P, 1366, 768, 8),
            1
        );
        assert_eq!(
            clamp_scaler_threads(format::Pixel::YUV422P, 1920, 1080, 8),
            8
        );
        assert_eq!(clamp_scaler_threads(format::Pixel::BGRA, 1920, 1080, 8), 8);

        let parity_cases = [
            (format::Pixel::NV12, 1920, 1080, 8),
            (format::Pixel::NV21, 1920, 1080, 8),
            (format::Pixel::NV12, 3024, 1964, 4),
            (format::Pixel::NV21, 3024, 1964, 4),
            (format::Pixel::YUV420P, 1920, 1080, 8),
            (format::Pixel::YUV420P, 3024, 1964, 4),
            (format::Pixel::YUV420P10LE, 1920, 1080, 8),
            (format::Pixel::P010LE, 3024, 1964, 4),
        ];

        for (fmt, width, height, max_threads) in parity_cases {
            let mut source = frame::Video::new(fmt, width, height);
            source.set_color_range(ffmpeg::color::Range::MPEG);
            source.set_color_space(ffmpeg::color::Space::BT709);
            fill_test_frame(&mut source, fmt, 64);

            let expected = reference_convert(&source);
            let threads = clamp_scaler_threads(fmt, width, height, max_threads);
            let mut scaler = FrameScaler::new_with_threads(
                fmt,
                width,
                height,
                scaler_flags(fmt, width, height),
                YuvMatrix::Bt709,
                threads,
            )
            .unwrap();
            let mut output = vec![0xAAu8; expected.len()];
            output.clear();
            scaler
                .run_into_vec(&source, &mut output, width, height)
                .unwrap();
            assert_eq!(
                output, expected,
                "{fmt:?} {width}x{height} max_threads={max_threads} threads={threads}"
            );
        }
    }
}
