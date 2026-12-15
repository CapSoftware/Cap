pub const PROFILE_BINS: usize = 32;
const FLAT_SPAN: u8 = 2;
pub type Profile = [u8; PROFILE_BINS];

pub fn opaque_rgba(bytes: &[u8], width: usize, height: usize, stride: usize) -> Option<Vec<u8>> {
    let row_bytes = width.checked_mul(4)?;
    if row_bytes == 0
        || stride < row_bytes
        || bytes.len()
            < stride
                .checked_mul(height.checked_sub(1)?)?
                .checked_add(row_bytes)?
    {
        return None;
    }
    let total_bytes = row_bytes.checked_mul(height)?;
    let mut rgba = Vec::with_capacity(total_bytes);
    let dst = rgba.spare_capacity_mut();
    #[cfg(target_arch = "x86_64")]
    let use_avx2 = is_x86_feature_detected!("avx2");
    for (row_idx, input) in bytes.chunks(stride).take(height).enumerate() {
        let row_dst = &mut dst[row_idx * row_bytes..(row_idx + 1) * row_bytes];
        #[cfg(target_arch = "x86_64")]
        let done = if use_avx2 {
            unsafe {
                bgra_to_opaque_rgba_avx2(input.as_ptr(), row_dst.as_mut_ptr().cast::<u8>(), width)
            }
        } else {
            0
        };
        #[cfg(not(target_arch = "x86_64"))]
        let done = 0usize;
        let mut out_off = done * 4;
        for src in input[done * 4..row_bytes].as_chunks::<4>().0 {
            row_dst[out_off].write(src[2]);
            row_dst[out_off + 1].write(src[1]);
            row_dst[out_off + 2].write(src[0]);
            row_dst[out_off + 3].write(255);
            out_off += 4;
        }
    }
    unsafe { rgba.set_len(total_bytes) };
    Some(rgba)
}

pub fn transpose_rgba(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2")
        && width.checked_mul(height).and_then(|n| n.checked_mul(4)) == Some(rgba.len())
    {
        let mut out = Vec::with_capacity(rgba.len());
        unsafe {
            transpose_rgba_avx2(
                rgba.as_ptr(),
                out.spare_capacity_mut().as_mut_ptr().cast::<u8>(),
                width,
                height,
            );
            out.set_len(rgba.len());
        }
        return out;
    }
    transpose::<4>(rgba, width, height)
}

pub fn transpose_rgb(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    transpose::<3>(rgb, width, height)
}

fn transpose<const N: usize>(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; bytes.len()];
    const BLOCK: usize = 32;
    for y0 in (0..height).step_by(BLOCK) {
        for x0 in (0..width).step_by(BLOCK) {
            for y in y0..(y0 + BLOCK).min(height) {
                for x in x0..(x0 + BLOCK).min(width) {
                    let from = (y * width + x) * N;
                    let to = (x * height + y) * N;
                    out[to..to + N].copy_from_slice(&bytes[from..from + N]);
                }
            }
        }
    }
    out
}

pub fn push_rgb(out: &mut Vec<u8>, rgba: &[u8]) {
    let pixels = rgba.len() / 4;
    let add = pixels * 3;
    let start = out.len();
    out.reserve(add);
    copy_rgb_uninit(&mut out.spare_capacity_mut()[..add], rgba, pixels);
    unsafe { out.set_len(start + add) };
}

pub fn copy_rgb(out: &mut [u8], rgba: &[u8]) {
    let pixels = (out.len() / 3).min(rgba.len() / 4);
    #[cfg(target_arch = "x86_64")]
    let done = if is_x86_feature_detected!("avx2") {
        unsafe { copy_rgb_avx2(out.as_mut_ptr(), rgba.as_ptr(), pixels) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0usize;
    for (to, from) in out[done * 3..pixels * 3]
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(rgba[done * 4..pixels * 4].as_chunks::<4>().0)
    {
        to.copy_from_slice(&from[..3]);
    }
}

fn copy_rgb_uninit(out: &mut [std::mem::MaybeUninit<u8>], rgba: &[u8], pixels: usize) {
    #[cfg(target_arch = "x86_64")]
    let done = if is_x86_feature_detected!("avx2") {
        unsafe { copy_rgb_avx2(out.as_mut_ptr().cast::<u8>(), rgba.as_ptr(), pixels) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0usize;
    let mut out_off = done * 3;
    for from in rgba[done * 4..pixels * 4].as_chunks::<4>().0 {
        out[out_off].write(from[0]);
        out[out_off + 1].write(from[1]);
        out[out_off + 2].write(from[2]);
        out_off += 3;
    }
}

pub fn sample_row(out: &mut [u8], line: &[u8], channels: usize, columns: &[usize]) {
    for (pixel, &source) in out.as_chunks_mut::<4>().0.iter_mut().zip(columns) {
        let i = source * channels;
        pixel.copy_from_slice(&[line[i + 2], line[i + 1], line[i], 255]);
    }
}

pub fn describe_line(line: &[u8]) -> (u64, Profile, bool) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && line.len() / 4 >= PROFILE_BINS {
        let (profile, detailed) = unsafe { profile_and_detail_avx2(line) };
        return (hash_line(line), profile, detailed);
    }
    let profile = profile_line(line);
    let (low, high) = profile
        .iter()
        .fold((u8::MAX, 0), |(low, high), v| (low.min(*v), high.max(*v)));
    let detailed = high.saturating_sub(low) > FLAT_SPAN || line_has_detail(line);
    (hash_line(line), profile, detailed)
}

pub fn profile_error(prev: &[Profile], cur: &[Profile], step: usize) -> f32 {
    let step = step.max(1);
    let count = prev.len().min(cur.len());
    if count == 0 {
        return f32::MAX;
    }
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        let (total, lines) = unsafe { profile_error_avx2(&prev[..count], &cur[..count], step) };
        return total as f32 / (lines as f32 * PROFILE_BINS as f32);
    }
    let mut total = 0u64;
    let mut lines = 0u64;
    for (a, b) in prev.iter().zip(cur).step_by(step) {
        let row_diff: u16 = a
            .iter()
            .zip(b)
            .map(|(&x, &y)| u16::from(x.abs_diff(y)))
            .sum();
        total += u64::from(row_diff);
        lines += 1;
    }
    if lines == 0 {
        return f32::MAX;
    }
    total as f32 / (lines as f32 * PROFILE_BINS as f32)
}

pub fn hash_line(line: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut hash = line.len() as u64;
    let (chunks, rest) = line.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
    }
    let mut tail = [0u8; 8];
    tail[..rest.len()].copy_from_slice(rest);
    hash = (hash.rotate_left(5) ^ u64::from_le_bytes(tail)).wrapping_mul(K);
    hash ^= hash >> 31;
    hash.wrapping_mul(K)
}

/// Whether a line is anything but one colour: thin text can average out to
/// a flat profile.
fn line_has_detail(line: &[u8]) -> bool {
    let Some(first) = line.get(..3) else {
        return false;
    };
    line.as_chunks::<4>().0.iter().any(|pixel| {
        pixel[..3]
            .iter()
            .zip(first)
            .any(|(a, b)| a.abs_diff(*b) > FLAT_SPAN)
    })
}

fn profile_line(line: &[u8]) -> [u8; PROFILE_BINS] {
    let pixels = line.len() / 4;
    let mut profile = [0u8; PROFILE_BINS];
    for (bin, value) in profile.iter_mut().enumerate() {
        let start = bin * pixels / PROFILE_BINS;
        let end = ((bin + 1) * pixels / PROFILE_BINS)
            .max(start + 1)
            .min(pixels);
        if start >= end {
            continue;
        }
        let mut sum = 0u32;
        for pixel in line[start * 4..end * 4].as_chunks::<4>().0 {
            sum += (pixel[0] as u32 * 2 + pixel[1] as u32 * 5 + pixel[2] as u32) >> 3;
        }
        *value = (sum / (end - start) as u32) as u8;
    }
    profile
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn bgra_to_opaque_rgba_avx2(src: *const u8, dst: *mut u8, pixels: usize) -> usize {
    use std::arch::x86_64::*;
    let shuf = _mm256_setr_epi8(
        2, 1, 0, -1, 6, 5, 4, -1, 10, 9, 8, -1, 14, 13, 12, -1, 2, 1, 0, -1, 6, 5, 4, -1, 10, 9, 8,
        -1, 14, 13, 12, -1,
    );
    let alpha = _mm256_set1_epi32(0xFF00_0000u32 as i32);
    let chunks = pixels / 8;
    for i in 0..chunks {
        let off = i * 32;
        unsafe {
            let v = _mm256_loadu_si256(src.add(off).cast());
            let out = _mm256_or_si256(_mm256_shuffle_epi8(v, shuf), alpha);
            _mm256_storeu_si256(dst.add(off).cast(), out);
        }
    }
    chunks * 8
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_rgb_avx2(dst: *mut u8, src: *const u8, pixels: usize) -> usize {
    use std::arch::x86_64::*;
    let shuf = _mm256_setr_epi8(
        0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1, 0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13,
        14, -1, -1, -1, -1,
    );
    let chunks = pixels / 8;
    for i in 0..chunks {
        unsafe {
            let v = _mm256_loadu_si256(src.add(i * 32).cast());
            let packed = _mm256_shuffle_epi8(v, shuf);
            let lo = _mm256_castsi256_si128(packed);
            let hi = _mm256_extracti128_si256::<1>(packed);
            let out0 = _mm_or_si128(lo, _mm_slli_si128::<12>(hi));
            let out1 = _mm_srli_si128::<4>(hi);
            let out_ptr = dst.add(i * 24);
            _mm_storeu_si128(out_ptr.cast(), out0);
            _mm_storel_epi64(out_ptr.add(16).cast(), out1);
        }
    }
    chunks * 8
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn transpose_rgba_avx2(src: *const u8, dst: *mut u8, width: usize, height: usize) {
    use std::arch::x86_64::*;
    let src_u32 = src.cast::<u32>();
    let dst_u32 = dst.cast::<u32>();
    let w8 = width & !7;
    let h8 = height & !7;
    const TILE: usize = 32;
    for y_tile in (0..h8).step_by(TILE) {
        let y_end = (y_tile + TILE).min(h8);
        for x_tile in (0..w8).step_by(TILE) {
            let x_end = (x_tile + TILE).min(w8);
            for y0 in (y_tile..y_end).step_by(8) {
                for x0 in (x_tile..x_end).step_by(8) {
                    unsafe {
                        let r0 = _mm256_loadu_si256(src_u32.add(y0 * width + x0).cast());
                        let r1 = _mm256_loadu_si256(src_u32.add((y0 + 1) * width + x0).cast());
                        let r2 = _mm256_loadu_si256(src_u32.add((y0 + 2) * width + x0).cast());
                        let r3 = _mm256_loadu_si256(src_u32.add((y0 + 3) * width + x0).cast());
                        let r4 = _mm256_loadu_si256(src_u32.add((y0 + 4) * width + x0).cast());
                        let r5 = _mm256_loadu_si256(src_u32.add((y0 + 5) * width + x0).cast());
                        let r6 = _mm256_loadu_si256(src_u32.add((y0 + 6) * width + x0).cast());
                        let r7 = _mm256_loadu_si256(src_u32.add((y0 + 7) * width + x0).cast());

                        let t0 = _mm256_unpacklo_epi32(r0, r1);
                        let t1 = _mm256_unpackhi_epi32(r0, r1);
                        let t2 = _mm256_unpacklo_epi32(r2, r3);
                        let t3 = _mm256_unpackhi_epi32(r2, r3);
                        let t4 = _mm256_unpacklo_epi32(r4, r5);
                        let t5 = _mm256_unpackhi_epi32(r4, r5);
                        let t6 = _mm256_unpacklo_epi32(r6, r7);
                        let t7 = _mm256_unpackhi_epi32(r6, r7);

                        let s0 = _mm256_unpacklo_epi64(t0, t2);
                        let s1 = _mm256_unpackhi_epi64(t0, t2);
                        let s2 = _mm256_unpacklo_epi64(t1, t3);
                        let s3 = _mm256_unpackhi_epi64(t1, t3);
                        let s4 = _mm256_unpacklo_epi64(t4, t6);
                        let s5 = _mm256_unpackhi_epi64(t4, t6);
                        let s6 = _mm256_unpacklo_epi64(t5, t7);
                        let s7 = _mm256_unpackhi_epi64(t5, t7);

                        let c0 = _mm256_permute2x128_si256::<0x20>(s0, s4);
                        let c1 = _mm256_permute2x128_si256::<0x20>(s1, s5);
                        let c2 = _mm256_permute2x128_si256::<0x20>(s2, s6);
                        let c3 = _mm256_permute2x128_si256::<0x20>(s3, s7);
                        let c4 = _mm256_permute2x128_si256::<0x31>(s0, s4);
                        let c5 = _mm256_permute2x128_si256::<0x31>(s1, s5);
                        let c6 = _mm256_permute2x128_si256::<0x31>(s2, s6);
                        let c7 = _mm256_permute2x128_si256::<0x31>(s3, s7);

                        _mm256_storeu_si256(dst_u32.add(x0 * height + y0).cast(), c0);
                        _mm256_storeu_si256(dst_u32.add((x0 + 1) * height + y0).cast(), c1);
                        _mm256_storeu_si256(dst_u32.add((x0 + 2) * height + y0).cast(), c2);
                        _mm256_storeu_si256(dst_u32.add((x0 + 3) * height + y0).cast(), c3);
                        _mm256_storeu_si256(dst_u32.add((x0 + 4) * height + y0).cast(), c4);
                        _mm256_storeu_si256(dst_u32.add((x0 + 5) * height + y0).cast(), c5);
                        _mm256_storeu_si256(dst_u32.add((x0 + 6) * height + y0).cast(), c6);
                        _mm256_storeu_si256(dst_u32.add((x0 + 7) * height + y0).cast(), c7);
                    }
                }
            }
        }
    }
    for y in 0..h8 {
        for x in w8..width {
            unsafe {
                let px = src_u32.add(y * width + x).read_unaligned();
                dst_u32.add(x * height + y).write_unaligned(px);
            }
        }
    }
    for y in h8..height {
        for x in 0..width {
            unsafe {
                let px = src_u32.add(y * width + x).read_unaligned();
                dst_u32.add(x * height + y).write_unaligned(px);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn profile_and_detail_avx2(line: &[u8]) -> (Profile, bool) {
    use std::arch::x86_64::*;
    let pixels = line.len() / 4;
    let ptr = line.as_ptr();
    let first_px = unsafe { ptr.cast::<i32>().read_unaligned() };
    let first_vec = _mm256_set1_epi32(first_px);
    let flat_vec = _mm256_set1_epi32(i32::from_le_bytes([FLAT_SPAN, FLAT_SPAN, FLAT_SPAN, 255]));
    let weights = _mm256_set1_epi32(i32::from_le_bytes([2, 5, 1, 0]));
    let ones16 = _mm256_set1_epi16(1);
    let mut detail_acc = _mm256_setzero_si256();
    let mut scalar_detail = false;
    let mut profile = [0u8; PROFILE_BINS];
    let first_rgb = [line[0], line[1], line[2]];
    let mut low = u8::MAX;
    let mut high = 0u8;

    for (bin, value) in profile.iter_mut().enumerate() {
        let start = bin * pixels / PROFILE_BINS;
        let end = ((bin + 1) * pixels / PROFILE_BINS)
            .max(start + 1)
            .min(pixels);
        let count = end - start;
        let mut idx = start;
        let mut sum_vec = _mm256_setzero_si256();
        while idx + 8 <= end {
            unsafe {
                let v = _mm256_loadu_si256(ptr.add(idx * 4).cast());
                let p16 = _mm256_maddubs_epi16(v, weights);
                let sum32 = _mm256_madd_epi16(p16, ones16);
                sum_vec = _mm256_add_epi32(sum_vec, _mm256_srli_epi32::<3>(sum32));
                let diff =
                    _mm256_sub_epi8(_mm256_max_epu8(v, first_vec), _mm256_min_epu8(v, first_vec));
                detail_acc = _mm256_or_si256(detail_acc, _mm256_subs_epu8(diff, flat_vec));
            }
            idx += 8;
        }
        let lo128 = _mm256_castsi256_si128(sum_vec);
        let hi128 = _mm256_extracti128_si256::<1>(sum_vec);
        let s128 = _mm_add_epi32(lo128, hi128);
        let s64 = _mm_add_epi32(s128, _mm_srli_si128::<8>(s128));
        let s32 = _mm_add_epi32(s64, _mm_srli_si128::<4>(s64));
        let mut sum = _mm_cvtsi128_si32(s32) as u32;
        for pixel in line[idx * 4..end * 4].as_chunks::<4>().0 {
            sum += (pixel[0] as u32 * 2 + pixel[1] as u32 * 5 + pixel[2] as u32) >> 3;
            if !scalar_detail
                && (pixel[0].abs_diff(first_rgb[0]) > FLAT_SPAN
                    || pixel[1].abs_diff(first_rgb[1]) > FLAT_SPAN
                    || pixel[2].abs_diff(first_rgb[2]) > FLAT_SPAN)
            {
                scalar_detail = true;
            }
        }
        let bin_val = (sum / count as u32) as u8;
        *value = bin_val;
        low = low.min(bin_val);
        high = high.max(bin_val);
    }
    let detailed = high.saturating_sub(low) > FLAT_SPAN
        || scalar_detail
        || _mm256_testz_si256(detail_acc, detail_acc) == 0;
    (profile, detailed)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn profile_error_avx2(prev: &[Profile], cur: &[Profile], step: usize) -> (u64, u64) {
    use std::arch::x86_64::*;
    const { assert!(std::mem::size_of::<Profile>() == 32) };
    let mut acc = _mm256_setzero_si256();
    let mut lines = 0u64;
    let mut i = 0usize;
    let len = prev.len();
    let p_ptr = prev.as_ptr();
    let c_ptr = cur.as_ptr();
    while i < len {
        unsafe {
            let va = _mm256_loadu_si256(p_ptr.add(i).cast());
            let vb = _mm256_loadu_si256(c_ptr.add(i).cast());
            acc = _mm256_add_epi64(acc, _mm256_sad_epu8(va, vb));
        }
        lines += 1;
        i = i.saturating_add(step);
    }
    let lo128 = _mm256_castsi256_si128(acc);
    let hi128 = _mm256_extracti128_si256::<1>(acc);
    let s128 = _mm_add_epi64(lo128, hi128);
    let s64 = _mm_add_epi64(s128, _mm_srli_si128::<8>(s128));
    (_mm_cvtsi128_si64(s64) as u64, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_bgra_accepts_a_short_final_row_and_ignores_alpha() {
        let bytes = [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
        ];
        assert_eq!(
            opaque_rgba(&bytes, 2, 2, 12).unwrap(),
            [3, 2, 1, 255, 7, 6, 5, 255, 15, 14, 13, 255, 19, 18, 17, 255]
        );
        assert_eq!(opaque_rgba(&bytes[..19], 2, 2, 12), None);
        assert_eq!(opaque_rgba(&bytes, 2, 2, 7), None);
        assert_eq!(opaque_rgba(&bytes, 2, 0, 12), None);
        assert_eq!(opaque_rgba(&bytes, usize::MAX, 2, 12), None);
        assert_eq!(opaque_rgba(&bytes, 2, 2, usize::MAX), None);
    }

    #[test]
    fn opaque_rgba_matches_scalar_across_widths_and_strides() {
        for (w, h, pad) in [(1, 1, 0), (7, 3, 4), (8, 2, 0), (17, 5, 12), (33, 4, 8)] {
            let stride = w * 4 + pad;
            let mut input = vec![0u8; stride * h];
            for (i, b) in input.iter_mut().enumerate() {
                *b = (i.wrapping_mul(37) ^ (i >> 3)) as u8;
            }
            let actual = opaque_rgba(&input, w, h, stride).unwrap();
            let mut expected = Vec::with_capacity(w * h * 4);
            for row in input.chunks(stride).take(h) {
                for px in row[..w * 4].as_chunks::<4>().0 {
                    expected.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            assert_eq!(actual, expected, "opaque_rgba mismatch for {w}x{h}+{pad}");
        }
    }

    #[test]
    fn transpose_rgba_matches_scalar_across_dimensions() {
        for (w, h) in [(1, 1), (7, 9), (8, 8), (9, 17), (33, 35), (64, 48)] {
            let input: Vec<u8> = (0..w * h * 4)
                .map(|i: usize| (i.wrapping_mul(29) & 0xFF) as u8)
                .collect();
            assert_eq!(
                transpose_rgba(&input, w, h),
                transpose::<4>(&input, w, h),
                "transpose_rgba mismatch for {w}x{h}"
            );
        }
    }

    #[test]
    fn copy_and_push_rgb_match_scalar_across_lengths() {
        for pixels in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 35] {
            let rgba: Vec<u8> = (0..pixels * 4)
                .map(|i: usize| (i.wrapping_mul(19) & 0xFF) as u8)
                .collect();
            let expected: Vec<u8> = rgba
                .chunks_exact(4)
                .flat_map(|px| [px[0], px[1], px[2]])
                .collect();
            let mut copied = vec![0xAA; pixels * 3];
            copy_rgb(&mut copied, &rgba);
            assert_eq!(copied, expected, "copy_rgb mismatch for {pixels}");
            let mut pushed = vec![1, 2, 3];
            push_rgb(&mut pushed, &rgba);
            assert_eq!(&pushed[..3], &[1, 2, 3]);
            assert_eq!(
                &pushed[3..],
                expected.as_slice(),
                "push_rgb mismatch for {pixels}"
            );
        }
    }

    #[test]
    fn describe_line_matches_scalar_reference() {
        let scalar_describe = |line: &[u8]| {
            let profile = profile_line(line);
            let (low, high) = profile
                .iter()
                .fold((u8::MAX, 0), |(low, high), v| (low.min(*v), high.max(*v)));
            let detailed = high.saturating_sub(low) > FLAT_SPAN || line_has_detail(line);
            (hash_line(line), profile, detailed)
        };
        for pixels in [0, 1, 15, 31, 32, 33, 63, 64, 100, 1920] {
            let mut flat = vec![0u8; pixels * 4];
            for (i, px) in flat.chunks_exact_mut(4).enumerate() {
                px.copy_from_slice(&[100, 120, 140, (i * 17) as u8]);
            }
            assert_eq!(
                describe_line(&flat),
                scalar_describe(&flat),
                "flat {pixels}"
            );
            if pixels > 0 {
                let mut tail_detail = flat.clone();
                tail_detail[(pixels - 1) * 4] = 103;
                assert_eq!(
                    describe_line(&tail_detail),
                    scalar_describe(&tail_detail),
                    "tail detail {pixels}"
                );
                let mut mid_detail = flat.clone();
                mid_detail[(pixels / 2) * 4 + 1] = 117;
                assert_eq!(
                    describe_line(&mid_detail),
                    scalar_describe(&mid_detail),
                    "mid detail {pixels}"
                );
            }
            let varied: Vec<u8> = (0..pixels * 4)
                .map(|i: usize| (i.wrapping_mul(13) & 0xFF) as u8)
                .collect();
            assert_eq!(
                describe_line(&varied),
                scalar_describe(&varied),
                "varied {pixels}"
            );
        }
    }

    #[test]
    fn profile_error_matches_scalar_reference() {
        let prev: Vec<Profile> = (0..65)
            .map(|r| std::array::from_fn(|c| ((r * 31 + c * 7) & 0xFF) as u8))
            .collect();
        let cur: Vec<Profile> = (0..65)
            .map(|r| std::array::from_fn(|c| ((r * 19 + c * 11 + 5) & 0xFF) as u8))
            .collect();
        for step in [0, 1, 2, 3, 7] {
            let mut total = 0u64;
            let mut lines = 0u64;
            for (a, b) in prev.iter().zip(&cur).step_by(step.max(1)) {
                let row_diff: u16 = a
                    .iter()
                    .zip(b)
                    .map(|(&x, &y)| u16::from(x.abs_diff(y)))
                    .sum();
                total += u64::from(row_diff);
                lines += 1;
            }
            let expected = total as f32 / (lines as f32 * PROFILE_BINS as f32);
            assert_eq!(
                profile_error(&prev, &cur, step).to_bits(),
                expected.to_bits()
            );
        }
        assert_eq!(profile_error(&[], &[], 1), f32::MAX);
    }
}
