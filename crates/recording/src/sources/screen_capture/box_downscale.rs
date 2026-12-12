// Packed 4-byte box downscale shared by Linux instant capture and the Windows
// CPU scaler. Exact 2x is a 2x2 average. Exact 4:3 (2560x1440 to 1920x1080)
// is an area box. Every other ratio stays on swscale bilinear.

/// `src * dst_over == dst * src_over` on both axes. 2× is (2, 1). 4:3 is (4, 3).
pub(super) fn exact_downscale(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    src_over: u32,
    dst_over: u32,
) -> bool {
    dst_w > 0
        && dst_h > 0
        && u64::from(src_w) * u64::from(dst_over) == u64::from(dst_w) * u64::from(src_over)
        && u64::from(src_h) * u64::from(dst_over) == u64::from(dst_h) * u64::from(src_over)
}

#[cfg(any(test, target_os = "windows"))]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ExactBox {
    Box2x,
    Area4to3,
}

#[cfg(any(test, target_os = "windows"))]
pub(super) fn exact_box(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Option<ExactBox> {
    if exact_downscale(src_w, src_h, dst_w, dst_h, 2, 1) {
        Some(ExactBox::Box2x)
    } else if exact_downscale(src_w, src_h, dst_w, dst_h, 4, 3) {
        Some(ExactBox::Area4to3)
    } else {
        None
    }
}

#[cfg(any(test, target_os = "windows"))]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ScalePath {
    Box(ExactBox),
    Bilinear,
}

#[cfg(any(test, target_os = "windows"))]
pub(super) fn scale_path(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> ScalePath {
    match exact_box(src_w, src_h, dst_w, dst_h) {
        Some(kind) => ScalePath::Box(kind),
        None => ScalePath::Bilinear,
    }
}

#[cfg(any(test, target_os = "windows"))]
pub(super) fn scale_exact_box(
    kind: ExactBox,
    src: &[u8],
    src_stride: usize,
    src_w: u32,
    src_h: u32,
    dst: (u32, u32),
    scratch: &mut Vec<u16>,
) -> Option<Vec<u8>> {
    if exact_box(src_w, src_h, dst.0, dst.1) != Some(kind) {
        return None;
    }
    let (dst_w, dst_h) = dst;
    let src_w = usize::try_from(src_w).ok()?;
    let src_h = usize::try_from(src_h).ok()?;
    let dst_w = usize::try_from(dst_w).ok()?;
    let dst_h = usize::try_from(dst_h).ok()?;
    let src_row = src_w.checked_mul(4)?;
    let dst_row = dst_w.checked_mul(4)?;
    let total = dst_row.checked_mul(dst_h)?;
    if !covers(src_stride, src_row, src_h, src.len()) {
        return None;
    }
    let mut dst = vec![0u8; total];
    match kind {
        ExactBox::Box2x => box2x(src, src_stride, &mut dst, dst_row, dst_w, dst_h),
        ExactBox::Area4to3 => {
            let band = dst_w.checked_mul(16)?;
            if scratch.len() < band {
                scratch.resize(band, 0);
            }
            area_4to3(
                src,
                src_stride,
                &mut dst,
                dst_row,
                src_w,
                src_h,
                &mut scratch[..band],
            );
        }
    }
    Some(dst)
}

pub(super) fn covers(stride: usize, row_bytes: usize, height: usize, len: usize) -> bool {
    if height == 0 || row_bytes == 0 {
        return true;
    }
    if stride < row_bytes {
        return false;
    }
    stride
        .checked_mul(height - 1)
        .and_then(|start| start.checked_add(row_bytes))
        .is_some_and(|need| need <= len)
}

pub(super) fn box2x(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    dw: usize,
    dh: usize,
) {
    if dw == 0 || dh == 0 {
        return;
    }
    let Some(src_row) = dw.checked_mul(8) else {
        return;
    };
    let Some(dst_row) = dw.checked_mul(4) else {
        return;
    };
    let Some(src_rows) = dh.checked_mul(2) else {
        return;
    };
    if !covers(src_stride, src_row, src_rows, src.len())
        || !covers(dst_stride, dst_row, dh, dst.len())
    {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        unsafe { box2x_avx2(src, src_stride, dst, dst_stride, dw, dh) }
        return;
    }
    box2x_scalar(src, src_stride, dst, dst_stride, dw, dh);
}

fn box2x_scalar(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    dw: usize,
    dh: usize,
) {
    for y in 0..dh {
        let r0 = y * 2 * src_stride;
        let r1 = r0 + src_stride;
        let out = y * dst_stride;
        box2x_pixels(&src[r0..], &src[r1..], &mut dst[out..], 0, dw);
    }
}

fn box2x_pixels(row0: &[u8], row1: &[u8], dst: &mut [u8], x0: usize, dw: usize) {
    for x in x0..dw {
        let s = x * 8;
        let d = x * 4;
        for c in 0..4 {
            let sum = u16::from(row0[s + c])
                + u16::from(row0[s + 4 + c])
                + u16::from(row1[s + c])
                + u16::from(row1[s + 4 + c]);
            dst[d + c] = ((sum + 2) / 4) as u8;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn box2x_avx2(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    dw: usize,
    dh: usize,
) {
    use std::arch::x86_64::*;

    unsafe {
        let even = _mm256_setr_epi8(
            0, 1, 2, 3, 8, 9, 10, 11, -1, -1, -1, -1, -1, -1, -1, -1, 0, 1, 2, 3, 8, 9, 10, 11, -1,
            -1, -1, -1, -1, -1, -1, -1,
        );
        let odd = _mm256_setr_epi8(
            4, 5, 6, 7, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, 4, 5, 6, 7, 12, 13, 14, 15,
            -1, -1, -1, -1, -1, -1, -1, -1,
        );
        let round = _mm256_set1_epi16(2);
        let zero = _mm256_setzero_si256();
        for y in 0..dh {
            let mut x = 0usize;
            while x + 4 <= dw {
                let s0 = _mm256_loadu_si256(src.as_ptr().add(y * 2 * src_stride + x * 8).cast());
                let s1 =
                    _mm256_loadu_si256(src.as_ptr().add((y * 2 + 1) * src_stride + x * 8).cast());
                let sum =
                    _mm256_add_epi16(pair_sum(s0, even, odd, zero), pair_sum(s1, even, odd, zero));
                let avg = _mm256_srli_epi16(_mm256_add_epi16(sum, round), 2);
                store4(dst.as_mut_ptr().add(y * dst_stride + x * 4), avg);
                x += 4;
            }
            if x < dw {
                let r0 = y * 2 * src_stride;
                box2x_pixels(
                    &src[r0..],
                    &src[r0 + src_stride..],
                    &mut dst[y * dst_stride..],
                    x,
                    dw,
                );
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn pair_sum(
    pixels: std::arch::x86_64::__m256i,
    even: std::arch::x86_64::__m256i,
    odd: std::arch::x86_64::__m256i,
    zero: std::arch::x86_64::__m256i,
) -> std::arch::x86_64::__m256i {
    use std::arch::x86_64::*;

    let even = _mm256_unpacklo_epi8(_mm256_shuffle_epi8(pixels, even), zero);
    let odd = _mm256_unpacklo_epi8(_mm256_shuffle_epi8(pixels, odd), zero);
    _mm256_add_epi16(even, odd)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn store4(out: *mut u8, avg: std::arch::x86_64::__m256i) {
    use std::arch::x86_64::*;

    unsafe {
        let packed = _mm256_packus_epi16(avg, _mm256_setzero_si256());
        let ordered = _mm256_permute4x64_epi64(packed, 0b00_00_10_00);
        _mm_storeu_si128(out.cast(), _mm256_castsi256_si128(ordered));
    }
}

pub(super) fn area_4to3(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    src_w: usize,
    src_h: usize,
    scratch: &mut [u16],
) {
    let dw = src_w / 4 * 3;
    let dh = src_h / 4 * 3;
    if dw == 0 || dh == 0 {
        return;
    }
    let Some(src_row) = src_w.checked_mul(4) else {
        return;
    };
    let Some(dst_row) = dw.checked_mul(4) else {
        return;
    };
    let Some(scratch_elems) = dw.checked_mul(16) else {
        return;
    };
    if !covers(src_stride, src_row, src_h, src.len())
        || !covers(dst_stride, dst_row, dh, dst.len())
        || scratch.len() < scratch_elems
    {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        unsafe { area_4to3_avx2(src, src_stride, dst, dst_stride, src_w, src_h, scratch) }
        return;
    }
    area_4to3_scalar(src, src_stride, dst, dst_stride, src_w, src_h, scratch);
}

fn area_4to3_scalar(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    src_w: usize,
    src_h: usize,
    scratch: &mut [u16],
) {
    let dw = src_w / 4 * 3;
    let dh = src_h / 4 * 3;
    let row_elems = dw * 4;
    for band in 0..dh / 3 {
        for row in 0..4 {
            let src_row = &src[(band * 4 + row) * src_stride..];
            let numerators = &mut scratch[row * row_elems..(row + 1) * row_elems];
            horizontal_scalar(src_row, src_w, numerators);
        }
        for phase in 0..3 {
            let (r0, r1, w0, w1) = phase_taps(phase);
            let y = band * 3 + phase;
            vertical_scalar(
                &scratch[r0 * row_elems..(r0 + 1) * row_elems],
                &scratch[r1 * row_elems..(r1 + 1) * row_elems],
                &mut dst[y * dst_stride..y * dst_stride + dw * 4],
                w0,
                w1,
            );
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn area_4to3_avx2(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    src_w: usize,
    src_h: usize,
    scratch: &mut [u16],
) {
    let dw = src_w / 4 * 3;
    let dh = src_h / 4 * 3;
    let row_elems = dw * 4;
    for band in 0..dh / 3 {
        for row in 0..4 {
            let src_row = &src[(band * 4 + row) * src_stride..];
            let numerators = &mut scratch[row * row_elems..(row + 1) * row_elems];
            unsafe { horizontal_avx2(src_row, src_w, numerators) }
        }
        for phase in 0..3 {
            let (r0, r1, w0, w1) = phase_taps(phase);
            let y = band * 3 + phase;
            unsafe {
                vertical_avx2(
                    &scratch[r0 * row_elems..(r0 + 1) * row_elems],
                    &scratch[r1 * row_elems..(r1 + 1) * row_elems],
                    &mut dst[y * dst_stride..y * dst_stride + dw * 4],
                    w0,
                    w1,
                )
            }
        }
    }
}

/// Coverage of a 4:3 box repeats every 3 output pixels. The source weights,
/// as numerators that sum to 4, are [3, 1], [2, 2], [1, 3]. Vertical uses the
/// same weights, so a channel is `(weighted_sum + 8) / 16`.
fn phase_taps(phase: usize) -> (usize, usize, u16, u16) {
    match phase {
        0 => (0, 1, 3, 1),
        1 => (1, 2, 2, 2),
        _ => (2, 3, 1, 3),
    }
}

fn horizontal_scalar(src: &[u8], src_w: usize, dst: &mut [u16]) {
    let mut sx = 0usize;
    let mut dx = 0usize;
    while sx + 4 <= src_w {
        for c in 0..4 {
            let a = u16::from(src[sx * 4 + c]);
            let b = u16::from(src[(sx + 1) * 4 + c]);
            let cpx = u16::from(src[(sx + 2) * 4 + c]);
            let d = u16::from(src[(sx + 3) * 4 + c]);
            dst[dx + c] = 3 * a + b;
            dst[dx + 4 + c] = 2 * b + 2 * cpx;
            dst[dx + 8 + c] = cpx + 3 * d;
        }
        sx += 4;
        dx += 12;
    }
}

fn vertical_scalar(a: &[u16], b: &[u16], dst: &mut [u8], w0: u16, w1: u16) {
    for ((&a, &b), dst) in a.iter().zip(b).zip(dst.iter_mut()) {
        let sum = u32::from(a) * u32::from(w0) + u32::from(b) * u32::from(w1);
        *dst = ((sum + 8) / 16) as u8;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn horizontal_avx2(src: &[u8], src_w: usize, dst: &mut [u16]) {
    use std::arch::x86_64::*;

    unsafe {
        let mut sx = 0usize;
        let mut dx = 0usize;
        while sx + 4 <= src_w {
            let pix = _mm_loadu_si128(src.as_ptr().add(sx * 4).cast());
            let lo = _mm_cvtepu8_epi16(pix);
            let hi = _mm_cvtepu8_epi16(_mm_srli_si128(pix, 8));
            let b = _mm_srli_si128(lo, 8);
            let d = _mm_srli_si128(hi, 8);
            let n0 = _mm_add_epi16(_mm_add_epi16(_mm_slli_epi16(lo, 1), lo), b);
            let n1 = _mm_slli_epi16(_mm_add_epi16(b, hi), 1);
            let three_d = _mm_add_epi16(_mm_slli_epi16(d, 1), d);
            let n2 = _mm_add_epi16(hi, three_d);
            _mm_storel_epi64(dst.as_mut_ptr().add(dx).cast(), n0);
            _mm_storel_epi64(dst.as_mut_ptr().add(dx + 4).cast(), n1);
            _mm_storel_epi64(dst.as_mut_ptr().add(dx + 8).cast(), n2);
            sx += 4;
            dx += 12;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn vertical_avx2(a: &[u16], b: &[u16], dst: &mut [u8], w0: u16, w1: u16) {
    use std::arch::x86_64::*;

    unsafe {
        let w0v = _mm256_set1_epi16(w0 as i16);
        let w1v = _mm256_set1_epi16(w1 as i16);
        let eight = _mm256_set1_epi16(8);
        let zero = _mm256_setzero_si256();
        let mut i = 0usize;
        while i + 16 <= a.len() {
            let va = _mm256_loadu_si256(a.as_ptr().add(i).cast());
            let vb = _mm256_loadu_si256(b.as_ptr().add(i).cast());
            let sum = _mm256_add_epi16(_mm256_mullo_epi16(va, w0v), _mm256_mullo_epi16(vb, w1v));
            let avg = _mm256_srli_epi16(_mm256_add_epi16(sum, eight), 4);
            let packed = _mm256_packus_epi16(avg, zero);
            let ordered = _mm256_permute4x64_epi64(packed, 0b00_00_10_00);
            _mm_storeu_si128(
                dst.as_mut_ptr().add(i).cast(),
                _mm256_castsi256_si128(ordered),
            );
            i += 16;
        }
        if i < a.len() {
            vertical_scalar(&a[i..], &b[i..], &mut dst[i..], w0, w1);
        }
    }
}

#[cfg(test)]
pub(super) fn area_reference(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    src_w: usize,
    src_h: usize,
) {
    let dw = src_w * 3 / 4;
    let dh = src_h * 3 / 4;
    for y in 0..dh {
        let phase_y = y % 3;
        let sy = (y / 3) * 4 + [0, 1, 2][phase_y];
        let wy = [[3u16, 1], [2, 2], [1, 3]][phase_y];
        for x in 0..dw {
            let phase_x = x % 3;
            let sx = (x / 3) * 4 + [0, 1, 2][phase_x];
            let wx = [[3u16, 1], [2, 2], [1, 3]][phase_x];
            for c in 0..4 {
                let mut sum = 0u32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let pixel = u32::from(src[(sy + dy) * src_stride + (sx + dx) * 4 + c]);
                        sum += pixel * u32::from(wy[dy]) * u32::from(wx[dx]);
                    }
                }
                dst[y * dst_stride + x * 4 + c] = ((sum + 8) / 16) as u8;
            }
        }
    }
}

#[cfg(test)]
pub(super) fn box2x_reference(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    dw: usize,
    dh: usize,
) {
    box2x_scalar(src, src_stride, dst, dst_stride, dw, dh);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg::format::Pixel;

    #[test]
    fn box2x_kernels_match_reference_and_ignore_row_padding() {
        // Width 10 → 5 leaves a 1-pixel AVX tail. Stride padding is 0xFF here
        // and 0x00 on the tight buffer; both have to produce the same pixels.
        assert_box2x(10, 6, 47);
        assert_box2x(8, 4, 32);
        assert_box2x(160, 90, 160 * 4 + 16);
    }

    #[test]
    fn area43_kernels_match_the_2d_box_and_ignore_row_padding() {
        assert_area43(8, 8, 40);
        assert_area43(20, 16, 20 * 4 + 7);
        assert_area43(160, 120, 160 * 4 + 13);
    }

    fn assert_box2x(src_w: usize, src_h: usize, stride: usize) {
        let (padded, tight) = paired_source(src_w, src_h, stride);
        let dw = src_w / 2;
        let dh = src_h / 2;
        let dst_stride = dw * 4 + 9;
        let mut scalar = vec![0x11u8; dst_stride * dh];
        let mut simd = vec![0x11u8; dst_stride * dh];
        let mut reference = vec![0u8; dw * dh * 4];
        let mut tight_out = vec![0u8; dw * dh * 4];
        box2x_scalar(&padded, stride, &mut scalar, dst_stride, dw, dh);
        box2x(&padded, stride, &mut simd, dst_stride, dw, dh);
        box2x_reference(&padded, stride, &mut reference, dw * 4, dw, dh);
        box2x(&tight, src_w * 4, &mut tight_out, dw * 4, dw, dh);
        assert_eq!(
            active_buf(&scalar, dst_stride, dw, dh),
            reference,
            "scalar 2× {src_w}x{src_h}"
        );
        assert_eq!(
            active_buf(&simd, dst_stride, dw, dh),
            reference,
            "dispatched 2× {src_w}x{src_h}"
        );
        assert_eq!(
            tight_out, reference,
            "padding leaked into 2× {src_w}x{src_h}"
        );
        assert!(padding_untouched(&scalar, dst_stride, dw * 4, dh, 0x11));
        assert!(padding_untouched(&simd, dst_stride, dw * 4, dh, 0x11));
    }

    fn assert_area43(src_w: usize, src_h: usize, stride: usize) {
        let (padded, tight) = paired_source(src_w, src_h, stride);
        let dw = src_w / 4 * 3;
        let dh = src_h / 4 * 3;
        let dst_stride = dw * 4 + 5;
        let mut scratch = vec![0u16; dw * 16];
        let mut scalar = vec![0x11u8; dst_stride * dh];
        let mut simd = vec![0x11u8; dst_stride * dh];
        let mut reference = vec![0u8; dw * dh * 4];
        let mut tight_out = vec![0u8; dw * dh * 4];
        area_4to3_scalar(
            &padded,
            stride,
            &mut scalar,
            dst_stride,
            src_w,
            src_h,
            &mut scratch,
        );
        area_4to3(
            &padded,
            stride,
            &mut simd,
            dst_stride,
            src_w,
            src_h,
            &mut scratch,
        );
        area_reference(&padded, stride, &mut reference, dw * 4, src_w, src_h);
        let mut scratch_tight = vec![0u16; dw * 16];
        area_4to3(
            &tight,
            src_w * 4,
            &mut tight_out,
            dw * 4,
            src_w,
            src_h,
            &mut scratch_tight,
        );
        assert_eq!(
            active_buf(&scalar, dst_stride, dw, dh),
            reference,
            "scalar 4:3 {src_w}x{src_h}"
        );
        assert_eq!(
            active_buf(&simd, dst_stride, dw, dh),
            reference,
            "dispatched 4:3 {src_w}x{src_h}"
        );
        assert_eq!(
            tight_out, reference,
            "padding leaked into 4:3 {src_w}x{src_h}"
        );
        assert!(padding_untouched(&scalar, dst_stride, dw * 4, dh, 0x11));
        assert!(padding_untouched(&simd, dst_stride, dw * 4, dh, 0x11));
    }

    fn paired_source(width: usize, height: usize, stride: usize) -> (Vec<u8>, Vec<u8>) {
        assert!(stride >= width * 4);
        let mut state = 0x1234_5678u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        };
        let mut padded = vec![0xFFu8; stride * height];
        let mut tight = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let pixel = [next(), next(), next(), next()];
                padded[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&pixel);
                tight[(y * width + x) * 4..(y * width + x) * 4 + 4].copy_from_slice(&pixel);
            }
        }
        (padded, tight)
    }

    fn padding_untouched(buf: &[u8], stride: usize, row: usize, height: usize, fill: u8) -> bool {
        (0..height).all(|y| {
            buf[y * stride + row..y * stride + stride]
                .iter()
                .all(|byte| *byte == fill)
        })
    }

    fn active_buf(buf: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            out.extend_from_slice(&buf[y * stride..y * stride + width * 4]);
        }
        out
    }

    #[test]
    fn scale_path_is_box_for_exact_2x_and_4_to_3_and_bilinear_otherwise() {
        assert_eq!(
            scale_path(3840, 2160, 1920, 1080),
            ScalePath::Box(ExactBox::Box2x)
        );
        assert_eq!(
            scale_path(2560, 1440, 1920, 1080),
            ScalePath::Box(ExactBox::Area4to3)
        );
        assert_eq!(scale_path(64, 32, 32, 16), ScalePath::Box(ExactBox::Box2x));
        assert_eq!(
            scale_path(64, 48, 48, 36),
            ScalePath::Box(ExactBox::Area4to3)
        );
        assert_eq!(scale_path(1920, 1080, 1280, 720), ScalePath::Bilinear);
        assert_eq!(scale_path(3840, 2160, 1280, 720), ScalePath::Bilinear);
        assert_eq!(scale_path(1920, 1080, 1920, 1080), ScalePath::Bilinear);
        assert_eq!(scale_path(2560, 1080, 1920, 1080), ScalePath::Bilinear);
        assert_eq!(scale_path(64, 32, 40, 24), ScalePath::Bilinear);
    }

    #[test]
    fn exact_box_selects_only_2x_and_4_to_3() {
        assert_eq!(exact_box(3840, 2160, 1920, 1080), Some(ExactBox::Box2x));
        assert_eq!(exact_box(2560, 1440, 1920, 1080), Some(ExactBox::Area4to3));
        assert_eq!(exact_box(1920, 1080, 1280, 720), None);
        assert_eq!(exact_box(3840, 2160, 1280, 720), None);
        assert_eq!(exact_box(1920, 1080, 1920, 1080), None);
        assert_eq!(exact_box(2560, 1080, 1920, 1080), None);
        assert_eq!(exact_box(100, 50, 50, 25), Some(ExactBox::Box2x));
    }

    #[test]
    fn scale_exact_box_matches_reference_and_ignores_row_padding() {
        let cases = [
            (10usize, 6, 5u32, 3u32, 47usize, ExactBox::Box2x),
            (8, 4, 4, 2, 32, ExactBox::Box2x),
            (160, 90, 80, 45, 160 * 4 + 16, ExactBox::Box2x),
            (8, 8, 6, 6, 40, ExactBox::Area4to3),
            (20, 16, 15, 12, 20 * 4 + 7, ExactBox::Area4to3),
            (160, 120, 120, 90, 160 * 4 + 13, ExactBox::Area4to3),
        ];
        for (src_w, src_h, dst_w, dst_h, stride, kind) in cases {
            let (padded, tight) = paired_source(src_w, src_h, stride);
            let mut scratch = Vec::new();
            let from_pad = scale_exact_box(
                kind,
                &padded,
                stride,
                src_w as u32,
                src_h as u32,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("padded box");
            let again = scale_exact_box(
                kind,
                &padded,
                stride,
                src_w as u32,
                src_h as u32,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("reused scratch");
            let from_tight = scale_exact_box(
                kind,
                &tight,
                src_w * 4,
                src_w as u32,
                src_h as u32,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("tight box");
            let reference = reference_for(kind, &padded, stride, src_w, src_h);
            assert_eq!(from_pad, reference, "{kind:?} {src_w}x{src_h}");
            assert_eq!(again, reference, "scratch reuse {kind:?}");
            assert_eq!(from_tight, reference, "padding leaked {kind:?}");
        }
    }

    #[test]
    fn scale_exact_box_refuses_a_short_buffer_or_the_wrong_size() {
        let src = vec![0u8; 64];
        assert!(
            scale_exact_box(ExactBox::Box2x, &src, 32, 8, 8, (4, 4), &mut Vec::new()).is_none()
        );
        let tight = vec![0u8; 8 * 8 * 4];
        assert!(
            scale_exact_box(ExactBox::Box2x, &tight, 8, 8, 8, (4, 4), &mut Vec::new()).is_none()
        );
        assert!(
            scale_exact_box(ExactBox::Box2x, &tight, 32, 8, 8, (6, 6), &mut Vec::new(),).is_none()
        );
        let remainder_2x = vec![0u8; 9 * 8 * 4];
        assert!(
            scale_exact_box(
                ExactBox::Box2x,
                &remainder_2x,
                9 * 4,
                9,
                8,
                (4, 4),
                &mut Vec::new(),
            )
            .is_none(),
            "9x8 -> 4x4 is not an exact 2x"
        );
        let remainder_43 = vec![0u8; 10 * 8 * 4];
        assert!(
            scale_exact_box(
                ExactBox::Area4to3,
                &remainder_43,
                10 * 4,
                10,
                8,
                (6, 6),
                &mut Vec::new(),
            )
            .is_none(),
            "10x8 -> 6x6 is not an exact 4:3"
        );
    }

    #[test]
    fn box_entry_points_leave_a_short_buffer_untouched() {
        let src = vec![1u8; 16];
        let mut dst = vec![7u8; 16];
        box2x(&src, 16, &mut dst, 8, 4, 2);
        assert_eq!(dst, vec![7u8; 16], "short 2x source");
        area_4to3(&src, 16, &mut dst, 8, 8, 8, &mut [0u16; 4]);
        assert_eq!(dst, vec![7u8; 16], "short 4:3 source");

        let src = vec![1u8; 32];
        let mut dst = vec![7u8; 4];
        box2x(&src, 16, &mut dst, 8, 2, 1);
        assert_eq!(dst, vec![7u8; 4], "short 2x destination");

        let src = vec![1u8; 64];
        let mut dst = vec![7u8; 8];
        let mut scratch = vec![9u16; 48];
        area_4to3(&src, 16, &mut dst, 12, 4, 4, &mut scratch);
        assert_eq!(dst, vec![7u8; 8], "short 4:3 destination");
        assert_eq!(scratch, vec![9u16; 48], "short 4:3 destination scratch");

        let mut dst = vec![7u8; 36];
        let mut scratch = vec![9u16; 4];
        area_4to3(&src, 16, &mut dst, 12, 4, 4, &mut scratch);
        assert_eq!(dst, vec![7u8; 36], "short 4:3 scratch");
        assert_eq!(scratch, vec![9u16; 4], "short 4:3 scratch bytes");
    }

    #[test]
    fn desktop_bgra_sizes_match_the_box_reference() {
        let cases = [
            (3840u32, 2160, 1920, 1080, ExactBox::Box2x),
            (2560, 1440, 1920, 1080, ExactBox::Area4to3),
        ];
        for (src_w, src_h, dst_w, dst_h, kind) in cases {
            let stride = src_w as usize * 4;
            let src = painted(src_w as usize, src_h as usize, stride, |x, y| {
                [
                    (x.wrapping_mul(13).wrapping_add(y.wrapping_mul(7))) as u8,
                    (x.wrapping_mul(3).wrapping_add(y)) as u8,
                    (x.wrapping_mul(17) ^ y.wrapping_mul(29)) as u8,
                    255,
                ]
            });
            let mut scratch = Vec::new();
            let scaled = scale_exact_box(
                kind,
                &src,
                stride,
                src_w,
                src_h,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("box");
            let reference = reference_for(kind, &src, stride, src_w as usize, src_h as usize);
            assert_eq!(scaled, reference, "{src_w}x{src_h} -> {dst_w}x{dst_h}");
        }
    }

    #[test]
    fn checkerboard_2x_is_the_rounded_average_and_not_bilinear() {
        ffmpeg::init().expect("FFmpeg initializes");
        let (src_w, src_h, dst_w, dst_h) = (16u32, 12, 8, 6);
        let stride = (src_w * 4) as usize;
        let src = painted(src_w as usize, src_h as usize, stride, |x, y| {
            let on = u8::from((x + y) % 2 == 0).wrapping_mul(255);
            [on, on, on, 0]
        });
        let scaled = scale_exact_box(
            ExactBox::Box2x,
            &src,
            stride,
            src_w,
            src_h,
            (dst_w, dst_h),
            &mut Vec::new(),
        )
        .expect("box");
        assert!(
            scaled
                .chunks_exact(4)
                .all(|pixel| pixel == [128, 128, 128, 0]),
            "2x2 average of a checkerboard is 128"
        );
        let mut context = bilinear_context(src_w, src_h, dst_w, dst_h);
        let bilinear = swscale_packed(&mut context, &src, stride, src_w, src_h, dst_w, dst_h);
        assert_ne!(scaled, bilinear, "checkerboard 2x matched bilinear");
    }

    #[test]
    fn constant_field_matches_bilinear_bytes() {
        ffmpeg::init().expect("FFmpeg initializes");
        for (src_w, src_h, dst_w, dst_h, kind) in [
            (16u32, 12, 8, 6, ExactBox::Box2x),
            (16, 12, 12, 9, ExactBox::Area4to3),
        ] {
            let stride = (src_w * 4) as usize;
            let src = painted(src_w as usize, src_h as usize, stride, |_, _| {
                [40, 80, 120, 255]
            });
            let scaled = scale_exact_box(
                kind,
                &src,
                stride,
                src_w,
                src_h,
                (dst_w, dst_h),
                &mut Vec::new(),
            )
            .expect("box");
            let mut context = bilinear_context(src_w, src_h, dst_w, dst_h);
            let bilinear = swscale_packed(&mut context, &src, stride, src_w, src_h, dst_w, dst_h);
            assert_eq!(
                scaled, bilinear,
                "{src_w}x{src_h} -> {dst_w}x{dst_h} constant field diverged from bilinear"
            );
        }
    }

    #[test]
    fn ramp_bgr_delta_against_bilinear_stays_within_a_few_levels() {
        ffmpeg::init().expect("FFmpeg initializes");
        let cases = [
            (64u32, 36, 32, 18, ExactBox::Box2x, "2x", 16u8),
            (64, 48, 48, 36, ExactBox::Area4to3, "4:3", 16),
            (320, 180, 160, 90, ExactBox::Box2x, "2x-320", 33),
            (320, 240, 240, 180, ExactBox::Area4to3, "4:3-320", 33),
        ];
        for (src_w, src_h, dst_w, dst_h, kind, label, limit) in cases {
            let stride = (src_w * 4) as usize;
            let src = painted(src_w as usize, src_h as usize, stride, |x, y| {
                [
                    (x * 255 / (src_w as usize).max(1)) as u8,
                    (y * 255 / (src_h as usize).max(1)) as u8,
                    ((x + y) % 256) as u8,
                    255,
                ]
            });
            let scaled = scale_exact_box(
                kind,
                &src,
                stride,
                src_w,
                src_h,
                (dst_w, dst_h),
                &mut Vec::new(),
            )
            .expect("box");
            let mut context = bilinear_context(src_w, src_h, dst_w, dst_h);
            let bilinear = swscale_packed(&mut context, &src, stride, src_w, src_h, dst_w, dst_h);
            let delta = channel_delta(&scaled, &bilinear, true);
            assert!(
                delta.max <= limit,
                "{label} ramp BGR delta vs bilinear max {} mean {:.3} over {} samples",
                delta.max,
                delta.mean,
                delta.count
            );
        }
    }

    #[test]
    fn packed_swscale_matches_a_tight_ffmpeg_frame() {
        ffmpeg::init().expect("FFmpeg initializes");
        let (src_w, src_h, dst_w, dst_h) = (32u32, 18, 20, 12);
        let stride = (src_w * 4) as usize;
        let src = painted(src_w as usize, src_h as usize, stride, |x, y| {
            [(x * 13 + y) as u8, (y * 9) as u8, (x ^ y) as u8, 255]
        });
        let mut context = bilinear_context(src_w, src_h, dst_w, dst_h);
        let packed = swscale_packed(&mut context, &src, stride, src_w, src_h, dst_w, dst_h);

        let mut frame = ffmpeg::frame::Video::new(Pixel::BGRA, src_w, src_h);
        let ff_stride = frame.stride(0);
        assert_eq!(ff_stride, stride);
        let data = frame.data_mut(0);
        for y in 0..src_h as usize {
            let start = y * stride;
            data[start..start + stride].copy_from_slice(&src[start..start + stride]);
        }
        let mut scaled = ffmpeg::frame::Video::empty();
        context.run(&frame, &mut scaled).expect("bilinear scale");
        let dst_stride = scaled.stride(0);
        let dst_row = (dst_w * 4) as usize;
        let mut direct = vec![0u8; dst_row * dst_h as usize];
        let dst_data = scaled.data(0);
        for y in 0..dst_h as usize {
            direct[y * dst_row..y * dst_row + dst_row]
                .copy_from_slice(&dst_data[y * dst_stride..y * dst_stride + dst_row]);
        }
        assert_eq!(packed, direct);
    }

    #[test]
    #[ignore = "release timing; cargo test -p cap-recording --release --lib bench_windows_bgra_box_against_swscale -- --ignored --nocapture"]
    fn bench_windows_bgra_box_against_swscale() {
        ffmpeg::init().expect("FFmpeg initializes");
        let runs = 31;
        let warmup = 5;
        #[cfg(target_arch = "x86_64")]
        let avx2 = is_x86_feature_detected!("avx2");
        #[cfg(not(target_arch = "x86_64"))]
        let avx2 = false;
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0);
        println!("avx2={avx2} cpus={cpus} warmup={warmup} n={runs} pixel=BGRA");
        for (src_w, src_h, dst_w, dst_h, kind, label) in [
            (3840u32, 2160, 1920, 1080, ExactBox::Box2x, "2x"),
            (2560, 1440, 1920, 1080, ExactBox::Area4to3, "4:3"),
        ] {
            let stride = (src_w * 4) as usize;
            let noise = painted(src_w as usize, src_h as usize, stride, |x, y| {
                [
                    (x.wrapping_mul(13).wrapping_add(y.wrapping_mul(7))) as u8,
                    (x.wrapping_mul(3).wrapping_add(y)) as u8,
                    (x.wrapping_mul(17) ^ y.wrapping_mul(29)) as u8,
                    255,
                ]
            });
            let ramp = painted(src_w as usize, src_h as usize, stride, |x, y| {
                [
                    (x * 255 / (src_w as usize).max(1)) as u8,
                    (y * 255 / (src_h as usize).max(1)) as u8,
                    ((x + y) % 256) as u8,
                    255,
                ]
            });
            let constant = painted(src_w as usize, src_h as usize, stride, |_, _| {
                [40, 80, 120, 255]
            });
            let mut scratch = Vec::new();
            let scaled = scale_exact_box(
                kind,
                &noise,
                stride,
                src_w,
                src_h,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("box");
            let reference = reference_for(kind, &noise, stride, src_w as usize, src_h as usize);
            assert_eq!(scaled, reference, "{label} reference");
            let mut context = bilinear_context(src_w, src_h, dst_w, dst_h);
            let sw_noise = swscale_packed(&mut context, &noise, stride, src_w, src_h, dst_w, dst_h);
            let noise_delta = channel_delta(&scaled, &sw_noise, true);
            assert!(
                noise_delta.changed > 0,
                "{label} box matched bilinear on noise"
            );
            let ramp_scaled = scale_exact_box(
                kind,
                &ramp,
                stride,
                src_w,
                src_h,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("ramp box");
            let sw_ramp = swscale_packed(&mut context, &ramp, stride, src_w, src_h, dst_w, dst_h);
            let ramp_delta = channel_delta(&ramp_scaled, &sw_ramp, true);
            let const_scaled = scale_exact_box(
                kind,
                &constant,
                stride,
                src_w,
                src_h,
                (dst_w, dst_h),
                &mut scratch,
            )
            .expect("constant box");
            let sw_const =
                swscale_packed(&mut context, &constant, stride, src_w, src_h, dst_w, dst_h);
            assert_eq!(const_scaled, sw_const, "{label} constant field");

            for _ in 0..warmup {
                std::hint::black_box(
                    scale_exact_box(
                        kind,
                        &noise,
                        stride,
                        src_w,
                        src_h,
                        (dst_w, dst_h),
                        &mut scratch,
                    )
                    .expect("warmup box"),
                );
                std::hint::black_box(swscale_packed(
                    &mut context,
                    &noise,
                    stride,
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                ));
            }
            let mut box_times = Vec::with_capacity(runs);
            let mut sw_times = Vec::with_capacity(runs);
            for _ in 0..runs {
                let started = std::time::Instant::now();
                std::hint::black_box(
                    scale_exact_box(
                        kind,
                        &noise,
                        stride,
                        src_w,
                        src_h,
                        (dst_w, dst_h),
                        &mut scratch,
                    )
                    .expect("box"),
                );
                box_times.push(started.elapsed().as_secs_f64() * 1000.0);
                let started = std::time::Instant::now();
                std::hint::black_box(swscale_packed(
                    &mut context,
                    &noise,
                    stride,
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                ));
                sw_times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            let box_med = median(&box_times);
            let sw_med = median(&sw_times);
            let speedup = if box_med == 0.0 {
                0.0
            } else {
                sw_med / box_med
            };
            let aligned = stride.is_multiple_of(256);
            println!(
                "{src_w}x{src_h} -> {dst_w}x{dst_h} {label} stride={stride} pitch256={aligned} n={runs} box_median_ms={box_med:.3} box_min_ms={:.3} swscale_median_ms={sw_med:.3} swscale_min_ms={:.3} speedup={speedup:.2}x noise_rgb_max={} noise_rgb_mean={:.3} noise_changed={}/{} ramp_rgb_max={} ramp_rgb_mean={:.3} reference_equal=true const_equal=true",
                min_ms(&box_times),
                min_ms(&sw_times),
                noise_delta.max,
                noise_delta.mean,
                noise_delta.changed,
                noise_delta.count,
                ramp_delta.max,
                ramp_delta.mean,
            );
        }
    }

    fn reference_for(
        kind: ExactBox,
        src: &[u8],
        stride: usize,
        src_w: usize,
        src_h: usize,
    ) -> Vec<u8> {
        match kind {
            ExactBox::Box2x => {
                let dw = src_w / 2;
                let dh = src_h / 2;
                let mut dst = vec![0u8; dw * dh * 4];
                box2x_reference(src, stride, &mut dst, dw * 4, dw, dh);
                dst
            }
            ExactBox::Area4to3 => {
                let dw = src_w / 4 * 3;
                let dh = src_h / 4 * 3;
                let mut dst = vec![0u8; dw * dh * 4];
                area_reference(src, stride, &mut dst, dw * 4, src_w, src_h);
                dst
            }
        }
    }

    fn painted(
        width: usize,
        height: usize,
        stride: usize,
        pixel: impl Fn(usize, usize) -> [u8; 4],
    ) -> Vec<u8> {
        assert!(stride >= width * 4);
        let mut buf = vec![0xFFu8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let px = pixel(x, y);
                let i = y * stride + x * 4;
                buf[i..i + 4].copy_from_slice(&px);
            }
        }
        buf
    }

    // Mirrors WindowsFrameScaler::scale_frame after as_buffer: copy each row
    // into an FFmpeg frame, run cached bilinear, then pack tight BGRA rows.
    fn swscale_packed(
        context: &mut ffmpeg::software::scaling::Context,
        src: &[u8],
        src_stride: usize,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Vec<u8> {
        let row_length = (src_w * 4) as usize;
        let mut src_frame = ffmpeg::frame::Video::new(Pixel::BGRA, src_w, src_h);
        let ff_stride = src_frame.stride(0);
        let ff_data = src_frame.data_mut(0);
        for row in 0..src_h as usize {
            let s_start = row * src_stride;
            let d_start = row * ff_stride;
            let copy_len = row_length.min(
                src.len()
                    .saturating_sub(s_start)
                    .min(ff_data.len().saturating_sub(d_start)),
            );
            if copy_len > 0 {
                ff_data[d_start..d_start + copy_len]
                    .copy_from_slice(&src[s_start..s_start + copy_len]);
            }
        }
        let mut dst_frame = ffmpeg::frame::Video::new(Pixel::BGRA, dst_w, dst_h);
        context
            .run(&src_frame, &mut dst_frame)
            .expect("bilinear scale");
        let dst_stride = dst_frame.stride(0);
        let dst_row_length = (dst_w * 4) as usize;
        let mut pixel_data = vec![0u8; dst_row_length * dst_h as usize];
        let dst_data = dst_frame.data(0);
        for row in 0..dst_h as usize {
            let s_start = row * dst_stride;
            let d_start = row * dst_row_length;
            let copy_len = dst_row_length.min(
                dst_data
                    .len()
                    .saturating_sub(s_start)
                    .min(pixel_data.len().saturating_sub(d_start)),
            );
            if copy_len > 0 {
                pixel_data[d_start..d_start + copy_len]
                    .copy_from_slice(&dst_data[s_start..s_start + copy_len]);
            }
        }
        pixel_data
    }

    fn bilinear_context(
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> ffmpeg::software::scaling::Context {
        ffmpeg::software::scaling::Context::get(
            Pixel::BGRA,
            src_w,
            src_h,
            Pixel::BGRA,
            dst_w,
            dst_h,
            ffmpeg::software::scaling::Flags::BILINEAR,
        )
        .expect("bilinear context")
    }

    struct Delta {
        max: u8,
        mean: f64,
        changed: usize,
        count: usize,
    }

    fn channel_delta(left: &[u8], right: &[u8], rgb_only: bool) -> Delta {
        assert_eq!(left.len(), right.len());
        let last = if rgb_only { 3 } else { 4 };
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut changed = 0usize;
        let mut count = 0usize;
        for (pa, pb) in left.chunks_exact(4).zip(right.chunks_exact(4)) {
            for c in 0..last {
                let diff = pa[c].abs_diff(pb[c]);
                max = max.max(diff);
                sum += u64::from(diff);
                changed += usize::from(diff != 0);
                count += 1;
            }
        }
        Delta {
            max,
            mean: if count == 0 {
                0.0
            } else {
                sum as f64 / count as f64
            },
            changed,
            count,
        }
    }

    fn median(times: &[f64]) -> f64 {
        let mut sorted = times.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    }

    fn min_ms(times: &[f64]) -> f64 {
        times.iter().copied().fold(f64::INFINITY, f64::min)
    }
}
