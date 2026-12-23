use std::mem::MaybeUninit;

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
    let output_len = row_bytes.checked_mul(height)?;

    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified above and bounds are checked for every row.
            return Some(unsafe {
                opaque_rgba_avx2(bytes, width, height, stride, row_bytes, output_len)
            });
        }
        if is_x86_feature_detected!("ssse3") {
            // SAFETY: SSSE3 is verified above and bounds are checked for every row.
            return Some(unsafe {
                opaque_rgba_ssse3(bytes, width, height, stride, row_bytes, output_len)
            });
        }
    }

    Some(opaque_rgba_scalar(
        bytes, height, stride, row_bytes, output_len,
    ))
}

fn opaque_rgba_scalar(
    bytes: &[u8],
    height: usize,
    stride: usize,
    row_bytes: usize,
    output_len: usize,
) -> Vec<u8> {
    let mut rgba = Vec::<u8>::with_capacity(output_len);
    let dest: *mut u8 = rgba.as_mut_ptr();
    // SAFETY: caller verified bytes covers row * stride + row_bytes for each row in 0..height,
    // and [u8; 4] has alignment 1. Every output byte is written before set_len.
    unsafe {
        for row in 0..height {
            let src = bytes.as_ptr().add(row * stride);
            let dst = dest.add(row * row_bytes);
            let mut offset = 0;
            while offset < row_bytes {
                let px = u32::from_le_bytes(src.add(offset).cast::<[u8; 4]>().read());
                let out = ((px & 0x00ff_0000) >> 16)
                    | (px & 0x0000_ff00)
                    | ((px & 0x0000_00ff) << 16)
                    | 0xff00_0000;
                dst.add(offset).cast::<[u8; 4]>().write(out.to_le_bytes());
                offset += 4;
            }
        }
        rgba.set_len(output_len);
    }
    rgba
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn opaque_rgba_avx2(
    bytes: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    row_bytes: usize,
    output_len: usize,
) -> Vec<u8> {
    use std::arch::x86_64::*;

    let mut rgba = Vec::<u8>::with_capacity(output_len);
    let dest: *mut u8 = rgba.as_mut_ptr();
    // vpshufb operates independently per 16-byte lane, so the mask repeats.
    let shuffle = _mm256_setr_epi8(
        2, 1, 0, -1, 6, 5, 4, -1, 10, 9, 8, -1, 14, 13, 12, -1, 2, 1, 0, -1, 6, 5, 4, -1, 10, 9, 8,
        -1, 14, 13, 12, -1,
    );
    let alpha = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let simd_bytes = (width & !7) * 4;
    // SAFETY: caller verified row bounds; simd_bytes <= row_bytes and the tail covers the rest.
    unsafe {
        for row in 0..height {
            let src = bytes.as_ptr().add(row * stride);
            let dst = dest.add(row * row_bytes);
            let mut offset = 0;
            while offset < simd_bytes {
                let v = _mm256_loadu_si256(src.add(offset).cast());
                let out = _mm256_or_si256(_mm256_shuffle_epi8(v, shuffle), alpha);
                _mm256_storeu_si256(dst.add(offset).cast(), out);
                offset += 32;
            }
            while offset < row_bytes {
                *dst.add(offset) = *src.add(offset + 2);
                *dst.add(offset + 1) = *src.add(offset + 1);
                *dst.add(offset + 2) = *src.add(offset);
                *dst.add(offset + 3) = 255;
                offset += 4;
            }
        }
        rgba.set_len(output_len);
    }
    rgba
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn opaque_rgba_ssse3(
    bytes: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    row_bytes: usize,
    output_len: usize,
) -> Vec<u8> {
    use std::arch::x86_64::*;

    let mut rgba = Vec::<u8>::with_capacity(output_len);
    let dest: *mut u8 = rgba.as_mut_ptr();
    let shuffle = _mm_setr_epi8(2, 1, 0, -1, 6, 5, 4, -1, 10, 9, 8, -1, 14, 13, 12, -1);
    let alpha = _mm_set1_epi32(0xff00_0000u32 as i32);
    let simd_bytes = (width & !3) * 4;
    // SAFETY: caller verified row bounds; simd_bytes <= row_bytes and the tail covers the rest.
    unsafe {
        for row in 0..height {
            let src = bytes.as_ptr().add(row * stride);
            let dst = dest.add(row * row_bytes);
            let mut offset = 0;
            while offset < simd_bytes {
                let v = _mm_loadu_si128(src.add(offset).cast());
                let out = _mm_or_si128(_mm_shuffle_epi8(v, shuffle), alpha);
                _mm_storeu_si128(dst.add(offset).cast(), out);
                offset += 16;
            }
            while offset < row_bytes {
                *dst.add(offset) = *src.add(offset + 2);
                *dst.add(offset + 1) = *src.add(offset + 1);
                *dst.add(offset + 2) = *src.add(offset);
                *dst.add(offset + 3) = 255;
                offset += 4;
            }
        }
        rgba.set_len(output_len);
    }
    rgba
}

pub fn transpose_rgba(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    if width == 0 || height == 0 {
        return vec![0; rgba.len()];
    }
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified above.
            return unsafe { transpose_rgba_avx2(rgba, width, height) };
        }
        transpose_rgba_sse2(rgba, width, height)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        transpose_tiled::<4>(rgba, width, height)
    }
}

pub fn transpose_rgb(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    transpose_tiled::<3>(rgb, width, height)
}

fn transpose_tiled<const N: usize>(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    if width == 0 || height == 0 {
        return vec![0; bytes.len()];
    }
    let pixels = width.checked_mul(height).unwrap();
    let used = pixels * N;
    let source = &bytes.as_chunks::<N>().0[..pixels];
    let mut out = Vec::with_capacity(bytes.len());
    let target = &mut out.spare_capacity_mut()[..used].as_chunks_mut::<N>().0;
    const BLOCK: usize = 32;
    let mut y0 = 0;
    while y0 < height {
        let y_end = (y0 + BLOCK).min(height);
        let mut x0 = 0;
        while x0 < width {
            let x_end = (x0 + BLOCK).min(width);
            for y in y0..y_end {
                let row = &source[y * width + x0..y * width + x_end];
                for (dx, &pixel) in row.iter().enumerate() {
                    target[(x0 + dx) * height + y] = pixel.map(MaybeUninit::new);
                }
            }
            x0 += BLOCK;
        }
        y0 += BLOCK;
    }
    out.spare_capacity_mut()[used..bytes.len()].fill(MaybeUninit::new(0));
    // SAFETY: tiles cover every (x, y) in width * height and trailing bytes are zeroed.
    unsafe { out.set_len(bytes.len()) };
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn transpose_rgba_avx2(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    use std::arch::x86_64::*;

    let pixels = width.checked_mul(height).unwrap();
    let used = pixels * 4;
    assert!(used <= bytes.len());
    let mut out = Vec::<u8>::with_capacity(bytes.len());
    let src_ptr = bytes.as_ptr().cast::<u32>();
    let dst_ptr = out.as_mut_ptr().cast::<u32>();
    const TILE: usize = 32;
    let mut x0 = 0;
    // SAFETY: used <= bytes.len() and all accesses satisfy y < height, x < width.
    // The 8x8 SIMD block stays inside [x0..x_end) x [y0..y_end); tails cover leftovers.
    unsafe {
        while x0 < width {
            let x_end = (x0 + TILE).min(width);
            let x_simd_end = x0 + ((x_end - x0) & !7);
            let mut y0 = 0;
            while y0 < height {
                let y_end = (y0 + TILE).min(height);
                let y_simd_end = y0 + ((y_end - y0) & !7);
                let mut x = x0;
                while x < x_simd_end {
                    let mut y = y0;
                    while y < y_simd_end {
                        let r0 = _mm256_loadu_si256(src_ptr.add(y * width + x).cast());
                        let r1 = _mm256_loadu_si256(src_ptr.add((y + 1) * width + x).cast());
                        let r2 = _mm256_loadu_si256(src_ptr.add((y + 2) * width + x).cast());
                        let r3 = _mm256_loadu_si256(src_ptr.add((y + 3) * width + x).cast());
                        let r4 = _mm256_loadu_si256(src_ptr.add((y + 4) * width + x).cast());
                        let r5 = _mm256_loadu_si256(src_ptr.add((y + 5) * width + x).cast());
                        let r6 = _mm256_loadu_si256(src_ptr.add((y + 6) * width + x).cast());
                        let r7 = _mm256_loadu_si256(src_ptr.add((y + 7) * width + x).cast());

                        let t0 = _mm256_unpacklo_epi32(r0, r1);
                        let t1 = _mm256_unpackhi_epi32(r0, r1);
                        let t2 = _mm256_unpacklo_epi32(r2, r3);
                        let t3 = _mm256_unpackhi_epi32(r2, r3);
                        let t4 = _mm256_unpacklo_epi32(r4, r5);
                        let t5 = _mm256_unpackhi_epi32(r4, r5);
                        let t6 = _mm256_unpacklo_epi32(r6, r7);
                        let t7 = _mm256_unpackhi_epi32(r6, r7);

                        let u0 = _mm256_unpacklo_epi64(t0, t2);
                        let u1 = _mm256_unpackhi_epi64(t0, t2);
                        let u2 = _mm256_unpacklo_epi64(t1, t3);
                        let u3 = _mm256_unpackhi_epi64(t1, t3);
                        let u4 = _mm256_unpacklo_epi64(t4, t6);
                        let u5 = _mm256_unpackhi_epi64(t4, t6);
                        let u6 = _mm256_unpacklo_epi64(t5, t7);
                        let u7 = _mm256_unpackhi_epi64(t5, t7);

                        _mm256_storeu_si256(
                            dst_ptr.add(x * height + y).cast(),
                            _mm256_permute2x128_si256::<0x20>(u0, u4),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 1) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x20>(u1, u5),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 2) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x20>(u2, u6),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 3) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x20>(u3, u7),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 4) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x31>(u0, u4),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 5) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x31>(u1, u5),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 6) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x31>(u2, u6),
                        );
                        _mm256_storeu_si256(
                            dst_ptr.add((x + 7) * height + y).cast(),
                            _mm256_permute2x128_si256::<0x31>(u3, u7),
                        );
                        y += 8;
                    }
                    for yy in y_simd_end..y_end {
                        for xx in x..x + 8 {
                            dst_ptr
                                .add(xx * height + yy)
                                .cast::<[u8; 4]>()
                                .write(src_ptr.add(yy * width + xx).cast::<[u8; 4]>().read());
                        }
                    }
                    x += 8;
                }
                for xx in x_simd_end..x_end {
                    for yy in y0..y_end {
                        dst_ptr
                            .add(xx * height + yy)
                            .cast::<[u8; 4]>()
                            .write(src_ptr.add(yy * width + xx).cast::<[u8; 4]>().read());
                    }
                }
                y0 += TILE;
            }
            x0 += TILE;
        }
        std::ptr::write_bytes(out.as_mut_ptr().add(used), 0, bytes.len() - used);
        out.set_len(bytes.len());
    }
    out
}

#[cfg(target_arch = "x86_64")]
fn transpose_rgba_sse2(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    use std::arch::x86_64::*;

    let pixels = width.checked_mul(height).unwrap();
    let used = pixels * 4;
    assert!(used <= bytes.len());
    let mut out = Vec::<u8>::with_capacity(bytes.len());
    let src_ptr = bytes.as_ptr().cast::<u32>();
    let dst_ptr = out.as_mut_ptr().cast::<u32>();
    const TILE: usize = 32;
    let mut y0 = 0;
    // SAFETY: SSE2 is baseline on x86_64; used <= bytes.len() and tails cover leftovers.
    unsafe {
        while y0 < height {
            let y_end = (y0 + TILE).min(height);
            let y_simd_end = y0 + ((y_end - y0) & !3);
            let mut x0 = 0;
            while x0 < width {
                let x_end = (x0 + TILE).min(width);
                let x_simd_end = x0 + ((x_end - x0) & !3);
                let mut y = y0;
                while y < y_simd_end {
                    let mut x = x0;
                    while x < x_simd_end {
                        let r0 = _mm_loadu_si128(src_ptr.add(y * width + x).cast());
                        let r1 = _mm_loadu_si128(src_ptr.add((y + 1) * width + x).cast());
                        let r2 = _mm_loadu_si128(src_ptr.add((y + 2) * width + x).cast());
                        let r3 = _mm_loadu_si128(src_ptr.add((y + 3) * width + x).cast());
                        let t0 = _mm_unpacklo_epi32(r0, r1);
                        let t1 = _mm_unpackhi_epi32(r0, r1);
                        let t2 = _mm_unpacklo_epi32(r2, r3);
                        let t3 = _mm_unpackhi_epi32(r2, r3);
                        _mm_storeu_si128(
                            dst_ptr.add(x * height + y).cast(),
                            _mm_unpacklo_epi64(t0, t2),
                        );
                        _mm_storeu_si128(
                            dst_ptr.add((x + 1) * height + y).cast(),
                            _mm_unpackhi_epi64(t0, t2),
                        );
                        _mm_storeu_si128(
                            dst_ptr.add((x + 2) * height + y).cast(),
                            _mm_unpacklo_epi64(t1, t3),
                        );
                        _mm_storeu_si128(
                            dst_ptr.add((x + 3) * height + y).cast(),
                            _mm_unpackhi_epi64(t1, t3),
                        );
                        x += 4;
                    }
                    for xx in x_simd_end..x_end {
                        for yy in y..y + 4 {
                            dst_ptr
                                .add(xx * height + yy)
                                .cast::<[u8; 4]>()
                                .write(src_ptr.add(yy * width + xx).cast::<[u8; 4]>().read());
                        }
                    }
                    y += 4;
                }
                for yy in y_simd_end..y_end {
                    for xx in x0..x_end {
                        dst_ptr
                            .add(xx * height + yy)
                            .cast::<[u8; 4]>()
                            .write(src_ptr.add(yy * width + xx).cast::<[u8; 4]>().read());
                    }
                }
                x0 += TILE;
            }
            y0 += TILE;
        }
        std::ptr::write_bytes(out.as_mut_ptr().add(used), 0, bytes.len() - used);
        out.set_len(bytes.len());
    }
    out
}

pub fn push_rgb(out: &mut Vec<u8>, rgba: &[u8]) {
    let start = out.len();
    out.resize(start + rgba.len() / 4 * 3, 0);
    copy_rgb(&mut out[start..], rgba);
}

pub fn copy_rgb(out: &mut [u8], rgba: &[u8]) {
    for (to, from) in out
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(rgba.as_chunks::<4>().0)
    {
        to.copy_from_slice(&from[..3]);
    }
}

pub fn sample_row(out: &mut [u8], line: &[u8], channels: usize, columns: &[usize]) {
    for (pixel, &source) in out.as_chunks_mut::<4>().0.iter_mut().zip(columns) {
        let i = source * channels;
        pixel.copy_from_slice(&[line[i + 2], line[i + 1], line[i], 255]);
    }
}

pub fn describe_line(line: &[u8]) -> (u64, Profile, bool) {
    let profile = profile_line(line);
    let (low, high) = profile
        .iter()
        .fold((u8::MAX, 0), |(low, high), v| (low.min(*v), high.max(*v)));
    let detailed = high.saturating_sub(low) > FLAT_SPAN || line_has_detail(line);
    (hash_line(line), profile, detailed)
}

pub fn profile_error(prev: &[Profile], cur: &[Profile], step: usize) -> f32 {
    let mut total = 0u64;
    let mut lines = 0u64;
    for (a, b) in prev.iter().zip(cur).step_by(step.max(1)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transposes_rgb_and_rgba_across_partial_blocks() {
        for (width, height) in [(0, 5), (5, 0), (1, 65), (33, 1), (31, 32), (65, 67)] {
            for channels in [3, 4] {
                let bytes: Vec<_> = (0..width * height * channels).map(|i| i as u8).collect();
                let mut expected = Vec::new();
                for x in 0..width {
                    for y in 0..height {
                        let start = (y * width + x) * channels;
                        expected.extend_from_slice(&bytes[start..start + channels]);
                    }
                }
                let actual = if channels == 3 {
                    transpose_rgb(&bytes, width, height)
                } else {
                    transpose_rgba(&bytes, width, height)
                };
                assert_eq!(actual, expected);
            }
        }
    }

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
    fn opaque_and_transpose_match_reference_across_tails_and_dispatch_paths() {
        for (w, h, pad) in [(1, 1, 0), (3, 5, 0), (7, 9, 4), (15, 17, 12), (33, 35, 8)] {
            let stride = w * 4 + pad;
            let len = stride * (h - 1) + w * 4;
            let data: Vec<u8> = (0..len)
                .map(|i: usize| (i.wrapping_mul(37) + 5) as u8)
                .collect();
            let row_bytes = w * 4;
            let output_len = row_bytes * h;
            let expected = opaque_rgba_scalar(&data, h, stride, row_bytes, output_len);
            assert_eq!(opaque_rgba(&data, w, h, stride).unwrap(), expected);
            #[cfg(target_arch = "x86_64")]
            {
                if is_x86_feature_detected!("ssse3") {
                    assert_eq!(
                        unsafe { opaque_rgba_ssse3(&data, w, h, stride, row_bytes, output_len) },
                        expected
                    );
                }
                if is_x86_feature_detected!("avx2") {
                    assert_eq!(
                        unsafe { opaque_rgba_avx2(&data, w, h, stride, row_bytes, output_len) },
                        expected
                    );
                }
            }
        }

        for (w, h) in [
            (1, 65),
            (33, 1),
            (7, 9),
            (8, 8),
            (15, 17),
            (31, 32),
            (33, 35),
            (65, 67),
        ] {
            for extra in [0, 2] {
                let data: Vec<u8> = (0..w * h * 4 + extra)
                    .map(|i: usize| (i.wrapping_mul(19) + 3) as u8)
                    .collect();
                let expected = transpose_tiled::<4>(&data, w, h);
                assert_eq!(transpose_rgba(&data, w, h), expected);
                #[cfg(target_arch = "x86_64")]
                {
                    assert_eq!(transpose_rgba_sse2(&data, w, h), expected);
                    if is_x86_feature_detected!("avx2") {
                        assert_eq!(unsafe { transpose_rgba_avx2(&data, w, h) }, expected);
                    }
                }
            }
        }
    }
}
