use ffmpeg::format::Pixel;
use ffmpeg::frame;

// 16.16 BT.709, full range RGB to limited YUV. The luma row sums to 56284
// (219/255) and each chroma row sums to 0, so a grey pixel stays on the
// limited-range axis (black 16/128/128, white 235/128/128).
#[cfg(any(target_arch = "x86_64", test))]
const Y_R: i32 = 11_966;
#[cfg(any(target_arch = "x86_64", test))]
const Y_G: i32 = 40_254;
#[cfg(any(target_arch = "x86_64", test))]
const Y_B: i32 = 4_064;
#[cfg(any(target_arch = "x86_64", test))]
const CB_R: i32 = -6_596;
#[cfg(any(target_arch = "x86_64", test))]
const CB_G: i32 = -22_189;
#[cfg(any(target_arch = "x86_64", test))]
const CB_B: i32 = 28_785;
#[cfg(any(target_arch = "x86_64", test))]
const CR_R: i32 = 28_785;
#[cfg(any(target_arch = "x86_64", test))]
const CR_G: i32 = -26_145;
#[cfg(any(target_arch = "x86_64", test))]
const CR_B: i32 = -2_640;
#[cfg(any(target_arch = "x86_64", test))]
const ROUND: i32 = 1 << 15;

#[cfg(any(target_arch = "x86_64", test))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelOrder {
    Bgr,
    Rgb,
}

#[cfg(any(target_arch = "x86_64", test))]
struct Job {
    src: *const u8,
    src_stride: usize,
    #[cfg(target_arch = "x86_64")]
    width: usize,
    #[cfg(target_arch = "x86_64")]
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

#[cfg(any(target_arch = "x86_64", test))]
fn luma(r: i32, g: i32, b: i32) -> u8 {
    let y = (Y_R * r + Y_G * g + Y_B * b + ROUND) >> 16;
    (16 + y).clamp(16, 235) as u8
}

#[cfg(any(target_arch = "x86_64", test))]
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

#[cfg(any(target_arch = "x86_64", test))]
fn luma_from_sum(r_sum: i32, g_sum: i32, b_sum: i32, n: i32) -> u8 {
    let shift = 16 + n.trailing_zeros();
    let bias = n << 15;
    let y = (Y_R * r_sum + Y_G * g_sum + Y_B * b_sum + bias) >> shift;
    (16 + y).clamp(16, 235) as u8
}

/// `chroma_from_sum` shifts toward -inf. Truncating `/` disagrees on a negative sum.
#[cfg(any(target_arch = "x86_64", test))]
fn floor_div(n: i64, d: i64) -> i64 {
    let q = n / d;
    let r = n % d;
    if r != 0 && n < 0 { q - 1 } else { q }
}

#[cfg(any(target_arch = "x86_64", test))]
fn luma_from_weight(r_sum: i32, g_sum: i32, b_sum: i32, weight: i32) -> u8 {
    let acc = i64::from(Y_R) * i64::from(r_sum)
        + i64::from(Y_G) * i64::from(g_sum)
        + i64::from(Y_B) * i64::from(b_sum)
        + i64::from(weight) * i64::from(ROUND);
    let y = floor_div(acc, i64::from(weight) << 16);
    (16 + y).clamp(16, 235) as u8
}

#[cfg(any(target_arch = "x86_64", test))]
fn chroma_from_weight(r_sum: i32, g_sum: i32, b_sum: i32, weight: i32) -> (u8, u8) {
    let convert = |cr: i32, cg: i32, cb: i32| {
        let acc = i64::from(cr) * i64::from(r_sum)
            + i64::from(cg) * i64::from(g_sum)
            + i64::from(cb) * i64::from(b_sum)
            + i64::from(weight) * i64::from(ROUND);
        let sample = floor_div(acc, i64::from(weight) << 16);
        (128 + sample).clamp(16, 240) as u8
    };
    (convert(CB_R, CB_G, CB_B), convert(CR_R, CR_G, CR_B))
}

#[cfg(any(target_arch = "x86_64", test))]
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

#[cfg(any(target_arch = "x86_64", test))]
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
#[cfg(any(target_arch = "x86_64", test))]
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

#[cfg(any(target_arch = "x86_64", test))]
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
#[cfg(any(target_arch = "x86_64", test))]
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

#[cfg(any(target_arch = "x86_64", test))]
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

#[cfg(any(target_arch = "x86_64", test))]
fn execute_box2(job: &BoxJob) {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: `try_convert` calls this only after `avx2_runtime`, and each
        // plane covers the active rectangle. The scalar tail covers a partial
        // output row that the 8-wide kernel did not write.
        unsafe { avx2::execute_box(job) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    unsafe {
        convert_box2(job, 0, job.dst_width, 0, job.dst_height);
    }
}

#[cfg(any(target_arch = "x86_64", test))]
unsafe fn convert_box32(job: &BoxJob, x0: usize, x1: usize, y0: usize, y1: usize) {
    unsafe {
        debug_assert!(x0.is_multiple_of(2) && y0.is_multiple_of(2));
        debug_assert!(x1.is_multiple_of(2) && y1.is_multiple_of(2));
        debug_assert!(x1 <= job.dst_width && y1 <= job.dst_height);
        let mut oy = y0;
        while oy + 1 < y1 {
            let sy = (oy / 2) * 3;
            let mut ox = x0;
            while ox + 1 < x1 {
                let sx = (ox / 2) * 3;
                let mut red = [0i32; 9];
                let mut green = [0i32; 9];
                let mut blue = [0i32; 9];
                let mut r_sum = 0i32;
                let mut g_sum = 0i32;
                let mut b_sum = 0i32;
                let mut row = 0;
                while row < 3 {
                    let mut col = 0;
                    while col < 3 {
                        let (r, g, b) = load_rgb_at(job, sx + col, sy + row);
                        let index = row * 3 + col;
                        red[index] = r;
                        green[index] = g;
                        blue[index] = b;
                        r_sum += r;
                        g_sum += g;
                        b_sum += b;
                        col += 1;
                    }
                    row += 1;
                }
                store_luma32(job, ox, oy, weighted9(&red, &green, &blue, 0, 0));
                store_luma32(job, ox + 1, oy, weighted9(&red, &green, &blue, 1, 0));
                store_luma32(job, ox, oy + 1, weighted9(&red, &green, &blue, 0, 1));
                store_luma32(job, ox + 1, oy + 1, weighted9(&red, &green, &blue, 1, 1));
                // The 2×2 output covers this 3×3 once. Summing the luma weights would count the shared pixels twice.
                let (cb, cr) = chroma_from_weight(r_sum, g_sum, b_sum, 9);
                if job.nv12 {
                    let offset = (oy / 2) * job.uv_stride + (ox / 2) * 2;
                    *job.uv.add(offset) = cb;
                    *job.uv.add(offset + 1) = cr;
                } else {
                    *job.u.add((oy / 2) * job.u_stride + ox / 2) = cb;
                    *job.v.add((oy / 2) * job.v_stride + ox / 2) = cr;
                }
                ox += 2;
            }
            oy += 2;
        }
    }
}

#[cfg(any(target_arch = "x86_64", test))]
#[inline(always)]
unsafe fn load_rgb_at(job: &BoxJob, x: usize, y: usize) -> (i32, i32, i32) {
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

#[cfg(any(target_arch = "x86_64", test))]
fn weighted9(
    red: &[i32; 9],
    green: &[i32; 9],
    blue: &[i32; 9],
    phase_x: usize,
    phase_y: usize,
) -> (i32, i32, i32) {
    let (x0, wx) = if phase_x == 0 {
        (0, [2i32, 1])
    } else {
        (1, [1, 2])
    };
    let (y0, wy) = if phase_y == 0 {
        (0, [2i32, 1])
    } else {
        (1, [1, 2])
    };
    let mut r = 0;
    let mut g = 0;
    let mut b = 0;
    for (dy, wy) in wy.into_iter().enumerate() {
        for (dx, wx) in wx.into_iter().enumerate() {
            let index = (y0 + dy) * 3 + (x0 + dx);
            let weight = wx * wy;
            r += red[index] * weight;
            g += green[index] * weight;
            b += blue[index] * weight;
        }
    }
    (r, g, b)
}

#[cfg(any(target_arch = "x86_64", test))]
#[inline(always)]
unsafe fn store_luma32(job: &BoxJob, x: usize, y: usize, rgb: (i32, i32, i32)) {
    unsafe {
        *job.y.add(y * job.y_stride + x) = luma_from_weight(rgb.0, rgb.1, rgb.2, 9);
    }
}

#[cfg(any(target_arch = "x86_64", test))]
fn execute_box32(job: &BoxJob) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        avx2::execute_box32(job);
    }
    #[cfg(not(target_arch = "x86_64"))]
    unsafe {
        convert_box32(job, 0, job.dst_width, 0, job.dst_height);
    }
}

fn avx2_runtime() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

#[cfg(any(target_arch = "x86_64", test))]
fn execute(job: &Job) {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: `try_convert` calls this only after `avx2_runtime`, and each
        // plane covers the active rectangle.
        unsafe { avx2::execute(job) };
    }
    #[cfg(not(target_arch = "x86_64"))]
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
    // 1920×1080 → 1280×720, the free instant-mode cap on a 1080p screen.
    let exact_3to2 = dst_w_px > 0
        && dst_h_px > 0
        && u64::from(src_w_px) * 2 == u64::from(dst_w_px) * 3
        && u64::from(src_h_px) * 2 == u64::from(dst_h_px) * 3;
    if !same && !exact_2x && !exact_3to2 {
        return false;
    }
    #[cfg(any(target_arch = "x86_64", test))]
    let order = match src.format() {
        Pixel::BGRA | Pixel::BGRZ => ChannelOrder::Bgr,
        Pixel::RGBA | Pixel::RGBZ => ChannelOrder::Rgb,
        _ => return false,
    };
    #[cfg(not(any(target_arch = "x86_64", test)))]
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
    if !avx2_runtime() {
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
    #[cfg(not(any(target_arch = "x86_64", test)))]
    let _ = (u_stride, v_stride, uv_stride, exact_2x, exact_3to2);

    #[cfg(any(target_arch = "x86_64", test))]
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

        if exact_2x || exact_3to2 {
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
                dst_width: dst_w,
                dst_height: dst_h,
            };
            if exact_2x {
                execute_box2(&job);
            } else {
                execute_box32(&job);
            }
        } else {
            execute(&Job {
                src: src_ptr,
                src_stride,
                #[cfg(target_arch = "x86_64")]
                width: dst_w,
                #[cfg(target_arch = "x86_64")]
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

    pub(super) unsafe fn execute_box32(job: &BoxJob) {
        unsafe {
            match (job.order, job.nv12) {
                (super::ChannelOrder::Bgr, false) => convert32::<true, false>(job),
                (super::ChannelOrder::Bgr, true) => convert32::<true, true>(job),
                (super::ChannelOrder::Rgb, false) => convert32::<false, false>(job),
                (super::ChannelOrder::Rgb, true) => convert32::<false, true>(job),
            }
        }
    }

    #[target_feature(enable = "avx2")]
    unsafe fn convert32<const BGR: bool, const NV12: bool>(job: &BoxJob) {
        unsafe {
            let coeffs = Coeffs::new();
            let scale = Scale9::new();
            let mut y = 0;
            while y + 1 < job.dst_height {
                let mut x = 0;
                while x + 8 <= job.dst_width {
                    kernel32::<BGR, NV12>(job, &coeffs, &scale, x, y);
                    x += 8;
                }
                if x < job.dst_width {
                    super::convert_box32(job, x, job.dst_width, y, y + 2);
                }
                y += 2;
            }
        }
    }

    struct Scale9 {
        magic: __m256i,
        adjust: __m256i,
        round: __m256i,
        y_bias: __m256i,
        c_bias: __m256i,
        two: __m256i,
        left_lo: __m256i,
        left_hi: __m256i,
        right_lo: __m256i,
        right_hi: __m256i,
        sum_a_lo: __m256i,
        sum_a_hi: __m256i,
        sum_b_lo: __m256i,
        sum_b_hi: __m256i,
        sum_c_lo: __m256i,
        sum_c_hi: __m256i,
    }

    impl Scale9 {
        #[target_feature(enable = "avx2")]
        unsafe fn new() -> Self {
            Self {
                magic: _mm256_set1_epi32(7282),
                adjust: _mm256_set1_epi32((9 << 16) - 1),
                round: _mm256_set1_epi32(9 * ROUND),
                y_bias: _mm256_set1_epi32(16),
                c_bias: _mm256_set1_epi32(128),
                two: _mm256_set1_epi32(2),
                left_lo: _mm256_setr_epi32(0, 1, 3, 4, 6, 7, 0, 0),
                left_hi: _mm256_setr_epi32(1, 2, 0, 0, 0, 0, 1, 2),
                right_lo: _mm256_setr_epi32(1, 2, 4, 5, 7, 0, 0, 0),
                right_hi: _mm256_setr_epi32(0, 0, 0, 0, 0, 0, 2, 3),
                sum_a_lo: _mm256_setr_epi32(0, 3, 6, 0, 0, 0, 0, 0),
                sum_a_hi: _mm256_setr_epi32(1, 1, 1, 1, 0, 0, 0, 0),
                sum_b_lo: _mm256_setr_epi32(1, 4, 7, 0, 0, 0, 0, 0),
                sum_b_hi: _mm256_setr_epi32(2, 2, 2, 2, 0, 0, 0, 0),
                sum_c_lo: _mm256_setr_epi32(2, 5, 2, 5, 0, 0, 0, 0),
                sum_c_hi: _mm256_setr_epi32(0, 0, 0, 3, 0, 0, 0, 0),
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn kernel32<const BGR: bool, const NV12: bool>(
        job: &BoxJob,
        coeffs: &Coeffs,
        scale: &Scale9,
        x: usize,
        y: usize,
    ) {
        unsafe {
            let sy = (y / 2) * 3;
            let sx = (x / 2) * 3;
            let row0 = job.src.add(sy * job.src_stride + sx * 4);
            let (h0_r, h0_g, h0_b, s0_r, s0_g, s0_b) = row_sums::<BGR>(row0, coeffs, scale);
            let row1 = row0.add(job.src_stride);
            let (h1_r, h1_g, h1_b, s1_r, s1_g, s1_b) = row_sums::<BGR>(row1, coeffs, scale);
            let row2 = row1.add(job.src_stride);
            let (h2_r, h2_g, h2_b, s2_r, s2_g, s2_b) = row_sums::<BGR>(row2, coeffs, scale);
            let top_r = _mm256_add_epi32(_mm256_mullo_epi32(h0_r, scale.two), h1_r);
            let top_g = _mm256_add_epi32(_mm256_mullo_epi32(h0_g, scale.two), h1_g);
            let top_b = _mm256_add_epi32(_mm256_mullo_epi32(h0_b, scale.two), h1_b);
            let bot_r = _mm256_add_epi32(h1_r, _mm256_mullo_epi32(h2_r, scale.two));
            let bot_g = _mm256_add_epi32(h1_g, _mm256_mullo_epi32(h2_g, scale.two));
            let bot_b = _mm256_add_epi32(h1_b, _mm256_mullo_epi32(h2_b, scale.two));
            store_y8(
                job.y.add(y * job.y_stride + x),
                limited9(top_r, top_g, top_b, scale, Sample::Luma, coeffs),
            );
            store_y8(
                job.y.add((y + 1) * job.y_stride + x),
                limited9(bot_r, bot_g, bot_b, scale, Sample::Luma, coeffs),
            );
            let c_r = _mm256_add_epi32(_mm256_add_epi32(s0_r, s1_r), s2_r);
            let c_g = _mm256_add_epi32(_mm256_add_epi32(s0_g, s1_g), s2_g);
            let c_b = _mm256_add_epi32(_mm256_add_epi32(s0_b, s1_b), s2_b);
            let cb = limited9(c_r, c_g, c_b, scale, Sample::Cb, coeffs);
            let cr = limited9(c_r, c_g, c_b, scale, Sample::Cr, coeffs);
            store_chroma4::<NV12>(job, x / 2, y / 2, cb, cr);
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn row_sums<const BGR: bool>(
        src: *const u8,
        coeffs: &Coeffs,
        scale: &Scale9,
    ) -> (__m256i, __m256i, __m256i, __m256i, __m256i, __m256i) {
        unsafe {
            let packed = _mm256_loadu_si256(src.cast());
            let tail = _mm_loadu_si128(src.add(32).cast());
            let tail = _mm256_set_m128i(_mm_setzero_si128(), tail);
            let (r_lo, g_lo, b_lo) = unpack8::<BGR>(packed, coeffs.mask);
            let (r_hi, g_hi, b_hi) = unpack8::<BGR>(tail, coeffs.mask);
            (
                horizontal8(r_lo, r_hi, scale),
                horizontal8(g_lo, g_hi, scale),
                horizontal8(b_lo, b_hi, scale),
                group_sum4(r_lo, r_hi, scale),
                group_sum4(g_lo, g_hi, scale),
                group_sum4(b_lo, b_hi, scale),
            )
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn horizontal8(lo: __m256i, hi: __m256i, scale: &Scale9) -> __m256i {
        let left = _mm256_blend_epi32::<0xC0>(
            _mm256_permutevar8x32_epi32(lo, scale.left_lo),
            _mm256_permutevar8x32_epi32(hi, scale.left_hi),
        );
        let right = _mm256_blend_epi32::<0xE0>(
            _mm256_permutevar8x32_epi32(lo, scale.right_lo),
            _mm256_permutevar8x32_epi32(hi, scale.right_hi),
        );
        let even = _mm256_add_epi32(_mm256_add_epi32(left, left), right);
        let odd = _mm256_add_epi32(left, _mm256_add_epi32(right, right));
        _mm256_blend_epi32::<0xAA>(even, odd)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn group_sum4(lo: __m256i, hi: __m256i, scale: &Scale9) -> __m256i {
        let a = _mm256_blend_epi32::<0x08>(
            _mm256_permutevar8x32_epi32(lo, scale.sum_a_lo),
            _mm256_permutevar8x32_epi32(hi, scale.sum_a_hi),
        );
        let b = _mm256_blend_epi32::<0x08>(
            _mm256_permutevar8x32_epi32(lo, scale.sum_b_lo),
            _mm256_permutevar8x32_epi32(hi, scale.sum_b_hi),
        );
        let c = _mm256_blend_epi32::<0x0C>(
            _mm256_permutevar8x32_epi32(lo, scale.sum_c_lo),
            _mm256_permutevar8x32_epi32(hi, scale.sum_c_hi),
        );
        _mm256_add_epi32(_mm256_add_epi32(a, b), c)
    }

    #[derive(Clone, Copy)]
    enum Sample {
        Luma,
        Cb,
        Cr,
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn limited9(
        r: __m256i,
        g: __m256i,
        b: __m256i,
        scale: &Scale9,
        sample: Sample,
        coeffs: &Coeffs,
    ) -> __m256i {
        let (cr, cg, cb, bias, lo, hi) = match sample {
            Sample::Luma => (
                coeffs.y_r,
                coeffs.y_g,
                coeffs.y_b,
                scale.y_bias,
                coeffs.y_lo,
                coeffs.y_hi,
            ),
            Sample::Cb => (
                coeffs.cb_r,
                coeffs.cb_g,
                coeffs.cb_b,
                scale.c_bias,
                coeffs.c_lo,
                coeffs.c_hi,
            ),
            Sample::Cr => (
                coeffs.cr_r,
                coeffs.cr_g,
                coeffs.cr_b,
                scale.c_bias,
                coeffs.c_lo,
                coeffs.c_hi,
            ),
        };
        let mut acc = _mm256_mullo_epi32(r, cr);
        acc = _mm256_add_epi32(acc, _mm256_mullo_epi32(g, cg));
        acc = _mm256_add_epi32(acc, _mm256_mullo_epi32(b, cb));
        acc = _mm256_add_epi32(acc, scale.round);
        // Same quotient as `floor_div(acc, 9 << 16)`, including a negative chroma sum.
        let sign = _mm256_srai_epi32(acc, 31);
        let abs = _mm256_sub_epi32(_mm256_xor_si256(acc, sign), sign);
        let adj = _mm256_add_epi32(abs, _mm256_and_si256(sign, scale.adjust));
        let q = _mm256_srai_epi32(
            _mm256_mullo_epi32(_mm256_srai_epi32(adj, 16), scale.magic),
            16,
        );
        let q = _mm256_sub_epi32(_mm256_xor_si256(q, sign), sign);
        let biased = _mm256_add_epi32(q, bias);
        _mm256_min_epi32(_mm256_max_epi32(biased, lo), hi)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_chroma4<const NV12: bool>(
        job: &BoxJob,
        cx: usize,
        cy: usize,
        cb: __m256i,
        cr: __m256i,
    ) {
        unsafe {
            if NV12 {
                let cb = _mm256_castsi256_si128(cb);
                let cr = _mm256_castsi256_si128(cr);
                let lo = _mm_unpacklo_epi32(cb, cr);
                let hi = _mm_unpackhi_epi32(cb, cr);
                let bytes = _mm_packus_epi16(_mm_packs_epi32(lo, hi), _mm_setzero_si128());
                _mm_storel_epi64(job.uv.add(cy * job.uv_stride + cx * 2).cast(), bytes);
            } else {
                store_u32(job.u.add(cy * job.u_stride + cx), cb);
                store_u32(job.v.add(cy * job.v_stride + cx), cr);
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
            #[cfg(target_arch = "x86_64")]
            width,
            #[cfg(target_arch = "x86_64")]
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
                #[cfg(not(target_arch = "x86_64"))]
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
        avx2_runtime()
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
                #[cfg(not(target_arch = "x86_64"))]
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
    fn weight_divider_matches_the_power_of_two_shift() {
        for (r, g, b, n) in [
            (220i32, 40, 40, 4),
            (0, 0, 0, 4),
            (255, 255, 255, 16),
            (10, 200, 30, 4),
        ] {
            let r_sum = r * n;
            let g_sum = g * n;
            let b_sum = b * n;
            assert_eq!(
                luma_from_weight(r_sum, g_sum, b_sum, n),
                luma_from_sum(r_sum, g_sum, b_sum, n),
                "luma {r},{g},{b} n={n}"
            );
            assert_eq!(
                chroma_from_weight(r_sum, g_sum, b_sum, n),
                chroma_from_sum(r_sum, g_sum, b_sum, n),
                "chroma {r},{g},{b} n={n}"
            );
        }
    }

    #[test]
    fn exact_3to2_matches_area_weights_and_limited_bt709() {
        ffmpeg::init().unwrap();
        if !avx2_ready() {
            return;
        }
        for (src_fmt, dst_fmt, dst_w, dst_h) in [
            (Pixel::BGRZ, Pixel::YUV420P, 2u32, 2u32),
            (Pixel::BGRA, Pixel::NV12, 4, 2),
            (Pixel::RGBA, Pixel::YUV420P, 10, 4),
            (Pixel::RGBZ, Pixel::NV12, 8, 6),
            (Pixel::BGRZ, Pixel::YUV420P, 64, 36),
        ] {
            assert_frame_box32(src_fmt, dst_fmt, dst_w, dst_h);
        }

        let mut flat = frame::Video::new(Pixel::BGRZ, 6, 6);
        paint(&mut flat, |_, _| (220, 40, 40));
        let mut yuv = frame::Video::new(Pixel::YUV420P, 4, 4);
        assert!(try_convert(&flat, &mut yuv));
        assert_eq!(yuv.data(0)[0], 83);
        assert!((yuv.data(1)[0] as i16 - 110).abs() <= 1);
        assert!((yuv.data(2)[0] as i16 - 207).abs() <= 1);

        let mut white = frame::Video::new(Pixel::RGBA, 6, 6);
        paint(&mut white, |_, _| (255, 255, 255));
        let mut white_nv = frame::Video::new(Pixel::NV12, 4, 4);
        assert!(try_convert(&white, &mut white_nv));
        assert_eq!(white_nv.data(0)[0], 235);
        assert_eq!(white_nv.data(1)[0], 128);
        assert_eq!(white_nv.data(1)[1], 128);

        let mut black = frame::Video::new(Pixel::BGRA, 6, 6);
        paint(&mut black, |_, _| (0, 0, 0));
        let mut black_yuv = frame::Video::new(Pixel::YUV420P, 4, 4);
        assert!(try_convert(&black, &mut black_yuv));
        assert_eq!(black_yuv.data(0)[0], 16);
        assert_eq!(black_yuv.data(1)[0], 128);
        assert_eq!(black_yuv.data(2)[0], 128);

        let mut dot = frame::Video::new(Pixel::BGRZ, 3, 3);
        paint(&mut dot, |x, y| {
            if x == 0 && y == 0 {
                (255, 255, 255)
            } else {
                (0, 0, 0)
            }
        });
        let mut dot_yuv = frame::Video::new(Pixel::YUV420P, 2, 2);
        assert!(try_convert(&dot, &mut dot_yuv));
        let dot_stride = dot_yuv.stride(0);
        assert_eq!(
            dot_yuv.data(0)[0],
            luma_from_weight(255 * 4, 255 * 4, 255 * 4, 9)
        );
        assert_eq!(dot_yuv.data(0)[1], 16);
        assert_eq!(dot_yuv.data(0)[dot_stride], 16);
        assert_eq!(dot_yuv.data(0)[dot_stride + 1], 16);
        let (cb, cr) = chroma_from_weight(255, 255, 255, 9);
        assert_eq!((dot_yuv.data(1)[0], dot_yuv.data(2)[0]), (cb, cr));

        let wide = frame::Video::new(Pixel::BGRZ, 2560, 1440);
        let mut still_swscale = frame::Video::new(Pixel::YUV420P, 1920, 1080);
        assert!(!try_convert(&wide, &mut still_swscale));
        let mut hd = frame::Video::new(Pixel::BGRZ, 1920, 1080);
        paint(&mut hd, |_, _| (16, 32, 48));
        let mut hd_out = frame::Video::new(Pixel::YUV420P, 1280, 720);
        assert!(try_convert(&hd, &mut hd_out));

        let mut ramp = frame::Video::new(Pixel::BGRZ, 48, 24);
        paint(&mut ramp, |x, y| {
            (
                (x * 255 / 47) as u8,
                (y * 255 / 23) as u8,
                ((x * 3 + y * 5) % 256) as u8,
            )
        });
        let mut ramp_kernel = frame::Video::new(Pixel::YUV420P, 32, 16);
        let mut ramp_sws = frame::Video::new(Pixel::YUV420P, 32, 16);
        assert!(try_convert(&ramp, &mut ramp_kernel));
        bt709_scaler_size(Pixel::BGRZ, Pixel::YUV420P, 48, 24, 32, 16)
            .run(&ramp, &mut ramp_sws)
            .unwrap();
        let luma = plane_delta(&ramp_kernel, &ramp_sws, 0, 32, 16);
        let cb = plane_delta(&ramp_kernel, &ramp_sws, 1, 16, 8);
        let cr = plane_delta(&ramp_kernel, &ramp_sws, 2, 16, 8);
        assert!(
            luma.max_diff <= 3 && cb.max_diff <= 3 && cr.max_diff <= 3,
            "smooth 3:2 vs bicubic luma {} cb {} cr {}",
            luma.max_diff,
            cb.max_diff,
            cr.max_diff
        );
    }

    #[test]
    fn exact_3to2_ignores_alpha_and_is_not_bicubic() {
        ffmpeg::init().unwrap();
        if !avx2_ready() {
            return;
        }
        let mut clear = frame::Video::new(Pixel::BGRA, 12, 6);
        let mut opaque = frame::Video::new(Pixel::BGRA, 12, 6);
        for (frame, alpha) in [(&mut clear, 0u8), (&mut opaque, 255u8)] {
            paint(frame, |x, y| {
                ((x * 3 + y) as u8, (y * 5 + 40) as u8, (x * 7 + 90) as u8)
            });
            let stride = frame.stride(0);
            let width = frame.width() as usize;
            let height = frame.height() as usize;
            let data = frame.data_mut(0);
            for y in 0..height {
                for x in 0..width {
                    data[y * stride + x * 4 + 3] = alpha;
                }
            }
        }
        let mut from_clear = frame::Video::new(Pixel::NV12, 8, 4);
        let mut from_opaque = frame::Video::new(Pixel::NV12, 8, 4);
        assert!(try_convert(&clear, &mut from_clear));
        assert!(try_convert(&opaque, &mut from_opaque));
        assert_max_diff(&from_clear, &from_opaque, 0);

        let mut checks = frame::Video::new(Pixel::BGRZ, 12, 6);
        paint(&mut checks, |x, y| {
            let on = u8::from((x + y) % 2 == 0).wrapping_mul(255);
            (on, on, on)
        });
        let mut kernel = frame::Video::new(Pixel::YUV420P, 8, 4);
        let mut sws = frame::Video::new(Pixel::YUV420P, 8, 4);
        assert!(try_convert(&checks, &mut kernel));
        let mut scaler = bt709_scaler_size(Pixel::BGRZ, Pixel::YUV420P, 12, 6, 8, 4);
        scaler.run(&checks, &mut sws).unwrap();
        let delta = plane_delta(&kernel, &sws, 0, 8, 4);
        assert!(delta.max_diff > 0, "checkerboard 3:2 matched bicubic");
    }

    fn assert_frame_box32(src_fmt: Pixel, dst_fmt: Pixel, dst_w: u32, dst_h: u32) {
        let src_w = dst_w / 2 * 3;
        let src_h = dst_h / 2 * 3;
        let mut src = frame::Video::new(src_fmt, src_w, src_h);
        paint(&mut src, |x, y| {
            (
                (x * 13 + y * 7) as u8,
                (x * 3 + y) as u8,
                (x.wrapping_mul(17) ^ y.wrapping_mul(29)) as u8,
            )
        });
        let mut kernel = frame::Video::new(dst_fmt, dst_w, dst_h);
        let mut reference = frame::Video::new(dst_fmt, dst_w, dst_h);
        assert!(
            try_convert(&src, &mut kernel),
            "{src_fmt:?}->{dst_fmt:?} {src_w}x{src_h}->{dst_w}x{dst_h}"
        );
        reference_box32(&src, &mut reference);
        assert_max_diff(&kernel, &reference, 0);
    }

    fn paint(frame: &mut frame::Video, rgb: impl Fn(usize, usize) -> (u8, u8, u8)) {
        let order = match frame.format() {
            Pixel::BGRA | Pixel::BGRZ => ChannelOrder::Bgr,
            Pixel::RGBA | Pixel::RGBZ => ChannelOrder::Rgb,
            other => panic!("paint source {other:?}"),
        };
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let stride = frame.stride(0);
        let data = frame.data_mut(0);
        for y in 0..height {
            for x in 0..width {
                let (r, g, b) = rgb(x, y);
                let pixel = swizzle(order, r, g, b);
                let offset = y * stride + x * 4;
                data[offset..offset + 4].copy_from_slice(&pixel);
            }
        }
    }

    fn reference_box32(src: &frame::Video, dst: &mut frame::Video) {
        let order = match src.format() {
            Pixel::BGRA | Pixel::BGRZ => ChannelOrder::Bgr,
            Pixel::RGBA | Pixel::RGBZ => ChannelOrder::Rgb,
            other => panic!("reference source {other:?}"),
        };
        let nv12 = dst.format() == Pixel::NV12;
        let dst_w = dst.width() as usize;
        let dst_h = dst.height() as usize;
        let src_stride = src.stride(0);
        let src_data = src.data(0);
        let load = |x: usize, y: usize| {
            let offset = y * src_stride + x * 4;
            let c0 = i32::from(src_data[offset]);
            let c1 = i32::from(src_data[offset + 1]);
            let c2 = i32::from(src_data[offset + 2]);
            match order {
                ChannelOrder::Bgr => (c2, c1, c0),
                ChannelOrder::Rgb => (c0, c1, c2),
            }
        };
        let y_stride = dst.stride(0);
        {
            let y_plane = dst.data_mut(0);
            for oy in 0..dst_h {
                let phase_y = oy % 2;
                let sy = (oy / 2) * 3 + phase_y;
                let wy = if phase_y == 0 { [2i32, 1] } else { [1, 2] };
                for ox in 0..dst_w {
                    let phase_x = ox % 2;
                    let sx = (ox / 2) * 3 + phase_x;
                    let wx = if phase_x == 0 { [2i32, 1] } else { [1, 2] };
                    let mut r = 0;
                    let mut g = 0;
                    let mut b = 0;
                    for (dy, wy) in wy.into_iter().enumerate() {
                        for (dx, wx) in wx.into_iter().enumerate() {
                            let (pr, pg, pb) = load(sx + dx, sy + dy);
                            let weight = wx * wy;
                            r += pr * weight;
                            g += pg * weight;
                            b += pb * weight;
                        }
                    }
                    y_plane[oy * y_stride + ox] = luma_from_weight(r, g, b, 9);
                }
            }
        }
        for cy in 0..dst_h / 2 {
            for cx in 0..dst_w / 2 {
                let mut r = 0;
                let mut g = 0;
                let mut b = 0;
                for dy in 0..3 {
                    for dx in 0..3 {
                        let (pr, pg, pb) = load(cx * 3 + dx, cy * 3 + dy);
                        r += pr;
                        g += pg;
                        b += pb;
                    }
                }
                let (cb, cr) = chroma_from_weight(r, g, b, 9);
                if nv12 {
                    let uv_stride = dst.stride(1);
                    let uv = dst.data_mut(1);
                    let offset = cy * uv_stride + cx * 2;
                    uv[offset] = cb;
                    uv[offset + 1] = cr;
                } else {
                    let u_stride = dst.stride(1);
                    let v_stride = dst.stride(2);
                    dst.data_mut(1)[cy * u_stride + cx] = cb;
                    dst.data_mut(2)[cy * v_stride + cx] = cr;
                }
            }
        }
    }

    fn bt709_scaler_size(
        src_fmt: Pixel,
        dst_fmt: Pixel,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> ffmpeg::software::scaling::Context {
        let mut scaler = ffmpeg::software::scaling::Context::get(
            src_fmt,
            src_w,
            src_h,
            dst_fmt,
            dst_w,
            dst_h,
            ffmpeg::software::scaling::flag::Flags::BICUBIC,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, src_fmt, dst_fmt).unwrap();
        scaler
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
        println!("avx2: {}", avx2_ready());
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
        assert!(avx2_ready(), "exact 2x bench requires avx2");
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
        println!("avx2: true");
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

    #[test]
    #[ignore = "release timing bench, run with --ignored --nocapture"]
    fn bench_bgrz_box32_1080_to_720() {
        ffmpeg::init().unwrap();
        assert!(avx2_ready(), "exact 3:2 bench requires avx2");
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
        println!("avx2: true");
        println!("debug_assertions: {}", cfg!(debug_assertions));
        println!("pairs: 7 interleaved after 3 warmup pairs; median is the middle sorted sample");

        let src_w = 1920u32;
        let src_h = 1080u32;
        let dst_w = 1280u32;
        let dst_h = 720u32;
        let mut src = frame::Video::new(Pixel::BGRZ, src_w, src_h);
        fill_smooth(&mut src);
        let mut kernel = frame::Video::new(Pixel::YUV420P, dst_w, dst_h);
        let mut sws = frame::Video::new(Pixel::YUV420P, dst_w, dst_h);
        let mut bicubic =
            bt709_scaler_size(Pixel::BGRZ, Pixel::YUV420P, src_w, src_h, dst_w, dst_h);
        let mut reference = frame::Video::new(Pixel::YUV420P, dst_w, dst_h);
        assert!(try_convert(&src, &mut kernel));
        reference_box32(&src, &mut reference);
        assert_max_diff(&kernel, &reference, 0);
        bicubic.run(&src, &mut sws).unwrap();
        let y_stats = plane_delta(&kernel, &sws, 0, dst_w as usize, dst_h as usize);
        let u_stats = plane_delta(&kernel, &sws, 1, (dst_w / 2) as usize, (dst_h / 2) as usize);
        let v_stats = plane_delta(&kernel, &sws, 2, (dst_w / 2) as usize, (dst_h / 2) as usize);
        println!(
            "smooth vs bicubic luma max {} mean {:.3} cb max {} mean {:.3} cr max {} mean {:.3}",
            y_stats.max_diff,
            y_stats.mean,
            u_stats.max_diff,
            u_stats.mean,
            v_stats.max_diff,
            v_stats.mean
        );
        assert!(kernel.data(0).iter().any(|sample| *sample != 16));

        let pairs = 7;
        let mut kernel_samples = Vec::with_capacity(pairs);
        let mut sws_samples = Vec::with_capacity(pairs);
        for _ in 0..3 {
            bicubic.run(&src, &mut sws).unwrap();
            assert!(try_convert(&src, &mut kernel));
        }
        for pair in 0..pairs {
            let kernel_first = pair % 2 == 0;
            let mut time_kernel = || {
                let started = std::time::Instant::now();
                assert!(try_convert(&src, &mut kernel));
                std::hint::black_box(kernel.data(0)[kernel.stride(0)]);
                std::hint::black_box(kernel.data(1)[0]);
                std::hint::black_box(kernel.data(2)[0]);
                started.elapsed().as_nanos()
            };
            let mut time_sws = || {
                let started = std::time::Instant::now();
                bicubic.run(&src, &mut sws).unwrap();
                std::hint::black_box(sws.data(0)[sws.stride(0)]);
                std::hint::black_box(sws.data(1)[0]);
                std::hint::black_box(sws.data(2)[0]);
                started.elapsed().as_nanos()
            };
            if kernel_first {
                kernel_samples.push(time_kernel());
                sws_samples.push(time_sws());
            } else {
                sws_samples.push(time_sws());
                kernel_samples.push(time_kernel());
            }
        }
        let summarize = |label: &str, samples: &mut [u128]| {
            samples.sort_unstable();
            let ms = |ns: u128| ns as f64 / 1_000_000.0;
            println!(
                "1920x1080->1280x720 {label} median {:.3} ms min {:.3} max {:.3} n={pairs}",
                ms(samples[samples.len() / 2]),
                ms(samples[0]),
                ms(samples[samples.len() - 1])
            );
            samples[samples.len() / 2]
        };
        let kernel_median = summarize("exact_3to2_bt709_box", &mut kernel_samples);
        let sws_median = summarize("swscale_bicubic_bt709", &mut sws_samples);
        println!(
            "1920x1080->1280x720 exact_3to2_bt709_box speedup {:.2}x vs bicubic",
            sws_median as f64 / kernel_median as f64
        );

        let info = cap_media_info::VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, src_w, src_h, 30);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bench.mp4");
        let mut output = ffmpeg::format::output_as(&path, "mp4").unwrap();
        let mut encoder = super::super::h264::H264Encoder::builder(info)
            .with_output_size(dst_w, dst_h)
            .unwrap()
            .with_preset(super::super::h264::H264Preset::Ultrafast)
            .with_encoder_priority_override(&["libx264"])
            .build(&mut output)
            .unwrap();
        let mut sink = crate::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        let mut frames = Vec::new();
        for _ in 0..7 {
            let mut frame = frame::Video::new(Pixel::BGRZ, src_w, src_h);
            fill_smooth(&mut frame);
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
        let mut encode_samples = Vec::with_capacity(5);
        for index in 0..5 {
            let frame = frames.pop().unwrap();
            let started = std::time::Instant::now();
            encoder
                .queue_frame_to(
                    frame,
                    std::time::Duration::from_millis((index + 2) * 33),
                    &mut sink,
                )
                .unwrap();
            encode_samples.push(started.elapsed().as_nanos());
            sink.take();
        }
        encode_samples.sort_unstable();
        let encode_median = encode_samples[encode_samples.len() / 2];
        println!(
            "1920x1080->1280x720 queue_frame_to_libx264_ultrafast median {:.3} ms min {:.3} max {:.3} n=5",
            encode_median as f64 / 1_000_000.0,
            encode_samples[0] as f64 / 1_000_000.0,
            encode_samples[encode_samples.len() - 1] as f64 / 1_000_000.0
        );
        let saved = sws_median as i128 - kernel_median as i128;
        let old_encode = encode_median as i128 + saved;
        println!(
            "implied prior encode {:.3} ms; conversion save {:.3} ms is {:.1}% of that",
            old_encode as f64 / 1_000_000.0,
            saved as f64 / 1_000_000.0,
            saved as f64 / old_encode as f64 * 100.0
        );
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
