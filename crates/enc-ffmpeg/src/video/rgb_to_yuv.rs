use ffmpeg::format::Pixel;
use ffmpeg::frame;

// 16.16 BT.709, full range RGB to limited YUV. The luma row sums to 56284
// (219/255) and each chroma row sums to 0, so a grey pixel stays on the
// limited-range axis (black 16/128/128, white 235/128/128).
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const Y_R: i32 = 11_966;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const Y_G: i32 = 40_254;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const Y_B: i32 = 4_064;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const CB_R: i32 = -6_596;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const CB_G: i32 = -22_189;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const CB_B: i32 = 28_785;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const CR_R: i32 = 28_785;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const CR_G: i32 = -26_145;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const CR_B: i32 = -2_640;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
const ROUND: i32 = 1 << 15;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelOrder {
    Bgr,
    Rgb,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
struct Job {
    src: *const u8,
    src_stride: usize,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    width: usize,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    height: usize,
    order: ChannelOrder,
    y: *mut u8,
    y_stride: usize,
    u: *mut u8,
    u_stride: usize,
    v: *mut u8,
    v_stride: usize,
    uv: *mut u8,
    uv_stride: usize,
    nv12: bool,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
fn luma(r: i32, g: i32, b: i32) -> u8 {
    let y = (Y_R * r + Y_G * g + Y_B * b + ROUND) >> 16;
    (16 + y).clamp(16, 235) as u8
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
fn chroma_from_sum(r_sum: i32, g_sum: i32, b_sum: i32, n: i32) -> (u8, u8) {
    let shift = 16 + n.trailing_zeros();
    let bias = n << 15;
    let cb = (CB_R * r_sum + CB_G * g_sum + CB_B * b_sum + bias) >> shift;
    let cr = (CR_R * r_sum + CR_G * g_sum + CR_B * b_sum + bias) >> shift;
    (
        (128 + cb).clamp(16, 240) as u8,
        (128 + cr).clamp(16, 240) as u8,
    )
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
fn luma_from_sum(r_sum: i32, g_sum: i32, b_sum: i32, n: i32) -> u8 {
    let shift = 16 + n.trailing_zeros();
    let bias = n << 15;
    let y = (Y_R * r_sum + Y_G * g_sum + Y_B * b_sum + bias) >> shift;
    (16 + y).clamp(16, 235) as u8
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
unsafe fn load_rgb(job: &Job, x: usize, y: usize) -> (i32, i32, i32) {
    unsafe {
        let pixel = job.src.add(y * job.src_stride + x * 4);
        let c0 = i32::from(*pixel);
        let c1 = i32::from(*pixel.add(1));
        let c2 = i32::from(*pixel.add(2));
        match job.order {
            ChannelOrder::Bgr => (c2, c1, c0),
            ChannelOrder::Rgb => (c0, c1, c2),
        }
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
unsafe fn store_chroma(job: &Job, cx: usize, cy: usize, cb: u8, cr: u8) {
    unsafe {
        if job.nv12 {
            let offset = cy * job.uv_stride + cx * 2;
            *job.uv.add(offset) = cb;
            *job.uv.add(offset + 1) = cr;
        } else {
            *job.u.add(cy * job.u_stride + cx) = cb;
            *job.v.add(cy * job.v_stride + cx) = cr;
        }
    }
}

/// `x0` and `y0` are even. `x1` and `y1` are exclusive.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
unsafe fn convert_range(job: &Job, x0: usize, x1: usize, y0: usize, y1: usize) {
    unsafe {
        let mut y = y0;
        while y < y1 {
            let rows = if y + 1 < y1 { 2 } else { 1 };
            let mut x = x0;
            while x < x1 {
                let cols = if x + 1 < x1 { 2 } else { 1 };
                let mut r_sum = 0;
                let mut g_sum = 0;
                let mut b_sum = 0;
                let mut row = 0;
                while row < rows {
                    let mut col = 0;
                    while col < cols {
                        let (r, g, b) = load_rgb(job, x + col, y + row);
                        r_sum += r;
                        g_sum += g;
                        b_sum += b;
                        *job.y.add((y + row) * job.y_stride + (x + col)) = luma(r, g, b);
                        col += 1;
                    }
                    row += 1;
                }
                let (cb, cr) = chroma_from_sum(r_sum, g_sum, b_sum, (rows * cols) as i32);
                store_chroma(job, x / 2, y / 2, cb, cr);
                x += cols;
            }
            y += rows;
        }
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
struct BoxJob {
    src: *const u8,
    src_stride: usize,
    order: ChannelOrder,
    y: *mut u8,
    y_stride: usize,
    u: *mut u8,
    u_stride: usize,
    v: *mut u8,
    v_stride: usize,
    uv: *mut u8,
    uv_stride: usize,
    nv12: bool,
    dst_width: usize,
    dst_height: usize,
}

/// `x0` and `y0` are even output coordinates. Each luma sample is the limited
/// BT.709 conversion of one 2×2 source block (`n = 4`). Each chroma sample is
/// that conversion of the 4×4 block behind a 2×2 luma quad (`n = 16`).
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
#[inline(never)]
unsafe fn convert_box2(job: &BoxJob, x0: usize, x1: usize, y0: usize, y1: usize) {
    unsafe {
        debug_assert!(x0.is_multiple_of(2) && y0.is_multiple_of(2));
        debug_assert!(x1.is_multiple_of(2) && y1.is_multiple_of(2));
        debug_assert!(x1 <= job.dst_width && y1 <= job.dst_height);
        let mut y = y0;
        while y + 1 < y1 {
            let mut x = x0;
            while x + 1 < x1 {
                let mut r_sum = 0;
                let mut g_sum = 0;
                let mut b_sum = 0;
                for row in 0..2 {
                    for col in 0..2 {
                        let (r, g, b) = sample_box(job, x + col, y + row);
                        r_sum += r;
                        g_sum += g;
                        b_sum += b;
                        *job.y.add((y + row) * job.y_stride + (x + col)) =
                            luma_from_sum(r, g, b, 4);
                    }
                }
                let (cb, cr) = chroma_from_sum(r_sum, g_sum, b_sum, 16);
                if job.nv12 {
                    let offset = (y / 2) * job.uv_stride + (x / 2) * 2;
                    *job.uv.add(offset) = cb;
                    *job.uv.add(offset + 1) = cr;
                } else {
                    *job.u.add((y / 2) * job.u_stride + x / 2) = cb;
                    *job.v.add((y / 2) * job.v_stride + x / 2) = cr;
                }
                x += 2;
            }
            y += 2;
        }
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
#[inline(always)]
unsafe fn sample_box(job: &BoxJob, ox: usize, oy: usize) -> (i32, i32, i32) {
    unsafe {
        let mut r = 0;
        let mut g = 0;
        let mut b = 0;
        for dy in 0..2 {
            let row = job.src.add((oy * 2 + dy) * job.src_stride + (ox * 2) * 4);
            for dx in 0..2 {
                let pixel = row.add(dx * 4);
                let c0 = i32::from(*pixel);
                let c1 = i32::from(*pixel.add(1));
                let c2 = i32::from(*pixel.add(2));
                let (pr, pg, pb) = match job.order {
                    ChannelOrder::Bgr => (c2, c1, c0),
                    ChannelOrder::Rgb => (c0, c1, c2),
                };
                r += pr;
                g += pg;
                b += pb;
            }
        }
        (r, g, b)
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
fn execute_box2(job: &BoxJob) {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe { avx2::execute_box(job) };
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe { neon::execute_box(job) };
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    unsafe {
        convert_box2(job, 0, job.dst_width, 0, job.dst_height);
    }
}

fn simd_runtime() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(target_arch = "aarch64")]
    {
        true
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
fn execute(job: &Job) {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe { avx2::execute(job) };
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe { neon::execute(job) };
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = job;
}

fn positive_linesize(frame: &frame::Video, plane: usize) -> Option<usize> {
    if plane >= frame.planes() {
        return None;
    }
    let raw = unsafe { (*frame.as_ptr()).linesize[plane] };
    if raw <= 0 { None } else { Some(raw as usize) }
}

fn covers(stride: usize, row_bytes: usize, height: usize, len: usize) -> bool {
    if row_bytes == 0 || height == 0 {
        return true;
    }
    if stride < row_bytes {
        return false;
    }
    stride
        .checked_mul(height - 1)
        .and_then(|last| last.checked_add(row_bytes))
        .is_some_and(|need| need <= len)
}

pub(crate) fn try_convert(src: &frame::Video, dst: &mut frame::Video) -> bool {
    let src_w_px = src.width();
    let src_h_px = src.height();
    let dst_w_px = dst.width();
    let dst_h_px = dst.height();
    let same = src_w_px == dst_w_px && src_h_px == dst_h_px;
    let exact_2x = dst_w_px > 0
        && dst_h_px > 0
        && src_w_px == dst_w_px.saturating_mul(2)
        && src_h_px == dst_h_px.saturating_mul(2);
    if !same && !exact_2x {
        return false;
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
    let order = match src.format() {
        Pixel::BGRA | Pixel::BGRZ => ChannelOrder::Bgr,
        Pixel::RGBA | Pixel::RGBZ => ChannelOrder::Rgb,
        _ => return false,
    };
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", test)))]
    if !matches!(
        src.format(),
        Pixel::BGRA | Pixel::BGRZ | Pixel::RGBA | Pixel::RGBZ
    ) {
        return false;
    }
    let nv12 = match dst.format() {
        Pixel::YUV420P => false,
        Pixel::NV12 => true,
        _ => return false,
    };
    let src_w = src_w_px as usize;
    let src_h = src_h_px as usize;
    let dst_w = dst_w_px as usize;
    let dst_h = dst_h_px as usize;
    // Odd output is not a 4:2:0 grid. Exact 2× of an odd side would also leave
    // a partial 4×4 chroma block, so that ratio stays on swscale.
    if !dst_w.is_multiple_of(2) || !dst_h.is_multiple_of(2) {
        return false;
    }
    if dst_w == 0 || dst_h == 0 {
        return true;
    }
    if !simd_runtime() {
        return false;
    }
    let Some(src_stride) = positive_linesize(src, 0) else {
        return false;
    };
    let Some(y_stride) = positive_linesize(dst, 0) else {
        return false;
    };
    if !covers(src_stride, src_w * 4, src_h, src.data(0).len())
        || !covers(y_stride, dst_w, dst_h, dst.data(0).len())
    {
        return false;
    }

    let chroma_w = dst_w / 2;
    let chroma_h = dst_h / 2;
    let (u_stride, v_stride, uv_stride) = if nv12 {
        let Some(uv_stride) = positive_linesize(dst, 1) else {
            return false;
        };
        if !covers(uv_stride, chroma_w * 2, chroma_h, dst.data(1).len()) {
            return false;
        }
        (0, 0, uv_stride)
    } else {
        let Some(u_stride) = positive_linesize(dst, 1) else {
            return false;
        };
        let Some(v_stride) = positive_linesize(dst, 2) else {
            return false;
        };
        if !covers(u_stride, chroma_w, chroma_h, dst.data(1).len())
            || !covers(v_stride, chroma_w, chroma_h, dst.data(2).len())
        {
            return false;
        }
        (u_stride, v_stride, 0)
    };
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", test)))]
    let _ = (u_stride, v_stride, uv_stride, exact_2x);

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", test))]
    {
        let src_ptr = src.data(0).as_ptr();
        let y_ptr = dst.data_mut(0).as_mut_ptr();
        let (u_ptr, v_ptr, uv_ptr) = if nv12 {
            (
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dst.data_mut(1).as_mut_ptr(),
            )
        } else {
            let u_ptr = dst.data_mut(1).as_mut_ptr();
            let v_ptr = dst.data_mut(2).as_mut_ptr();
            (u_ptr, v_ptr, std::ptr::null_mut())
        };

        if exact_2x {
            execute_box2(&BoxJob {
                src: src_ptr,
                src_stride,
                order,
                y: y_ptr,
                y_stride,
                u: u_ptr,
                u_stride,
                v: v_ptr,
                v_stride,
                uv: uv_ptr,
                uv_stride,
                nv12,
                dst_width: dst_w,
                dst_height: dst_h,
            });
        } else {
            execute(&Job {
                src: src_ptr,
                src_stride,
                #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
                width: dst_w,
                #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
                height: dst_h,
                order,
                y: y_ptr,
                y_stride,
                u: u_ptr,
                u_stride,
                v: v_ptr,
                v_stride,
                uv: uv_ptr,
                uv_stride,
                nv12,
            });
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn convert_or_scale(
    src: &frame::Video,
    dst: &mut frame::Video,
    scaler: &mut ffmpeg::software::scaling::Context,
) -> Result<(), ffmpeg::Error> {
    super::convert_or_scale(src, dst, scaler)
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    use super::{BoxJob, Job, ROUND, convert_box2, convert_range};

    struct Coeffs {
        y_r: __m256i,
        y_g: __m256i,
        y_b: __m256i,
        cb_r: __m256i,
        cb_g: __m256i,
        cb_b: __m256i,
        cr_r: __m256i,
        cr_g: __m256i,
        cr_b: __m256i,
        y_round_bias: __m256i,
        chroma_round_bias: __m256i,
        y_bias: __m256i,
        c_bias: __m256i,
        y_lo: __m256i,
        y_hi: __m256i,
        c_lo: __m256i,
        c_hi: __m256i,
        mask: __m256i,
        pair_mask: __m256i,
        gather: __m256i,
        box_luma_round: __m256i,
        box_chroma_round: __m256i,
    }

    impl Coeffs {
        #[target_feature(enable = "avx2")]
        unsafe fn new() -> Self {
            Self {
                y_r: _mm256_set1_epi32(super::Y_R),
                y_g: _mm256_set1_epi32(super::Y_G),
                y_b: _mm256_set1_epi32(super::Y_B),
                cb_r: _mm256_set1_epi32(super::CB_R),
                cb_g: _mm256_set1_epi32(super::CB_G),
                cb_b: _mm256_set1_epi32(super::CB_B),
                cr_r: _mm256_set1_epi32(super::CR_R),
                cr_g: _mm256_set1_epi32(super::CR_G),
                cr_b: _mm256_set1_epi32(super::CR_B),
                y_round_bias: _mm256_set1_epi32(ROUND + (16 << 16)),
                chroma_round_bias: _mm256_set1_epi32(4 * ROUND + (128 << 18)),
                y_bias: _mm256_set1_epi32(16),
                c_bias: _mm256_set1_epi32(128),
                y_lo: _mm256_set1_epi32(16),
                y_hi: _mm256_set1_epi32(235),
                c_lo: _mm256_set1_epi32(16),
                c_hi: _mm256_set1_epi32(240),
                mask: _mm256_set1_epi32(0x00FF),
                pair_mask: _mm256_set1_epi64x(0xFFFF_FFFF),
                gather: _mm256_setr_epi32(0, 1, 4, 5, 2, 3, 6, 7),
                box_luma_round: _mm256_set1_epi32(4 * ROUND),
                box_chroma_round: _mm256_set1_epi32(16 * ROUND),
            }
        }
    }

    pub(super) unsafe fn execute(job: &Job) {
        unsafe {
            match (job.order, job.nv12) {
                (super::ChannelOrder::Bgr, false) => convert::<true, false>(job),
                (super::ChannelOrder::Bgr, true) => convert::<true, true>(job),
                (super::ChannelOrder::Rgb, false) => convert::<false, false>(job),
                (super::ChannelOrder::Rgb, true) => convert::<false, true>(job),
            }
        }
    }

    pub(super) unsafe fn execute_box(job: &BoxJob) {
        unsafe {
            match (job.order, job.nv12) {
                (super::ChannelOrder::Bgr, false) => convert_box::<true, false>(job),
                (super::ChannelOrder::Bgr, true) => convert_box::<true, true>(job),
                (super::ChannelOrder::Rgb, false) => convert_box::<false, false>(job),
                (super::ChannelOrder::Rgb, true) => convert_box::<false, true>(job),
            }
        }
    }

    #[target_feature(enable = "avx2")]
    unsafe fn convert_box<const BGR: bool, const NV12: bool>(job: &BoxJob) {
        unsafe {
            debug_assert!(job.dst_width.is_multiple_of(2) && job.dst_height.is_multiple_of(2));
            let coeffs = Coeffs::new();
            let mut y = 0;
            while y + 1 < job.dst_height {
                let mut x = 0;
                while x + 8 <= job.dst_width {
                    kernel_box8::<BGR, NV12>(job, &coeffs, x, y);
                    x += 8;
                }
                if x < job.dst_width {
                    convert_box2(job, x, job.dst_width, y, y + 2);
                }
                y += 2;
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn kernel_box8<const BGR: bool, const NV12: bool>(
        job: &BoxJob,
        coeffs: &Coeffs,
        x: usize,
        y: usize,
    ) {
        unsafe {
            let row0 = job.src.add((y * 2) * job.src_stride + (x * 2) * 4);
            let (r0, g0, b0) = pair_row::<BGR>(row0, coeffs);
            let (r1, g1, b1) = pair_row::<BGR>(row0.add(job.src_stride), coeffs);
            let (r2, g2, b2) = pair_row::<BGR>(row0.add(job.src_stride * 2), coeffs);
            let (r3, g3, b3) = pair_row::<BGR>(row0.add(job.src_stride * 3), coeffs);
            let r_y0 = _mm256_add_epi32(r0, r1);
            let g_y0 = _mm256_add_epi32(g0, g1);
            let b_y0 = _mm256_add_epi32(b0, b1);
            let r_y1 = _mm256_add_epi32(r2, r3);
            let g_y1 = _mm256_add_epi32(g2, g3);
            let b_y1 = _mm256_add_epi32(b2, b3);
            store_y8(
                job.y.add(y * job.y_stride + x),
                luma_box(r_y0, g_y0, b_y0, coeffs),
            );
            store_y8(
                job.y.add((y + 1) * job.y_stride + x),
                luma_box(r_y1, g_y1, b_y1, coeffs),
            );
            let r_sum = pair_sum(_mm256_add_epi32(r_y0, r_y1), coeffs.pair_mask);
            let g_sum = pair_sum(_mm256_add_epi32(g_y0, g_y1), coeffs.pair_mask);
            let b_sum = pair_sum(_mm256_add_epi32(b_y0, b_y1), coeffs.pair_mask);
            let cb = chroma_box(
                r_sum,
                g_sum,
                b_sum,
                coeffs.cb_r,
                coeffs.cb_g,
                coeffs.cb_b,
                coeffs,
            );
            let cr = chroma_box(
                r_sum,
                g_sum,
                b_sum,
                coeffs.cr_r,
                coeffs.cr_g,
                coeffs.cr_b,
                coeffs,
            );
            store_chroma8_box::<NV12>(job, x, y / 2, cb, cr, coeffs.gather);
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn pair_row<const BGR: bool>(
        src: *const u8,
        coeffs: &Coeffs,
    ) -> (__m256i, __m256i, __m256i) {
        unsafe {
            let lo = _mm256_loadu_si256(src.cast());
            let hi = _mm256_loadu_si256(src.add(32).cast());
            let (r0, g0, b0) = unpack8::<BGR>(lo, coeffs.mask);
            let (r1, g1, b1) = unpack8::<BGR>(hi, coeffs.mask);
            (
                pack_pairs(r0, r1, coeffs.gather),
                pack_pairs(g0, g1, coeffs.gather),
                pack_pairs(b0, b1, coeffs.gather),
            )
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn pack_pairs(lo: __m256i, hi: __m256i, gather: __m256i) -> __m256i {
        _mm256_permutevar8x32_epi32(_mm256_hadd_epi32(lo, hi), gather)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn luma_box(r: __m256i, g: __m256i, b: __m256i, coeffs: &Coeffs) -> __m256i {
        let mut acc = _mm256_mullo_epi32(r, coeffs.y_r);
        acc = _mm256_add_epi32(acc, _mm256_mullo_epi32(g, coeffs.y_g));
        acc = _mm256_add_epi32(acc, _mm256_mullo_epi32(b, coeffs.y_b));
        acc = _mm256_srai_epi32(_mm256_add_epi32(acc, coeffs.box_luma_round), 18);
        acc = _mm256_add_epi32(acc, coeffs.y_bias);
        _mm256_min_epi32(_mm256_max_epi32(acc, coeffs.y_lo), coeffs.y_hi)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn chroma_box(
        r_sum: __m256i,
        g_sum: __m256i,
        b_sum: __m256i,
        c_r: __m256i,
        c_g: __m256i,
        c_b: __m256i,
        coeffs: &Coeffs,
    ) -> __m256i {
        let mut acc = _mm256_mullo_epi32(r_sum, c_r);
        acc = _mm256_add_epi32(acc, _mm256_mullo_epi32(g_sum, c_g));
        acc = _mm256_add_epi32(acc, _mm256_mullo_epi32(b_sum, c_b));
        acc = _mm256_srai_epi32(_mm256_add_epi32(acc, coeffs.box_chroma_round), 20);
        acc = _mm256_add_epi32(acc, coeffs.c_bias);
        _mm256_min_epi32(_mm256_max_epi32(acc, coeffs.c_lo), coeffs.c_hi)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_chroma8_box<const NV12: bool>(
        job: &BoxJob,
        x: usize,
        cy: usize,
        cb: __m256i,
        cr: __m256i,
        gather: __m256i,
    ) {
        unsafe {
            let cb = _mm256_permutevar8x32_epi32(_mm256_shuffle_epi32(cb, 0xD8), gather);
            let cr = _mm256_permutevar8x32_epi32(_mm256_shuffle_epi32(cr, 0xD8), gather);
            if NV12 {
                let cb128 = _mm256_castsi256_si128(cb);
                let cr128 = _mm256_castsi256_si128(cr);
                let lo = _mm_unpacklo_epi32(cb128, cr128);
                let hi = _mm_unpackhi_epi32(cb128, cr128);
                let bytes = _mm_packus_epi16(_mm_packs_epi32(lo, hi), _mm_setzero_si128());
                _mm_storel_epi64(job.uv.add(cy * job.uv_stride + x) as *mut __m128i, bytes);
            } else {
                store_u32(job.u.add(cy * job.u_stride + x / 2), cb);
                store_u32(job.v.add(cy * job.v_stride + x / 2), cr);
            }
        }
    }

    #[target_feature(enable = "avx2")]
    unsafe fn convert<const BGR: bool, const NV12: bool>(job: &Job) {
        unsafe {
            let coeffs = Coeffs::new();
            let mut y = 0;
            while y + 1 < job.height {
                let mut x = 0;
                while x + 8 <= job.width {
                    kernel8::<BGR, NV12>(job, &coeffs, x, y);
                    x += 8;
                }
                if x < job.width {
                    convert_range(job, x, job.width, y, y + 2);
                }
                y += 2;
            }
            if y < job.height {
                convert_range(job, 0, job.width, y, y + 1);
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn kernel8<const BGR: bool, const NV12: bool>(
        job: &Job,
        coeffs: &Coeffs,
        x: usize,
        y: usize,
    ) {
        unsafe {
            let row0 = job.src.add(y * job.src_stride + x * 4);
            let row1 = job.src.add((y + 1) * job.src_stride + x * 4);
            let (rb0, g0) = unpack_rb_g(_mm256_loadu_si256(row0.cast()));
            let (rb1, g1) = unpack_rb_g(_mm256_loadu_si256(row1.cast()));
            store_y8(
                job.y.add(y * job.y_stride + x),
                luma8::<BGR>(rb0, g0, coeffs),
            );
            store_y8(
                job.y.add((y + 1) * job.y_stride + x),
                luma8::<BGR>(rb1, g1, coeffs),
            );
            let rb_sum = pair_sum(_mm256_add_epi32(rb0, rb1), coeffs.pair_mask);
            let g_sum = pair_sum(_mm256_add_epi32(g0, g1), coeffs.pair_mask);
            let cb = chroma8(
                rb_sum,
                g_sum,
                rb_coeffs::<BGR>(super::CB_R, super::CB_B),
                coeffs.cb_g,
                coeffs,
            );
            let cr = chroma8(
                rb_sum,
                g_sum,
                rb_coeffs::<BGR>(super::CR_R, super::CR_B),
                coeffs.cr_g,
                coeffs,
            );
            store_chroma8::<NV12>(job, x, y / 2, cb, cr, coeffs.gather);
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn unpack8<const BGR: bool>(pix: __m256i, mask: __m256i) -> (__m256i, __m256i, __m256i) {
        let c0 = _mm256_and_si256(pix, mask);
        let c1 = _mm256_and_si256(_mm256_srli_epi32(pix, 8), mask);
        let c2 = _mm256_and_si256(_mm256_srli_epi32(pix, 16), mask);
        if BGR { (c2, c1, c0) } else { (c0, c1, c2) }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn unpack_rb_g(pixel: __m256i) -> (__m256i, __m256i) {
        // Red and blue occupy separate 16-bit words. Even a full chroma
        // block sums to at most 4 * 255 per word, so these sums cannot carry
        // into each other and fit the signed multiply-add below.
        let rb = _mm256_and_si256(pixel, _mm256_set1_epi32(0x00ff_00ff));
        let g = _mm256_and_si256(_mm256_srli_epi32(pixel, 8), _mm256_set1_epi32(0xff));
        (rb, g)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn rb_coeffs<const BGR: bool>(red: i32, blue: i32) -> __m256i {
        let (lo, hi) = if BGR { (blue, red) } else { (red, blue) };
        debug_assert!(i16::try_from(lo).is_ok() && i16::try_from(hi).is_ok());
        _mm256_set1_epi32((hi << 16) | (lo & 0xffff))
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn luma8<const BGR: bool>(rb: __m256i, g: __m256i, coeffs: &Coeffs) -> __m256i {
        let rb = _mm256_madd_epi16(rb, rb_coeffs::<BGR>(super::Y_R, super::Y_B));
        let mut acc = _mm256_add_epi32(rb, _mm256_mullo_epi32(g, coeffs.y_g));
        acc = _mm256_srai_epi32(_mm256_add_epi32(acc, coeffs.y_round_bias), 16);
        _mm256_min_epi32(_mm256_max_epi32(acc, coeffs.y_lo), coeffs.y_hi)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn pair_sum(v: __m256i, pair_mask: __m256i) -> __m256i {
        let shifted = _mm256_srli_epi64(v, 32);
        let sum = _mm256_add_epi32(v, shifted);
        _mm256_and_si256(sum, pair_mask)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn chroma8(
        rb_sum: __m256i,
        g_sum: __m256i,
        c_rb: __m256i,
        c_g: __m256i,
        coeffs: &Coeffs,
    ) -> __m256i {
        let rb = _mm256_madd_epi16(rb_sum, c_rb);
        let mut acc = _mm256_add_epi32(rb, _mm256_mullo_epi32(g_sum, c_g));
        acc = _mm256_srai_epi32(_mm256_add_epi32(acc, coeffs.chroma_round_bias), 18);
        _mm256_min_epi32(_mm256_max_epi32(acc, coeffs.c_lo), coeffs.c_hi)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_y8(ptr: *mut u8, v: __m256i) {
        unsafe {
            let packed = _mm256_packs_epi32(v, _mm256_setzero_si256());
            let grouped = _mm256_permute4x64_epi64(packed, 0xD8);
            let bytes = _mm_packus_epi16(_mm256_castsi256_si128(grouped), _mm_setzero_si128());
            _mm_storel_epi64(ptr as *mut __m128i, bytes);
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_chroma8<const NV12: bool>(
        job: &Job,
        x: usize,
        cy: usize,
        cb: __m256i,
        cr: __m256i,
        gather: __m256i,
    ) {
        unsafe {
            let cb = _mm256_permutevar8x32_epi32(_mm256_shuffle_epi32(cb, 0xD8), gather);
            let cr = _mm256_permutevar8x32_epi32(_mm256_shuffle_epi32(cr, 0xD8), gather);
            if NV12 {
                let cb128 = _mm256_castsi256_si128(cb);
                let cr128 = _mm256_castsi256_si128(cr);
                let lo = _mm_unpacklo_epi32(cb128, cr128);
                let hi = _mm_unpackhi_epi32(cb128, cr128);
                let bytes = _mm_packus_epi16(_mm_packs_epi32(lo, hi), _mm_setzero_si128());
                _mm_storel_epi64(job.uv.add(cy * job.uv_stride + x) as *mut __m128i, bytes);
            } else {
                store_u32(job.u.add(cy * job.u_stride + x / 2), cb);
                store_u32(job.v.add(cy * job.v_stride + x / 2), cr);
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_u32(ptr: *mut u8, v: __m256i) {
        unsafe {
            let low = _mm256_castsi256_si128(v);
            let bytes = _mm_packus_epi16(
                _mm_packs_epi32(low, _mm_setzero_si128()),
                _mm_setzero_si128(),
            );
            _mm_storeu_si32(ptr, bytes);
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::*;

    use super::{
        BoxJob, CB_B, CB_G, CB_R, CR_B, CR_G, CR_R, ChannelOrder, Job, ROUND, Y_B, Y_G, Y_R,
        convert_box2, convert_range,
    };

    struct Coeffs {
        y_r: uint16x4_t,
        y_g: uint16x4_t,
        y_b: uint16x4_t,
        cb_r: int16x4_t,
        cb_g: int16x4_t,
        cb_b: int16x4_t,
        cr_r: int16x4_t,
        cr_g: int16x4_t,
        cr_b: int16x4_t,
        y1_bias: uint32x4_t,
        y4_bias: uint32x4_t,
        c4_bias: int32x4_t,
        c16_bias: int32x4_t,
    }

    impl Coeffs {
        #[inline(always)]
        unsafe fn new() -> Self {
            unsafe {
                Self {
                    y_r: vdup_n_u16(Y_R as u16),
                    y_g: vdup_n_u16(Y_G as u16),
                    y_b: vdup_n_u16(Y_B as u16),
                    cb_r: vdup_n_s16(CB_R as i16),
                    cb_g: vdup_n_s16(CB_G as i16),
                    cb_b: vdup_n_s16(CB_B as i16),
                    cr_r: vdup_n_s16(CR_R as i16),
                    cr_g: vdup_n_s16(CR_G as i16),
                    cr_b: vdup_n_s16(CR_B as i16),
                    y1_bias: vdupq_n_u32(((16 << 16) + ROUND) as u32),
                    y4_bias: vdupq_n_u32(((16 << 18) + (4 * ROUND)) as u32),
                    c4_bias: vdupq_n_s32((128 << 18) + (4 * ROUND)),
                    c16_bias: vdupq_n_s32((128 << 20) + (16 * ROUND)),
                }
            }
        }
    }

    pub(super) unsafe fn execute(job: &Job) {
        unsafe {
            match (job.order, job.nv12) {
                (ChannelOrder::Bgr, false) => convert::<true, false>(job),
                (ChannelOrder::Bgr, true) => convert::<true, true>(job),
                (ChannelOrder::Rgb, false) => convert::<false, false>(job),
                (ChannelOrder::Rgb, true) => convert::<false, true>(job),
            }
        }
    }

    pub(super) unsafe fn execute_box(job: &BoxJob) {
        unsafe {
            match (job.order, job.nv12) {
                (ChannelOrder::Bgr, false) => convert_box::<true, false>(job),
                (ChannelOrder::Bgr, true) => convert_box::<true, true>(job),
                (ChannelOrder::Rgb, false) => convert_box::<false, false>(job),
                (ChannelOrder::Rgb, true) => convert_box::<false, true>(job),
            }
        }
    }

    #[inline(always)]
    unsafe fn load_rgb16<const BGR: bool>(ptr: *const u8) -> (uint8x16_t, uint8x16_t, uint8x16_t) {
        let px = unsafe { vld4q_u8(ptr) };
        if BGR {
            (px.2, px.1, px.0)
        } else {
            (px.0, px.1, px.2)
        }
    }

    #[inline(always)]
    unsafe fn luma4_u16(r: uint16x4_t, g: uint16x4_t, b: uint16x4_t, c: &Coeffs) -> uint16x4_t {
        unsafe {
            let acc = vmlal_u16(c.y1_bias, r, c.y_r);
            let acc = vmlal_u16(acc, g, c.y_g);
            let acc = vmlal_u16(acc, b, c.y_b);
            vshrn_n_u32::<16>(acc)
        }
    }

    #[inline(always)]
    unsafe fn luma16_u8(r: uint8x16_t, g: uint8x16_t, b: uint8x16_t, c: &Coeffs) -> uint8x16_t {
        unsafe {
            let r_lo = vmovl_u8(vget_low_u8(r));
            let g_lo = vmovl_u8(vget_low_u8(g));
            let b_lo = vmovl_u8(vget_low_u8(b));
            let y0 = luma4_u16(
                vget_low_u16(r_lo),
                vget_low_u16(g_lo),
                vget_low_u16(b_lo),
                c,
            );
            let y1 = luma4_u16(
                vget_high_u16(r_lo),
                vget_high_u16(g_lo),
                vget_high_u16(b_lo),
                c,
            );
            let y_lo = vmovn_u16(vcombine_u16(y0, y1));

            let r_hi = vmovl_high_u8(r);
            let g_hi = vmovl_high_u8(g);
            let b_hi = vmovl_high_u8(b);
            let y2 = luma4_u16(
                vget_low_u16(r_hi),
                vget_low_u16(g_hi),
                vget_low_u16(b_hi),
                c,
            );
            let y3 = luma4_u16(
                vget_high_u16(r_hi),
                vget_high_u16(g_hi),
                vget_high_u16(b_hi),
                c,
            );
            let y_hi = vmovn_u16(vcombine_u16(y2, y3));

            vcombine_u8(y_lo, y_hi)
        }
    }

    #[inline(always)]
    unsafe fn chroma4_from_sum(
        r: int16x4_t,
        g: int16x4_t,
        b: int16x4_t,
        bias: int32x4_t,
        cr_r: int16x4_t,
        cr_g: int16x4_t,
        cr_b: int16x4_t,
    ) -> int32x4_t {
        unsafe {
            let acc = vmlal_s16(bias, r, cr_r);
            let acc = vmlal_s16(acc, g, cr_g);
            vmlal_s16(acc, b, cr_b)
        }
    }

    #[inline(always)]
    unsafe fn chroma8_u8(
        r_sum: uint16x8_t,
        g_sum: uint16x8_t,
        b_sum: uint16x8_t,
        c: &Coeffs,
    ) -> (uint8x8_t, uint8x8_t) {
        unsafe {
            let r_s = vreinterpretq_s16_u16(r_sum);
            let g_s = vreinterpretq_s16_u16(g_sum);
            let b_s = vreinterpretq_s16_u16(b_sum);

            let cb_lo = vshrq_n_s32::<18>(chroma4_from_sum(
                vget_low_s16(r_s),
                vget_low_s16(g_s),
                vget_low_s16(b_s),
                c.c4_bias,
                c.cb_r,
                c.cb_g,
                c.cb_b,
            ));
            let cb_hi = vshrq_n_s32::<18>(chroma4_from_sum(
                vget_high_s16(r_s),
                vget_high_s16(g_s),
                vget_high_s16(b_s),
                c.c4_bias,
                c.cb_r,
                c.cb_g,
                c.cb_b,
            ));
            let cb = vmovn_u16(vreinterpretq_u16_s16(vcombine_s16(
                vmovn_s32(cb_lo),
                vmovn_s32(cb_hi),
            )));

            let cr_lo = vshrq_n_s32::<18>(chroma4_from_sum(
                vget_low_s16(r_s),
                vget_low_s16(g_s),
                vget_low_s16(b_s),
                c.c4_bias,
                c.cr_r,
                c.cr_g,
                c.cr_b,
            ));
            let cr_hi = vshrq_n_s32::<18>(chroma4_from_sum(
                vget_high_s16(r_s),
                vget_high_s16(g_s),
                vget_high_s16(b_s),
                c.c4_bias,
                c.cr_r,
                c.cr_g,
                c.cr_b,
            ));
            let cr = vmovn_u16(vreinterpretq_u16_s16(vcombine_s16(
                vmovn_s32(cr_lo),
                vmovn_s32(cr_hi),
            )));

            (cb, cr)
        }
    }

    unsafe fn convert<const BGR: bool, const NV12: bool>(job: &Job) {
        unsafe {
            let c = Coeffs::new();
            let vec_height = job.height & !1;
            let vec_width = job.width & !15;
            let mut top = 0;
            while top < vec_height {
                let src0 = job.src.add(top * job.src_stride);
                let src1 = job.src.add((top + 1) * job.src_stride);
                let y0 = job.y.add(top * job.y_stride);
                let y1 = job.y.add((top + 1) * job.y_stride);
                let cy = top / 2;
                let mut x = 0;
                while x < vec_width {
                    let (r0, g0, b0) = load_rgb16::<BGR>(src0.add(x * 4));
                    vst1q_u8(y0.add(x), luma16_u8(r0, g0, b0, &c));

                    let (r1, g1, b1) = load_rgb16::<BGR>(src1.add(x * 4));
                    vst1q_u8(y1.add(x), luma16_u8(r1, g1, b1, &c));

                    let r_sum = vaddq_u16(vpaddlq_u8(r0), vpaddlq_u8(r1));
                    let g_sum = vaddq_u16(vpaddlq_u8(g0), vpaddlq_u8(g1));
                    let b_sum = vaddq_u16(vpaddlq_u8(b0), vpaddlq_u8(b1));
                    let (cb, cr) = chroma8_u8(r_sum, g_sum, b_sum, &c);

                    if NV12 {
                        vst2_u8(job.uv.add(cy * job.uv_stride + x), uint8x8x2_t(cb, cr));
                    } else {
                        let cx = x / 2;
                        vst1_u8(job.u.add(cy * job.u_stride + cx), cb);
                        vst1_u8(job.v.add(cy * job.v_stride + cx), cr);
                    }
                    x += 16;
                }
                if vec_width < job.width {
                    convert_range(job, vec_width, job.width, top, top + 2);
                }
                top += 2;
            }
            if vec_height < job.height {
                convert_range(job, 0, job.width, vec_height, job.height);
            }
        }
    }

    #[inline(always)]
    unsafe fn box_row_sums<const BGR: bool>(
        row0: *const u8,
        row1: *const u8,
    ) -> (uint16x8_t, uint16x8_t, uint16x8_t) {
        unsafe {
            let (r0, g0, b0) = load_rgb16::<BGR>(row0);
            let (r1, g1, b1) = load_rgb16::<BGR>(row1);
            (
                vaddq_u16(vpaddlq_u8(r0), vpaddlq_u8(r1)),
                vaddq_u16(vpaddlq_u8(g0), vpaddlq_u8(g1)),
                vaddq_u16(vpaddlq_u8(b0), vpaddlq_u8(b1)),
            )
        }
    }

    #[inline(always)]
    unsafe fn luma4_box(r: uint16x4_t, g: uint16x4_t, b: uint16x4_t, c: &Coeffs) -> uint16x4_t {
        unsafe {
            let acc = vmlal_u16(c.y4_bias, r, c.y_r);
            let acc = vmlal_u16(acc, g, c.y_g);
            let acc = vmlal_u16(acc, b, c.y_b);
            vmovn_u32(vshrq_n_u32::<18>(acc))
        }
    }

    #[inline(always)]
    unsafe fn luma8_box(r: uint16x8_t, g: uint16x8_t, b: uint16x8_t, c: &Coeffs) -> uint8x8_t {
        unsafe {
            let lo = luma4_box(vget_low_u16(r), vget_low_u16(g), vget_low_u16(b), c);
            let hi = luma4_box(vget_high_u16(r), vget_high_u16(g), vget_high_u16(b), c);
            vmovn_u16(vcombine_u16(lo, hi))
        }
    }

    unsafe fn convert_box<const BGR: bool, const NV12: bool>(job: &BoxJob) {
        unsafe {
            let c = Coeffs::new();
            let vec_width = job.dst_width & !7;
            let mut y = 0;
            while y + 1 < job.dst_height {
                let s0 = job.src.add((y * 2) * job.src_stride);
                let s1 = job.src.add((y * 2 + 1) * job.src_stride);
                let s2 = job.src.add((y * 2 + 2) * job.src_stride);
                let s3 = job.src.add((y * 2 + 3) * job.src_stride);
                let y0 = job.y.add(y * job.y_stride);
                let y1 = job.y.add((y + 1) * job.y_stride);
                let cy = y / 2;
                let mut x = 0;
                while x < vec_width {
                    let src_off = x * 8;
                    let (r_top, g_top, b_top) =
                        box_row_sums::<BGR>(s0.add(src_off), s1.add(src_off));
                    vst1_u8(y0.add(x), luma8_box(r_top, g_top, b_top, &c));

                    let (r_bot, g_bot, b_bot) =
                        box_row_sums::<BGR>(s2.add(src_off), s3.add(src_off));
                    vst1_u8(y1.add(x), luma8_box(r_bot, g_bot, b_bot, &c));

                    let r16 = vreinterpret_s16_u16(vmovn_u32(vpaddlq_u16(vaddq_u16(r_top, r_bot))));
                    let g16 = vreinterpret_s16_u16(vmovn_u32(vpaddlq_u16(vaddq_u16(g_top, g_bot))));
                    let b16 = vreinterpret_s16_u16(vmovn_u32(vpaddlq_u16(vaddq_u16(b_top, b_bot))));

                    let cb32 = vshrq_n_s32::<20>(chroma4_from_sum(
                        r16, g16, b16, c.c16_bias, c.cb_r, c.cb_g, c.cb_b,
                    ));
                    let cr32 = vshrq_n_s32::<20>(chroma4_from_sum(
                        r16, g16, b16, c.c16_bias, c.cr_r, c.cr_g, c.cr_b,
                    ));
                    let cb16 = vmovn_s32(cb32);
                    let cr16 = vmovn_s32(cr32);
                    let cb_u8 = vmovn_u16(vreinterpretq_u16_s16(vcombine_s16(cb16, cb16)));
                    let cr_u8 = vmovn_u16(vreinterpretq_u16_s16(vcombine_s16(cr16, cr16)));

                    if NV12 {
                        vst1_u8(job.uv.add(cy * job.uv_stride + x), vzip1_u8(cb_u8, cr_u8));
                    } else {
                        let cx = x / 2;
                        let u4 = vget_lane_u32::<0>(vreinterpret_u32_u8(cb_u8)).to_ne_bytes();
                        let v4 = vget_lane_u32::<0>(vreinterpret_u32_u8(cr_u8)).to_ne_bytes();
                        std::ptr::copy_nonoverlapping(
                            u4.as_ptr(),
                            job.u.add(cy * job.u_stride + cx),
                            4,
                        );
                        std::ptr::copy_nonoverlapping(
                            v4.as_ptr(),
                            job.v.add(cy * job.v_stride + cx),
                            4,
                        );
                    }
                    x += 8;
                }
                if vec_width < job.dst_width {
                    convert_box2(job, vec_width, job.dst_width, y, y + 2);
                }
                y += 2;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    enum Kernel {
        Scalar,
        Avx2,
    }

    struct Plane {
        data: Vec<u8>,
        stride: usize,
        row_bytes: usize,
    }

    fn plane(row_bytes: usize, pad: usize, height: usize) -> Plane {
        let stride = row_bytes + pad;
        Plane {
            data: vec![0xA5; stride * height],
            stride,
            row_bytes,
        }
    }

    fn swizzle(order: ChannelOrder, r: u8, g: u8, b: u8) -> [u8; 4] {
        match order {
            ChannelOrder::Bgr => [b, g, r, 255],
            ChannelOrder::Rgb => [r, g, b, 255],
        }
    }

    fn run_kernel(
        kernel: Kernel,
        order: ChannelOrder,
        nv12: bool,
        width: usize,
        height: usize,
        pad: usize,
        rgb: impl Fn(usize, usize) -> (u8, u8, u8),
    ) -> (Plane, Plane, Plane, Plane) {
        let mut src = plane(width * 4, pad, height);
        for y in 0..height {
            for x in 0..width {
                let (r, g, b) = rgb(x, y);
                let pixel = swizzle(order, r, g, b);
                let offset = y * src.stride + x * 4;
                src.data[offset..offset + 4].copy_from_slice(&pixel);
            }
        }
        let chroma_w = width.div_ceil(2);
        let chroma_h = height.div_ceil(2);
        let mut y_plane = plane(width, pad, height);
        let mut u_plane = plane(chroma_w, pad, chroma_h);
        let mut v_plane = plane(chroma_w, pad, chroma_h);
        let mut uv_plane = plane(chroma_w * 2, pad, chroma_h);
        let job = Job {
            src: src.data.as_ptr(),
            src_stride: src.stride,
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            width,
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            height,
            order,
            y: y_plane.data.as_mut_ptr(),
            y_stride: y_plane.stride,
            u: u_plane.data.as_mut_ptr(),
            u_stride: u_plane.stride,
            v: v_plane.data.as_mut_ptr(),
            v_stride: v_plane.stride,
            uv: uv_plane.data.as_mut_ptr(),
            uv_stride: uv_plane.stride,
            nv12,
        };
        match kernel {
            Kernel::Scalar => unsafe { convert_range(&job, 0, width, 0, height) },
            Kernel::Avx2 => {
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    avx2::execute(&job);
                }
                #[cfg(target_arch = "aarch64")]
                unsafe {
                    neon::execute(&job);
                }
                #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                let _ = job;
            }
        }
        (y_plane, u_plane, v_plane, uv_plane)
    }

    fn assert_plane_eq(actual: &Plane, expected: &Plane) {
        assert_eq!(actual.data.len(), expected.data.len());
        assert_eq!(actual.stride, expected.stride);
        assert_eq!(actual.data, expected.data);
    }

    fn avx2_ready() -> bool {
        simd_runtime()
    }

    #[test]
    fn avx2_matches_scalar_on_odd_sizes_and_padding() {
        if !avx2_ready() {
            return;
        }
        let widths = [
            1, 2, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64, 65, 127, 128, 160, 1919,
        ];
        let heights = [1, 2, 3, 5, 8, 15, 16, 17, 31, 33];
        let pads = [0, 1, 7, 16, 63];
        for width in widths {
            for height in heights {
                for pad in pads {
                    let rgb = |x: usize, y: usize| {
                        (
                            (x.wrapping_mul(17).wrapping_add(y.wrapping_mul(31))) as u8,
                            (x.wrapping_mul(13)
                                .wrapping_add(y.wrapping_mul(7))
                                .wrapping_add(40)) as u8,
                            (x.wrapping_mul(3)
                                .wrapping_add(y.wrapping_mul(19))
                                .wrapping_add(90)) as u8,
                        )
                    };
                    for (order, nv12) in [
                        (ChannelOrder::Bgr, false),
                        (ChannelOrder::Bgr, true),
                        (ChannelOrder::Rgb, false),
                        (ChannelOrder::Rgb, true),
                    ] {
                        let scalar =
                            run_kernel(Kernel::Scalar, order, nv12, width, height, pad, rgb);
                        let vector = run_kernel(Kernel::Avx2, order, nv12, width, height, pad, rgb);
                        assert_plane_eq(&vector.0, &scalar.0);
                        assert_plane_eq(&vector.1, &scalar.1);
                        assert_plane_eq(&vector.2, &scalar.2);
                        assert_plane_eq(&vector.3, &scalar.3);
                    }
                }
            }
        }
    }

    #[test]
    fn avx2_matches_scalar_for_all_saturated_chroma_blocks() {
        if !avx2_ready() {
            return;
        }
        let rgb = |x: usize, y: usize| {
            let block = (y / 2) * 64 + x / 2;
            let pixel = (y % 2) * 2 + x % 2;
            let bits = block >> (pixel * 3);
            let channel = |bit| if bits & bit == 0 { 0 } else { 255 };
            (channel(1), channel(2), channel(4))
        };
        for order in [ChannelOrder::Bgr, ChannelOrder::Rgb] {
            for nv12 in [false, true] {
                let scalar = run_kernel(Kernel::Scalar, order, nv12, 128, 128, 7, rgb);
                let vector = run_kernel(Kernel::Avx2, order, nv12, 128, 128, 7, rgb);
                assert_plane_eq(&vector.0, &scalar.0);
                assert_plane_eq(&vector.1, &scalar.1);
                assert_plane_eq(&vector.2, &scalar.2);
                assert_plane_eq(&vector.3, &scalar.3);
            }
        }
    }

    fn assert_flat(width: usize, height: usize, pad: usize, nv12: bool) {
        let rgb = |_: usize, _: usize| (220u8, 40u8, 40u8);
        for order in [ChannelOrder::Bgr, ChannelOrder::Rgb] {
            for kernel in [Kernel::Scalar, Kernel::Avx2] {
                if matches!(kernel, Kernel::Avx2) && !avx2_ready() {
                    continue;
                }
                let (y_plane, u_plane, v_plane, uv_plane) =
                    run_kernel(kernel, order, nv12, width, height, pad, rgb);
                assert_active(&y_plane, height, 83);
                if nv12 {
                    assert_nv12(&uv_plane, height.div_ceil(2), 110, 207);
                } else {
                    assert_active(&u_plane, height.div_ceil(2), 110);
                    assert_active(&v_plane, height.div_ceil(2), 207);
                }
            }
        }
    }

    fn assert_active(plane: &Plane, rows: usize, value: u8) {
        for row in 0..rows {
            let start = row * plane.stride;
            assert!(
                plane.data[start..start + plane.row_bytes]
                    .iter()
                    .all(|byte| *byte == value),
                "row {row} expected {value}, got {:?}",
                &plane.data[start..start + plane.row_bytes.min(8)]
            );
            assert!(
                plane.data[start + plane.row_bytes..start + plane.stride]
                    .iter()
                    .all(|byte| *byte == 0xA5)
            );
        }
    }

    fn assert_nv12(plane: &Plane, rows: usize, cb: u8, cr: u8) {
        for row in 0..rows {
            let start = row * plane.stride;
            for (index, byte) in plane.data[start..start + plane.row_bytes]
                .iter()
                .enumerate()
            {
                let expected = if index % 2 == 0 { cb } else { cr };
                assert_eq!(*byte, expected, "uv {row}:{index}");
            }
            assert!(
                plane.data[start + plane.row_bytes..start + plane.stride]
                    .iter()
                    .all(|byte| *byte == 0xA5)
            );
        }
    }

    #[test]
    fn flat_220_40_40_is_yuv_83_110_207() {
        for nv12 in [false, true] {
            for (width, height, pad) in [
                (1, 1, 0),
                (2, 2, 0),
                (3, 3, 5),
                (7, 5, 1),
                (8, 2, 0),
                (8, 8, 16),
                (15, 9, 3),
                (31, 17, 7),
                (32, 16, 0),
                (33, 17, 13),
                (64, 18, 63),
            ] {
                assert_flat(width, height, pad, nv12);
            }
        }
    }

    #[test]
    fn two_by_two_box_average_matches_reference() {
        let sample = |x: usize, y: usize| match (x, y) {
            (0, 0) => (10, 20, 30),
            (1, 0) => (40, 50, 60),
            (0, 1) => (70, 80, 90),
            (1, 1) => (100, 110, 120),
            _ => (0, 0, 0),
        };
        let (y_plane, u_plane, v_plane, _) =
            run_kernel(Kernel::Scalar, ChannelOrder::Bgr, false, 2, 2, 4, sample);
        assert_eq!(y_plane.data[0], 32);
        assert_eq!(y_plane.data[1], 58);
        assert_eq!(y_plane.data[y_plane.stride], 84);
        assert_eq!(y_plane.data[y_plane.stride + 1], 109);
        assert_eq!(u_plane.data[0], 133);
        assert_eq!(v_plane.data[0], 123);
        assert_eq!(y_plane.data[2], 0xA5);

        if !avx2_ready() {
            return;
        }
        let (vector_y, vector_u, vector_v, _) =
            run_kernel(Kernel::Avx2, ChannelOrder::Rgb, false, 8, 2, 8, sample);
        assert_eq!(vector_y.data[0], 32);
        assert_eq!(vector_y.data[1], 58);
        assert_eq!(vector_y.data[vector_y.stride], 84);
        assert_eq!(vector_y.data[vector_y.stride + 1], 109);
        assert_eq!(vector_u.data[0], 133);
        assert_eq!(vector_v.data[0], 123);
        let scalar = run_kernel(Kernel::Scalar, ChannelOrder::Rgb, false, 8, 2, 8, sample);
        assert_plane_eq(&vector_y, &scalar.0);
        assert_plane_eq(&vector_u, &scalar.1);
        assert_plane_eq(&vector_v, &scalar.2);
    }

    #[test]
    fn color_bars_match_expected_luma() {
        let colors = [
            (255, 0, 0, 63u8, 102u8, 240u8),
            (0, 255, 0, 173, 42, 26),
            (0, 0, 255, 32, 240, 118),
            (0, 0, 0, 16, 128, 128),
            (255, 255, 255, 235, 128, 128),
            (128, 128, 128, 126, 128, 128),
        ];
        let rgb = |x: usize, _: usize| {
            let (r, g, b, _, _, _) = colors[x / 32];
            (r, g, b)
        };
        for order in [ChannelOrder::Bgr, ChannelOrder::Rgb] {
            for nv12 in [false, true] {
                let (y_plane, u_plane, v_plane, uv_plane) =
                    run_kernel(Kernel::Scalar, order, nv12, 192, 32, 8, rgb);
                check_bars(&y_plane, &u_plane, &v_plane, &uv_plane, nv12, &colors);
                if avx2_ready() {
                    let (y_plane, u_plane, v_plane, uv_plane) =
                        run_kernel(Kernel::Avx2, order, nv12, 192, 32, 8, rgb);
                    check_bars(&y_plane, &u_plane, &v_plane, &uv_plane, nv12, &colors);
                }
            }
        }
    }

    fn check_bars(
        y_plane: &Plane,
        u_plane: &Plane,
        v_plane: &Plane,
        uv_plane: &Plane,
        nv12: bool,
        colors: &[(u8, u8, u8, u8, u8, u8)],
    ) {
        for (index, (_, _, _, ey, eu, ev)) in colors.iter().enumerate() {
            let x = index * 32 + 16;
            let actual = y_plane.data[16 * y_plane.stride + x];
            assert!(
                actual.abs_diff(*ey) <= 1,
                "luma bar {index}: {actual} vs {ey}"
            );
            let (cb, cr) = if nv12 {
                let offset = 8 * uv_plane.stride + x;
                (uv_plane.data[offset], uv_plane.data[offset + 1])
            } else {
                let cx = x / 2;
                (
                    u_plane.data[8 * u_plane.stride + cx],
                    v_plane.data[8 * v_plane.stride + cx],
                )
            };
            assert!(cb.abs_diff(*eu) <= 1, "cb bar {index}: {cb} vs {eu}");
            assert!(cr.abs_diff(*ev) <= 1, "cr bar {index}: {cr} vs {ev}");
        }
    }

    #[test]
    fn swscale_fast_bilinear_stays_within_tolerance() {
        ffmpeg::init().unwrap();
        let gradient = |x: usize, y: usize, width: usize, height: usize| {
            let width = width.max(1);
            let height = height.max(1);
            (
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                ((x + y) * 255 / (width + height)) as u8,
            )
        };
        for (width, height) in [(32u32, 32u32), (64, 48), (320, 180)] {
            compare_swscale(Pixel::YUV420P, width, height, gradient);
        }
        compare_swscale(Pixel::YUV420P, 48, 24, |_, _, _, _| (220, 40, 40));
        compare_swscale(Pixel::NV12, 320, 180, gradient);
    }

    fn compare_swscale(
        format: Pixel,
        width: u32,
        height: u32,
        rgb: impl Fn(usize, usize, usize, usize) -> (u8, u8, u8),
    ) {
        let width_px = width as usize;
        let height_px = height as usize;
        let mut src = frame::Video::new(Pixel::BGRZ, width, height);
        if !avx2_ready() {
            let mut dst = frame::Video::new(format, width, height);
            assert!(!try_convert(&src, &mut dst), "{format:?} {width}x{height}");
            return;
        }
        let stride = src.stride(0);
        for y in 0..height_px {
            for x in 0..width_px {
                let (r, g, b) = rgb(x, y, width_px, height_px);
                let offset = y * stride + x * 4;
                src.data_mut(0)[offset..offset + 4].copy_from_slice(&[b, g, r, 255]);
            }
        }
        let mut scaler = bt709_scaler(format, width, height);
        let mut sws = frame::Video::new(format, width, height);
        scaler.run(&src, &mut sws).unwrap();
        let mut ours = frame::Video::new(format, width, height);
        assert!(try_convert(&src, &mut ours), "{format:?} {width}x{height}");
        let y_stats = plane_delta(&ours, &sws, 0, width as usize, height as usize);
        let chroma_h = (height as usize).div_ceil(2);
        assert!(
            y_stats.max_diff <= 2 && y_stats.mean < 1.0,
            "{format:?} {width}x{height} luma max {} mean {:.3} at {},{}",
            y_stats.max_diff,
            y_stats.mean,
            y_stats.col,
            y_stats.row
        );
        if format == Pixel::NV12 {
            let uv_stats = plane_delta(&ours, &sws, 1, width as usize, chroma_h);
            assert!(
                uv_stats.max_diff <= 3 && uv_stats.mean < 1.5,
                "{format:?} {width}x{height} chroma max {} mean {:.3} at {},{}",
                uv_stats.max_diff,
                uv_stats.mean,
                uv_stats.col,
                uv_stats.row
            );
        } else {
            let chroma_w = (width as usize).div_ceil(2);
            let u_stats = plane_delta(&ours, &sws, 1, chroma_w, chroma_h);
            let v_stats = plane_delta(&ours, &sws, 2, chroma_w, chroma_h);
            assert!(
                u_stats.max_diff <= 3
                    && v_stats.max_diff <= 3
                    && u_stats.mean < 1.5
                    && v_stats.mean < 1.5,
                "{format:?} {width}x{height} chroma u max {} mean {:.3} at {},{} v max {} mean {:.3} at {},{}",
                u_stats.max_diff,
                u_stats.mean,
                u_stats.col,
                u_stats.row,
                v_stats.max_diff,
                v_stats.mean,
                v_stats.col,
                v_stats.row
            );
        }
    }

    struct PlaneStats {
        max_diff: u8,
        mean: f64,
        col: usize,
        row: usize,
    }

    fn plane_delta(
        actual: &frame::Video,
        expected: &frame::Video,
        plane: usize,
        width: usize,
        height: usize,
    ) -> PlaneStats {
        let mut max_diff = 0u8;
        let mut sum = 0u64;
        let mut count = 0u64;
        let mut col = 0;
        let mut row = 0;
        for y in 0..height {
            let actual_row = &actual.data(plane)[y * actual.stride(plane)..];
            let expected_row = &expected.data(plane)[y * expected.stride(plane)..];
            for x in 0..width {
                let diff = actual_row[x].abs_diff(expected_row[x]);
                sum += u64::from(diff);
                count += 1;
                if diff > max_diff {
                    max_diff = diff;
                    col = x;
                    row = y;
                }
            }
        }
        PlaneStats {
            max_diff,
            mean: sum as f64 / count as f64,
            col,
            row,
        }
    }

    #[test]
    fn odd_sizes_convert_or_scale_matches_swscale() {
        ffmpeg::init().unwrap();
        for (width, height) in [(1u32, 2), (2, 1), (65, 64), (64, 63), (65, 63), (31, 17)] {
            let mut src = frame::Video::new(Pixel::BGRZ, width, height);
            let stride = src.stride(0);
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let offset = y * stride + x * 4;
                    src.data_mut(0)[offset..offset + 4].copy_from_slice(&[
                        (x.wrapping_mul(3).wrapping_add(y)) as u8,
                        (y.wrapping_mul(5).wrapping_add(40)) as u8,
                        (x.wrapping_mul(7).wrapping_add(90)) as u8,
                        255,
                    ]);
                }
            }
            let mut probe = frame::Video::new(Pixel::YUV420P, width, height);
            assert!(!try_convert(&src, &mut probe), "{width}x{height} yuv420p");
            let mut nv12 = frame::Video::new(Pixel::NV12, width, height);
            assert!(!try_convert(&src, &mut nv12), "{width}x{height} nv12");

            let mut via_scaler = bt709_scaler(Pixel::YUV420P, width, height);
            let mut via = frame::Video::new(Pixel::YUV420P, width, height);
            convert_or_scale(&src, &mut via, &mut via_scaler).unwrap();
            let mut direct_scaler = bt709_scaler(Pixel::YUV420P, width, height);
            let mut direct = frame::Video::new(Pixel::YUV420P, width, height);
            direct_scaler.run(&src, &mut direct).unwrap();
            assert_frames_eq(&via, &direct, width, height);
        }
    }

    fn bt709_scaler(format: Pixel, width: u32, height: u32) -> ffmpeg::software::scaling::Context {
        let mut scaler = ffmpeg::software::scaling::Context::get(
            Pixel::BGRZ,
            width,
            height,
            format,
            width,
            height,
            ffmpeg::software::scaling::flag::Flags::FAST_BILINEAR,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, Pixel::BGRZ, format).unwrap();
        scaler
    }

    fn assert_frames_eq(actual: &frame::Video, expected: &frame::Video, width: u32, height: u32) {
        for plane in 0..expected.planes() {
            let row_bytes = expected.plane_width(plane) as usize;
            for row in 0..expected.plane_height(plane) as usize {
                let got = &actual.data(plane)[row * actual.stride(plane)..][..row_bytes];
                let want = &expected.data(plane)[row * expected.stride(plane)..][..row_bytes];
                assert_eq!(got, want, "{width}x{height} plane {plane} row {row}");
            }
        }
    }

    #[test]
    fn other_formats_and_scaling_stay_on_swscale() {
        ffmpeg::init().unwrap();
        let src = frame::Video::new(Pixel::BGRZ, 32, 16);
        let mut scaled = frame::Video::new(Pixel::YUV420P, 16, 16);
        assert!(!try_convert(&src, &mut scaled));
        let rgb24 = frame::Video::new(Pixel::RGB24, 32, 16);
        let mut yuv = frame::Video::new(Pixel::YUV420P, 32, 16);
        assert!(!try_convert(&rgb24, &mut yuv));
        let yuv_src = frame::Video::new(Pixel::YUV420P, 32, 16);
        assert!(!try_convert(&yuv_src, &mut yuv));

        // 32×16 → 24×10 is not an exact 2× (and neither is 2560×1440 → 1920×1080).
        let mut scaler = ffmpeg::software::scaling::Context::get(
            Pixel::BGRA,
            32,
            16,
            Pixel::YUV420P,
            24,
            10,
            ffmpeg::software::scaling::flag::Flags::BICUBIC,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, Pixel::BGRA, Pixel::YUV420P)
            .unwrap();
        let mut bgra = frame::Video::new(Pixel::BGRA, 32, 16);
        for (index, byte) in bgra.data_mut(0).iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let mut via_helper = frame::Video::new(Pixel::YUV420P, 24, 10);
        let mut direct = frame::Video::new(Pixel::YUV420P, 24, 10);
        assert!(!try_convert(&bgra, &mut via_helper));
        convert_or_scale(&bgra, &mut via_helper, &mut scaler).unwrap();
        scaler.run(&bgra, &mut direct).unwrap();
        for plane in 0..direct.planes() {
            let width = direct.plane_width(plane) as usize;
            for row in 0..direct.plane_height(plane) as usize {
                let got = &via_helper.data(plane)[row * via_helper.stride(plane)..][..width];
                let expect = &direct.data(plane)[row * direct.stride(plane)..][..width];
                assert_eq!(got, expect);
            }
        }
    }

    fn run_box(
        kernel: Kernel,
        order: ChannelOrder,
        nv12: bool,
        dst_width: usize,
        dst_height: usize,
        pad: usize,
        rgb: impl Fn(usize, usize) -> (u8, u8, u8),
    ) -> (Plane, Plane, Plane, Plane) {
        let src_w = dst_width * 2;
        let src_h = dst_height * 2;
        let mut src = plane(src_w * 4, pad, src_h);
        for y in 0..src_h {
            for x in 0..src_w {
                let (r, g, b) = rgb(x, y);
                let pixel = swizzle(order, r, g, b);
                let offset = y * src.stride + x * 4;
                src.data[offset..offset + 4].copy_from_slice(&pixel);
            }
        }
        let chroma_w = dst_width / 2;
        let chroma_h = dst_height / 2;
        let mut y_plane = plane(dst_width, pad, dst_height);
        let mut u_plane = plane(chroma_w, pad, chroma_h);
        let mut v_plane = plane(chroma_w, pad, chroma_h);
        let mut uv_plane = plane(chroma_w * 2, pad, chroma_h);
        let job = BoxJob {
            src: src.data.as_ptr(),
            src_stride: src.stride,
            order,
            y: y_plane.data.as_mut_ptr(),
            y_stride: y_plane.stride,
            u: u_plane.data.as_mut_ptr(),
            u_stride: u_plane.stride,
            v: v_plane.data.as_mut_ptr(),
            v_stride: v_plane.stride,
            uv: uv_plane.data.as_mut_ptr(),
            uv_stride: uv_plane.stride,
            nv12,
            dst_width,
            dst_height,
        };
        match kernel {
            Kernel::Scalar => unsafe { convert_box2(&job, 0, dst_width, 0, dst_height) },
            Kernel::Avx2 => {
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    avx2::execute_box(&job);
                }
                #[cfg(target_arch = "aarch64")]
                unsafe {
                    neon::execute_box(&job);
                }
                #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                let _ = job;
            }
        }
        (y_plane, u_plane, v_plane, uv_plane)
    }

    #[test]
    fn box2_uniform_and_quad_match_formula() {
        let uniforms = [
            ((220u8, 40u8, 40u8), 83u8, 110u8, 207u8),
            ((0, 0, 0), 16, 128, 128),
            ((255, 255, 255), 235, 128, 128),
            ((128, 128, 128), 126, 128, 128),
        ];
        let sizes = [(2usize, 2usize), (8, 2), (10, 4), (16, 8)];
        for ((r, g, b), ey, eu, ev) in uniforms {
            for (dw, dh) in sizes {
                for nv12 in [false, true] {
                    for order in [ChannelOrder::Bgr, ChannelOrder::Rgb] {
                        for kernel in [Kernel::Scalar, Kernel::Avx2] {
                            if matches!(kernel, Kernel::Avx2) && !avx2_ready() {
                                continue;
                            }
                            let (y_plane, u_plane, v_plane, uv_plane) =
                                run_box(kernel, order, nv12, dw, dh, 7, |_, _| (r, g, b));
                            assert_active(&y_plane, dh, ey);
                            if nv12 {
                                assert_nv12(&uv_plane, dh / 2, eu, ev);
                            } else {
                                assert_active(&u_plane, dh / 2, eu);
                                assert_active(&v_plane, dh / 2, ev);
                            }
                        }
                    }
                }
            }
        }

        let quad = |x: usize, y: usize| match (x % 2, y % 2) {
            (0, 0) => (10u8, 20u8, 30u8),
            (1, 0) => (40, 50, 60),
            (0, 1) => (70, 80, 90),
            _ => (100, 110, 120),
        };
        for (dw, dh) in sizes {
            for nv12 in [false, true] {
                for order in [ChannelOrder::Bgr, ChannelOrder::Rgb] {
                    for kernel in [Kernel::Scalar, Kernel::Avx2] {
                        if matches!(kernel, Kernel::Avx2) && !avx2_ready() {
                            continue;
                        }
                        let (y_plane, u_plane, v_plane, uv_plane) =
                            run_box(kernel, order, nv12, dw, dh, 3, quad);
                        assert_active(&y_plane, dh, 71);
                        if nv12 {
                            assert_nv12(&uv_plane, dh / 2, 133, 123);
                        } else {
                            assert_active(&u_plane, dh / 2, 133);
                            assert_active(&v_plane, dh / 2, 123);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn box2_avx2_matches_scalar_on_tails_and_padding() {
        if !avx2_ready() {
            return;
        }
        let widths = [2usize, 4, 6, 8, 10, 14, 16, 18, 30, 32, 34];
        let heights = [2usize, 4, 6, 10];
        let pads = [0usize, 1, 7, 63];
        let rgb = |x: usize, y: usize| {
            (
                (x.wrapping_mul(17).wrapping_add(y.wrapping_mul(31))) as u8,
                (x.wrapping_mul(13)
                    .wrapping_add(y.wrapping_mul(7))
                    .wrapping_add(40)) as u8,
                (x.wrapping_mul(3)
                    .wrapping_add(y.wrapping_mul(19))
                    .wrapping_add(90)) as u8,
            )
        };
        for width in widths {
            for height in heights {
                for pad in pads {
                    for (order, nv12) in [
                        (ChannelOrder::Bgr, false),
                        (ChannelOrder::Bgr, true),
                        (ChannelOrder::Rgb, false),
                        (ChannelOrder::Rgb, true),
                    ] {
                        let scalar = run_box(Kernel::Scalar, order, nv12, width, height, pad, rgb);
                        let vector = run_box(Kernel::Avx2, order, nv12, width, height, pad, rgb);
                        assert_plane_eq(&vector.0, &scalar.0);
                        assert_plane_eq(&vector.1, &scalar.1);
                        assert_plane_eq(&vector.2, &scalar.2);
                        assert_plane_eq(&vector.3, &scalar.3);
                    }
                }
            }
        }
    }

    #[test]
    fn exact_2x_try_convert_matches_scalar_formula() {
        ffmpeg::init().unwrap();
        if !avx2_ready() {
            let src = frame::Video::new(Pixel::BGRZ, 32, 16);
            let mut dst = frame::Video::new(Pixel::YUV420P, 16, 8);
            assert!(!try_convert(&src, &mut dst));
            return;
        }
        let rgb = |x: usize, y: usize| {
            (
                (x.wrapping_mul(17).wrapping_add(y.wrapping_mul(31))) as u8,
                (x.wrapping_mul(13)
                    .wrapping_add(y.wrapping_mul(7))
                    .wrapping_add(40)) as u8,
                (x.wrapping_mul(3)
                    .wrapping_add(y.wrapping_mul(19))
                    .wrapping_add(90)) as u8,
            )
        };
        let small = [
            (Pixel::BGRZ, Pixel::YUV420P),
            (Pixel::BGRA, Pixel::YUV420P),
            (Pixel::RGBA, Pixel::NV12),
            (Pixel::RGBZ, Pixel::NV12),
            (Pixel::BGRZ, Pixel::NV12),
            (Pixel::RGBA, Pixel::YUV420P),
        ];
        for (src_fmt, dst_fmt) in small {
            for (dw, dh) in [(2u32, 2u32), (8, 2), (10, 4), (18, 6), (34, 18)] {
                assert_frame_box(src_fmt, dst_fmt, dw, dh, rgb);
            }
        }
        assert_frame_box(Pixel::BGRZ, Pixel::YUV420P, 320, 180, rgb);
        assert_frame_box(Pixel::BGRA, Pixel::NV12, 958, 2, rgb);

        let mut scaled_src = frame::Video::new(Pixel::BGRZ, 64, 32);
        {
            let stride = scaled_src.stride(0);
            let data = scaled_src.data_mut(0);
            for y in 0..32 {
                for x in 0..64 {
                    let (r, g, b) = rgb(x, y);
                    let offset = y * stride + x * 4;
                    data[offset..offset + 4].copy_from_slice(&[b, g, r, 255]);
                }
            }
        }
        let mut via = frame::Video::new(Pixel::YUV420P, 32, 16);
        let mut scalar_dst = frame::Video::new(Pixel::YUV420P, 32, 16);
        let mut scaler = ffmpeg::software::scaling::Context::get(
            Pixel::BGRZ,
            64,
            32,
            Pixel::YUV420P,
            32,
            16,
            ffmpeg::software::scaling::flag::Flags::BICUBIC,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, Pixel::BGRZ, Pixel::YUV420P)
            .unwrap();
        convert_or_scale(&scaled_src, &mut via, &mut scaler).unwrap();
        scalar_box_frame(&scaled_src, &mut scalar_dst);
        assert_max_diff(&via, &scalar_dst, 0);

        let src = frame::Video::new(Pixel::RGB24, 8, 8);
        let mut dst = frame::Video::new(Pixel::YUV420P, 4, 4);
        assert!(!try_convert(&src, &mut dst));
        let yuv_src = frame::Video::new(Pixel::YUV420P, 8, 8);
        assert!(!try_convert(&yuv_src, &mut dst));
    }

    #[test]
    fn odd_and_non_exact_ratios_stay_off_the_box() {
        ffmpeg::init().unwrap();
        for (sw, sh, dw, dh) in [
            (6u32, 6u32, 3u32, 3u32),
            (10, 8, 5, 4),
            (8, 6, 4, 3),
            (7, 4, 7, 4),
            (32, 16, 16, 16),
        ] {
            let src = frame::Video::new(Pixel::BGRZ, sw, sh);
            let mut yuv = frame::Video::new(Pixel::YUV420P, dw, dh);
            assert!(!try_convert(&src, &mut yuv), "{sw}x{sh}->{dw}x{dh} yuv");
            let mut nv = frame::Video::new(Pixel::NV12, dw, dh);
            assert!(!try_convert(&src, &mut nv), "{sw}x{sh}->{dw}x{dh} nv12");
        }

        // Same ratio as 2560×1440 → 1920×1080. Not an exact 2×.
        let src = frame::Video::new(Pixel::BGRZ, 2560, 1440);
        let mut yuv = frame::Video::new(Pixel::YUV420P, 1920, 1080);
        assert!(!try_convert(&src, &mut yuv));
        let mut nv = frame::Video::new(Pixel::NV12, 1920, 1080);
        assert!(!try_convert(&src, &mut nv));

        let mut small = frame::Video::new(Pixel::BGRA, 32, 24);
        for (index, byte) in small.data_mut(0).iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let mut scaler = ffmpeg::software::scaling::Context::get(
            Pixel::BGRA,
            32,
            24,
            Pixel::YUV420P,
            24,
            18,
            ffmpeg::software::scaling::flag::Flags::BICUBIC,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, Pixel::BGRA, Pixel::YUV420P)
            .unwrap();
        let mut via = frame::Video::new(Pixel::YUV420P, 24, 18);
        let mut direct = frame::Video::new(Pixel::YUV420P, 24, 18);
        assert!(!try_convert(&small, &mut via));
        convert_or_scale(&small, &mut via, &mut scaler).unwrap();
        scaler.run(&small, &mut direct).unwrap();
        assert_frames_eq(&via, &direct, 24, 18);
    }

    #[test]
    fn box2_ignores_alpha() {
        ffmpeg::init().unwrap();
        if !avx2_ready() {
            return;
        }
        let mut clear = frame::Video::new(Pixel::BGRA, 32, 16);
        let mut opaque = frame::Video::new(Pixel::BGRA, 32, 16);
        for (frame, alpha) in [(&mut clear, 0u8), (&mut opaque, 255u8)] {
            let stride = frame.stride(0);
            let width = frame.width() as usize;
            let height = frame.height() as usize;
            let data = frame.data_mut(0);
            for y in 0..height {
                for x in 0..width {
                    let offset = y * stride + x * 4;
                    data[offset] = (x * 3 + y) as u8;
                    data[offset + 1] = (y * 5 + 40) as u8;
                    data[offset + 2] = (x * 7 + 90) as u8;
                    data[offset + 3] = alpha;
                }
            }
        }
        let mut from_clear = frame::Video::new(Pixel::NV12, 16, 8);
        let mut from_opaque = frame::Video::new(Pixel::NV12, 16, 8);
        assert!(try_convert(&clear, &mut from_clear));
        assert!(try_convert(&opaque, &mut from_opaque));
        assert_max_diff(&from_clear, &from_opaque, 0);
    }

    fn assert_frame_box(
        src_fmt: Pixel,
        dst_fmt: Pixel,
        dst_w: u32,
        dst_h: u32,
        rgb: impl Fn(usize, usize) -> (u8, u8, u8),
    ) {
        let order = match src_fmt {
            Pixel::BGRA | Pixel::BGRZ => ChannelOrder::Bgr,
            Pixel::RGBA | Pixel::RGBZ => ChannelOrder::Rgb,
            other => panic!("unsupported source {other:?}"),
        };
        let mut src = frame::Video::new(src_fmt, dst_w * 2, dst_h * 2);
        let width = src.width() as usize;
        let height = src.height() as usize;
        let stride = src.stride(0);
        {
            let data = src.data_mut(0);
            for y in 0..height {
                for x in 0..width {
                    let (r, g, b) = rgb(x, y);
                    let pixel = swizzle(order, r, g, b);
                    let offset = y * stride + x * 4;
                    data[offset..offset + 4].copy_from_slice(&pixel);
                }
            }
        }
        let mut scalar = frame::Video::new(dst_fmt, dst_w, dst_h);
        let mut kernel = frame::Video::new(dst_fmt, dst_w, dst_h);
        scalar_box_frame(&src, &mut scalar);
        assert!(
            try_convert(&src, &mut kernel),
            "{src_fmt:?}->{dst_fmt:?} {dst_w}x{dst_h}"
        );
        assert_max_diff(&kernel, &scalar, 0);
    }

    fn scalar_box_frame(src: &frame::Video, dst: &mut frame::Video) {
        let order = match src.format() {
            Pixel::BGRA | Pixel::BGRZ => ChannelOrder::Bgr,
            Pixel::RGBA | Pixel::RGBZ => ChannelOrder::Rgb,
            other => panic!("scalar box source {other:?}"),
        };
        let nv12 = match dst.format() {
            Pixel::YUV420P => false,
            Pixel::NV12 => true,
            other => panic!("scalar box dest {other:?}"),
        };
        let dst_width = dst.width() as usize;
        let dst_height = dst.height() as usize;
        let src_stride = src.stride(0);
        let y_stride = dst.stride(0);
        let u_stride = if nv12 { 0 } else { dst.stride(1) };
        let v_stride = if nv12 { 0 } else { dst.stride(2) };
        let uv_stride = if nv12 { dst.stride(1) } else { 0 };
        let src_ptr = src.data(0).as_ptr();
        let y_ptr = dst.data_mut(0).as_mut_ptr();
        let (u_ptr, v_ptr, uv_ptr) = if nv12 {
            (
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dst.data_mut(1).as_mut_ptr(),
            )
        } else {
            let u_ptr = dst.data_mut(1).as_mut_ptr();
            let v_ptr = dst.data_mut(2).as_mut_ptr();
            (u_ptr, v_ptr, std::ptr::null_mut())
        };
        let job = BoxJob {
            src: src_ptr,
            src_stride,
            order,
            y: y_ptr,
            y_stride,
            u: u_ptr,
            u_stride,
            v: v_ptr,
            v_stride,
            uv: uv_ptr,
            uv_stride,
            nv12,
            dst_width,
            dst_height,
        };
        unsafe { convert_box2(&job, 0, dst_width, 0, dst_height) };
    }

    fn assert_max_diff(actual: &frame::Video, expected: &frame::Video, limit: u8) {
        let width = actual.width() as usize;
        let height = actual.height() as usize;
        let y_stats = plane_delta(actual, expected, 0, width, height);
        assert!(
            y_stats.max_diff <= limit,
            "luma max {} mean {:.3} at {},{}",
            y_stats.max_diff,
            y_stats.mean,
            y_stats.col,
            y_stats.row
        );
        let chroma_h = height / 2;
        if actual.format() == Pixel::NV12 {
            let stats = plane_delta(actual, expected, 1, width, chroma_h);
            assert!(
                stats.max_diff <= limit,
                "nv12 max {} mean {:.3} at {},{}",
                stats.max_diff,
                stats.mean,
                stats.col,
                stats.row
            );
        } else {
            let chroma_w = width / 2;
            for plane in [1usize, 2] {
                let stats = plane_delta(actual, expected, plane, chroma_w, chroma_h);
                assert!(
                    stats.max_diff <= limit,
                    "plane {plane} max {} mean {:.3} at {},{}",
                    stats.max_diff,
                    stats.mean,
                    stats.col,
                    stats.row
                );
            }
        }
    }

    #[test]
    #[ignore = "release timing bench, run with --ignored --nocapture"]
    fn bench_bgrz_to_yuv420p() {
        ffmpeg::init().unwrap();
        let model = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find(|line| line.starts_with("model name"))
                    .and_then(|line| line.split(':').nth(1))
                    .map(|value| value.trim().to_string())
            })
            .unwrap_or_else(|| "unknown".into());
        println!("cpu: {model}");
        println!("simd: {}", avx2_ready());
        println!("warmup excluded from n; median is the middle sorted sample");
        for (width, height) in [(1280, 720), (1920, 1080), (3840, 2160)] {
            bench_conversion(width, height);
        }
        for (width, height) in [(1280, 720), (1920, 1080), (3840, 2160)] {
            bench_queue_frame(width, height);
        }
    }

    fn bench_conversion(width: u32, height: u32) {
        let mut src = frame::Video::new(Pixel::BGRZ, width, height);
        fill_gradient(&mut src);
        let mut kernel_dst = frame::Video::new(Pixel::YUV420P, width, height);
        let mut sws_dst = frame::Video::new(Pixel::YUV420P, width, height);
        let mut scaler = ffmpeg::software::scaling::Context::get(
            Pixel::BGRZ,
            width,
            height,
            Pixel::YUV420P,
            width,
            height,
            ffmpeg::software::scaling::flag::Flags::FAST_BILINEAR,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, Pixel::BGRZ, Pixel::YUV420P)
            .unwrap();
        let sws = time_median(5, 31, || {
            scaler.run(&src, &mut sws_dst).unwrap();
            std::hint::black_box(sws_dst.data(0).as_ptr());
        });
        let kernel = time_median(5, 31, || {
            assert!(try_convert(&src, &mut kernel_dst));
            std::hint::black_box(kernel_dst.data(0).as_ptr());
            std::hint::black_box(kernel_dst.data(1).as_ptr());
        });
        println!(
            "{width}x{height} swscale_fast_bilinear_bt709 median {:.3} ms n=31",
            sws / 1_000_000.0
        );
        println!(
            "{width}x{height} bt709_kernel median {:.3} ms n=31 speedup {:.2}x",
            kernel / 1_000_000.0,
            sws / kernel
        );
    }

    fn bench_queue_frame(width: u32, height: u32) {
        let info = cap_media_info::VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, width, height, 30);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bench.mp4");
        let mut output = ffmpeg::format::output_as(&path, "mp4").unwrap();
        let mut encoder = super::super::h264::H264Encoder::builder(info)
            .with_preset(super::super::h264::H264Preset::Ultrafast)
            .with_encoder_priority_override(&["libx264"])
            .build(&mut output)
            .unwrap();
        let mut sink = crate::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        let mut frames = Vec::new();
        for _ in 0..11 {
            let mut frame = frame::Video::new(Pixel::BGRZ, width, height);
            fill_gradient(&mut frame);
            frames.push(frame);
        }
        for index in 0..2 {
            encoder
                .queue_frame_to(
                    frames.pop().unwrap(),
                    std::time::Duration::from_millis(index * 33),
                    &mut sink,
                )
                .unwrap();
            sink.take();
        }
        let mut samples = Vec::with_capacity(9);
        for index in 0..9 {
            let frame = frames.pop().unwrap();
            let started = std::time::Instant::now();
            encoder
                .queue_frame_to(
                    frame,
                    std::time::Duration::from_millis((index + 2) * 33),
                    &mut sink,
                )
                .unwrap();
            samples.push(started.elapsed().as_nanos());
            sink.take();
        }
        samples.sort_unstable();
        println!(
            "{width}x{height} queue_frame_to_libx264_ultrafast median {:.3} ms n=9",
            samples[samples.len() / 2] as f64 / 1_000_000.0
        );
    }

    fn fill_gradient(frame: &mut frame::Video) {
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let stride = frame.stride(0);
        let data = frame.data_mut(0);
        for y in 0..height {
            for x in 0..width {
                let offset = y * stride + x * 4;
                data[offset] = (x * 255 / width.max(1)) as u8;
                data[offset + 1] = (y * 255 / height.max(1)) as u8;
                data[offset + 2] = ((x + y) % 256) as u8;
                data[offset + 3] = 255;
            }
        }
    }

    fn time_median(warmup: usize, runs: usize, mut body: impl FnMut()) -> f64 {
        for _ in 0..warmup {
            body();
        }
        let mut samples = Vec::with_capacity(runs);
        for _ in 0..runs {
            let started = std::time::Instant::now();
            body();
            samples.push(started.elapsed().as_nanos());
        }
        samples.sort_unstable();
        samples[samples.len() / 2] as f64
    }

    fn time_spread(warmup: usize, runs: usize, mut body: impl FnMut()) -> (u128, u128, u128) {
        for _ in 0..warmup {
            body();
        }
        let mut samples = Vec::with_capacity(runs);
        for _ in 0..runs {
            let started = std::time::Instant::now();
            body();
            samples.push(started.elapsed().as_nanos());
        }
        samples.sort_unstable();
        (
            samples[samples.len() / 2],
            samples[0],
            samples[samples.len() - 1],
        )
    }

    fn print_spread(label: &str, spread: (u128, u128, u128)) {
        let ms = |ns: u128| ns as f64 / 1_000_000.0;
        println!(
            "3840x2160->1920x1080 {label} median {:.3} ms min {:.3} max {:.3} n=31 warmup=5",
            ms(spread.0),
            ms(spread.1),
            ms(spread.2)
        );
    }

    #[test]
    #[ignore = "release timing bench, run with --ignored --nocapture"]
    fn bench_bgrz_box2_4k_to_1080() {
        ffmpeg::init().unwrap();
        assert!(avx2_ready(), "exact 2x bench requires SIMD");
        let model = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find(|line| line.starts_with("model name"))
                    .and_then(|line| line.split(':').nth(1))
                    .map(|value| value.trim().to_string())
            })
            .unwrap_or_else(|| "unknown".into());
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0);
        println!("cpu: {model}");
        println!("logical_cpus: {cpus}");
        println!("simd: true");
        println!("debug_assertions: {}", cfg!(debug_assertions));
        println!("warmup excluded from n; median is the middle sorted sample");
        println!("formula: exact 2x box, luma n=4 shift 18, chroma n=16 shift 20, BT.709 limited");

        let src_w = 3840u32;
        let src_h = 2160u32;
        let dst_w = 1920u32;
        let dst_h = 1080u32;
        let mut src = frame::Video::new(Pixel::BGRZ, src_w, src_h);
        fill_smooth(&mut src);
        let mut kernel = frame::Video::new(Pixel::YUV420P, dst_w, dst_h);
        let mut scalar = frame::Video::new(Pixel::YUV420P, dst_w, dst_h);
        let mut sws = frame::Video::new(Pixel::YUV420P, dst_w, dst_h);
        let mut bicubic = ffmpeg::software::scaling::Context::get(
            Pixel::BGRZ,
            src_w,
            src_h,
            Pixel::YUV420P,
            dst_w,
            dst_h,
            ffmpeg::software::scaling::flag::Flags::BICUBIC,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut bicubic, Pixel::BGRZ, Pixel::YUV420P)
            .unwrap();

        let sws_ns = time_spread(5, 31, || {
            bicubic.run(&src, &mut sws).unwrap();
            std::hint::black_box(sws.data(0).as_ptr());
        });
        let kernel_ns = time_spread(5, 31, || {
            assert!(try_convert(&src, &mut kernel));
            std::hint::black_box(kernel.data(0).as_ptr());
            std::hint::black_box(kernel.data(1).as_ptr());
        });
        let scalar_ns = time_spread(5, 31, || {
            scalar_box_frame(&src, &mut scalar);
            std::hint::black_box(scalar.data(0).as_ptr());
            std::hint::black_box(scalar.data(1).as_ptr());
        });
        print_spread("swscale_bicubic_bt709", sws_ns);
        print_spread("exact_2x_bt709_box", kernel_ns);
        println!(
            "3840x2160->1920x1080 exact_2x_bt709_box speedup {:.2}x vs bicubic",
            sws_ns.0 as f64 / kernel_ns.0 as f64
        );
        print_spread("scalar_2x_bt709_box", scalar_ns);

        let y_scalar = plane_delta(&kernel, &scalar, 0, dst_w as usize, dst_h as usize);
        let u_scalar = plane_delta(
            &kernel,
            &scalar,
            1,
            (dst_w / 2) as usize,
            (dst_h / 2) as usize,
        );
        let v_scalar = plane_delta(
            &kernel,
            &scalar,
            2,
            (dst_w / 2) as usize,
            (dst_h / 2) as usize,
        );
        println!(
            "gradient vs scalar luma max {} mean {:.3} cb max {} mean {:.3} cr max {} mean {:.3}",
            y_scalar.max_diff,
            y_scalar.mean,
            u_scalar.max_diff,
            u_scalar.mean,
            v_scalar.max_diff,
            v_scalar.mean
        );
        assert!(
            y_scalar.max_diff <= 1 && u_scalar.max_diff <= 1 && v_scalar.max_diff <= 1,
            "gradient vs scalar exceeds 1"
        );
        let y_stats = plane_delta(&kernel, &sws, 0, dst_w as usize, dst_h as usize);
        let u_stats = plane_delta(&kernel, &sws, 1, (dst_w / 2) as usize, (dst_h / 2) as usize);
        let v_stats = plane_delta(&kernel, &sws, 2, (dst_w / 2) as usize, (dst_h / 2) as usize);
        println!(
            "gradient vs bicubic luma max {} mean {:.3} cb max {} mean {:.3} cr max {} mean {:.3}",
            y_stats.max_diff,
            y_stats.mean,
            u_stats.max_diff,
            u_stats.mean,
            v_stats.max_diff,
            v_stats.mean
        );
        assert!(
            y_stats.max_diff <= 1 && u_stats.max_diff <= 1 && v_stats.max_diff <= 1,
            "gradient vs bicubic exceeds 1"
        );

        let mut nv_kernel = frame::Video::new(Pixel::NV12, dst_w, dst_h);
        let mut nv_scalar = frame::Video::new(Pixel::NV12, dst_w, dst_h);
        assert!(try_convert(&src, &mut nv_kernel));
        scalar_box_frame(&src, &mut nv_scalar);
        assert_max_diff(&nv_kernel, &nv_scalar, 1);
    }

    fn fill_smooth(frame: &mut frame::Video) {
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let stride = frame.stride(0);
        let data = frame.data_mut(0);
        let x_denom = width.max(1);
        let y_denom = height.max(1);
        for y in 0..height {
            for x in 0..width {
                let offset = y * stride + x * 4;
                data[offset] = (x * 255 / x_denom) as u8;
                data[offset + 1] = (y * 255 / y_denom) as u8;
                data[offset + 2] = ((x * 128 / x_denom) + (y * 127 / y_denom)) as u8;
                data[offset + 3] = 255;
            }
        }
    }
}
