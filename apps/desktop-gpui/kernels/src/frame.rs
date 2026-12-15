use std::mem::MaybeUninit;

pub fn unpad_rows(data: &[u8], row_bytes: usize, stride: usize, rows: usize) -> Option<Vec<u8>> {
    if stride == 0 || stride < row_bytes {
        return None;
    }
    let output_len = row_bytes.checked_mul(rows)?;
    if rows == 0 {
        return Some(Vec::new());
    }
    let required = stride.checked_mul(rows - 1)?.checked_add(row_bytes)?;
    if data.len() < required {
        return None;
    }
    let mut tight = Vec::with_capacity(output_len);
    for row in data.chunks(stride).take(rows) {
        tight.extend_from_slice(&row[..row_bytes]);
    }
    Some(tight)
}

pub fn unpad_rgba_to_bgra(
    data: &[u8],
    width: usize,
    stride: usize,
    rows: usize,
) -> Option<Vec<u8>> {
    let row_bytes = width.checked_mul(4)?;
    let output_len = row_bytes.checked_mul(rows)?;
    if stride == 0 || stride < row_bytes || data.len() < stride.checked_mul(rows)? {
        return None;
    }
    if output_len == 0 {
        return Some(Vec::new());
    }

    #[cfg(target_arch = "x86_64")]
    {
        // AVX2 implies SSSE3 on hardware; check the wider kernel first.
        if is_x86_feature_detected!("avx2") {
            // SAFETY: feature detected. Each source row has `stride` bytes
            // (`stride * rows <= data.len()`), and `stride >= width * 4`.
            return Some(unsafe { unpad_rgba_to_bgra_avx2(data, width, stride, rows, row_bytes) });
        }
        if is_x86_feature_detected!("ssse3") {
            // SAFETY: same row bounds as the AVX2 path.
            return Some(unsafe { unpad_rgba_to_bgra_ssse3(data, width, stride, rows, row_bytes) });
        }
    }

    Some(unpad_rgba_to_bgra_scalar(
        data, width, stride, rows, row_bytes,
    ))
}

fn unpad_rgba_to_bgra_scalar(
    data: &[u8],
    width: usize,
    stride: usize,
    rows: usize,
    row_bytes: usize,
) -> Vec<u8> {
    let output_len = row_bytes * rows;
    let mut tight = Vec::with_capacity(output_len);
    let dest: *mut u8 = tight.as_mut_ptr();
    // SAFETY: dest is unused spare capacity; every output byte is written before set_len.
    unsafe {
        for row in 0..rows {
            swap_rgba_row_scalar(
                data.as_ptr().add(row * stride),
                dest.add(row * row_bytes),
                0,
                width,
            );
        }
        tight.set_len(output_len);
    }
    tight
}

#[inline(always)]
fn swap_rgba_row_scalar(src: *const u8, dst: *mut u8, start: usize, width: usize) {
    for col in start..width {
        // SAFETY: caller passes a pixel range inside both the source row and the dest row.
        unsafe {
            let s = src.add(col * 4);
            let d = dst.add(col * 4);
            *d = *s.add(2);
            *d.add(1) = *s.add(1);
            *d.add(2) = *s;
            *d.add(3) = *s.add(3);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn unpad_rgba_to_bgra_avx2(
    data: &[u8],
    width: usize,
    stride: usize,
    rows: usize,
    row_bytes: usize,
) -> Vec<u8> {
    use std::arch::x86_64::*;

    let output_len = row_bytes * rows;
    let mut tight = Vec::with_capacity(output_len);
    let dest: *mut u8 = tight.as_mut_ptr();
    // vpshufb indexes each 16-byte lane separately, so the mask repeats.
    let shuffle = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11,
        14, 13, 12, 15,
    );
    let simd_pixels = width & !7;
    let simd_bytes = simd_pixels * 4;
    for row in 0..rows {
        // SAFETY: row * stride + simd_bytes <= row * stride + row_bytes <= stride * rows,
        // which the caller checked against data.len(). Stores cover exactly row_bytes
        // once the scalar tail finishes the leftover pixels. set_len is below.
        unsafe {
            let src = data.as_ptr().add(row * stride);
            let dst = dest.add(row * row_bytes);
            let mut offset = 0;
            while offset < simd_bytes {
                debug_assert!(offset + 32 <= row_bytes);
                let loaded = _mm256_loadu_si256(src.add(offset).cast());
                let shuffled = _mm256_shuffle_epi8(loaded, shuffle);
                _mm256_storeu_si256(dst.add(offset).cast(), shuffled);
                offset += 32;
            }
            swap_rgba_row_scalar(src, dst, simd_pixels, width);
        }
    }
    // SAFETY: every output byte was written by the vector stores or the scalar tail.
    unsafe { tight.set_len(output_len) };
    tight
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn unpad_rgba_to_bgra_ssse3(
    data: &[u8],
    width: usize,
    stride: usize,
    rows: usize,
    row_bytes: usize,
) -> Vec<u8> {
    use std::arch::x86_64::*;

    let output_len = row_bytes * rows;
    let mut tight = Vec::with_capacity(output_len);
    let dest: *mut u8 = tight.as_mut_ptr();
    let shuffle = _mm_setr_epi8(2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);
    let simd_pixels = width & !3;
    let simd_bytes = simd_pixels * 4;
    for row in 0..rows {
        // SAFETY: same bound as the AVX2 kernel, with 16-byte groups instead of 32.
        unsafe {
            let src = data.as_ptr().add(row * stride);
            let dst = dest.add(row * row_bytes);
            let mut offset = 0;
            while offset < simd_bytes {
                debug_assert!(offset + 16 <= row_bytes);
                let loaded = _mm_loadu_si128(src.add(offset).cast());
                let shuffled = _mm_shuffle_epi8(loaded, shuffle);
                _mm_storeu_si128(dst.add(offset).cast(), shuffled);
                offset += 16;
            }
            swap_rgba_row_scalar(src, dst, simd_pixels, width);
        }
    }
    // SAFETY: every output byte was written by the vector stores or the scalar tail.
    unsafe { tight.set_len(output_len) };
    tight
}

pub fn swap_red_blue(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
}

pub fn swap_red_blue_into(source: &[u8], target: &mut Vec<u8>) {
    target.resize(source.len(), 0);
    let pixels_end = source.len() / 4 * 4;
    reorder_32bit_row::<2, 1, 0, 3>(&source[..pixels_end], &mut target[..pixels_end]);
    target[pixels_end..].copy_from_slice(&source[pixels_end..]);
}

pub fn crop_bgra_to_rgb(
    data: &[u8],
    (frame_width, frame_height): (u32, u32),
    (x, y, width, height): (u32, u32, u32, u32),
) -> Option<Vec<u8>> {
    if x.checked_add(width)? > frame_width || y.checked_add(height)? > frame_height {
        return None;
    }
    if width == 0 || height == 0 {
        return Some(Vec::new());
    }
    let stride = (frame_width as usize).checked_mul(4)?;
    let left = (x as usize).checked_mul(4)?;
    let start = (y as usize).checked_mul(stride)?.checked_add(left)?;
    let row_bytes = (width as usize).checked_mul(4)?;
    let span = (height as usize - 1)
        .checked_mul(stride)?
        .checked_add(row_bytes)?;
    let rows = data.get(start..start.checked_add(span)?)?;
    let rgb_stride = (width as usize).checked_mul(3)?;
    let len = rgb_stride.checked_mul(height as usize)?;
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("ssse3") {
        // SAFETY: feature detected. `rows` holds `height` rows spaced `stride` bytes
        // apart, and the last one still has `row_bytes` bytes, as checked above.
        return Some(unsafe {
            crop_bgra_to_rgb_ssse3(rows, stride, row_bytes, rgb_stride, height as usize, len)
        });
    }
    Some(crop_bgra_to_rgb_scalar(
        rows, stride, row_bytes, rgb_stride, len,
    ))
}

fn crop_bgra_to_rgb_scalar(
    rows: &[u8],
    stride: usize,
    row_bytes: usize,
    rgb_stride: usize,
    len: usize,
) -> Vec<u8> {
    assert!(
        stride > 0
            && rgb_stride > 0
            && rgb_stride == row_bytes / 4 * 3
            && len.is_multiple_of(rgb_stride)
            && rows.len().div_ceil(stride) >= len / rgb_stride
    );
    let mut rgb = Vec::with_capacity(len);
    let spare = &mut rgb.spare_capacity_mut()[..len];
    for (row, out) in rows.chunks(stride).zip(spare.chunks_exact_mut(rgb_stride)) {
        for (src, dst) in row[..row_bytes]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<3>().0)
        {
            *dst = [
                MaybeUninit::new(src[2]),
                MaybeUninit::new(src[1]),
                MaybeUninit::new(src[0]),
            ];
        }
    }
    // SAFETY: the assert gives every one of the `len / rgb_stride` output rows a source
    // row (`row[..row_bytes]` panics if one is short), and that row's `rgb_stride / 3`
    // pixels write all `rgb_stride` bytes of it.
    unsafe { rgb.set_len(len) };
    rgb
}

/// Packs four BGRA pixels into 12 RGB bytes per `pshufb` and stores all 16 lanes
/// straight into the output. The 4 extra bytes land on pixels that the next store,
/// the scalar tail or the next row writes afterwards; the last row's extra bytes land
/// in 4 bytes of spare capacity. The output is never zero-filled first.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn crop_bgra_to_rgb_ssse3(
    rows: &[u8],
    stride: usize,
    row_bytes: usize,
    rgb_stride: usize,
    height: usize,
    len: usize,
) -> Vec<u8> {
    use std::arch::x86_64::*;

    let shuffle = _mm_setr_epi8(2, 1, 0, 6, 5, 4, 10, 9, 8, 14, 13, 12, -1, -1, -1, -1);
    let pixels = row_bytes / 4;
    let simd_pixels = pixels & !3;
    let mut rgb: Vec<u8> = Vec::with_capacity(len + 4);
    let out = rgb.as_mut_ptr();
    for row in 0..height {
        // SAFETY: row `row` starts at `row * stride` and has `row_bytes` readable bytes
        // (the caller's bounds check covers the last row's `row_bytes`). Loads read
        // `src[4p..4p + 16]` with `p + 4 <= pixels`, inside the row. Stores write
        // `dst[3p..3p + 16]`, which ends at most at `(row + 1) * rgb_stride + 4 <= len + 4`,
        // the capacity. Every byte of `dst[..rgb_stride]` is written by the vector stores
        // or the scalar tail, and rows are written in order, so a later write always
        // replaces the 4 spill bytes of an earlier store.
        unsafe {
            let src = rows.as_ptr().add(row * stride);
            let dst = out.add(row * rgb_stride);
            let mut p = 0;
            while p < simd_pixels {
                let packed = _mm_shuffle_epi8(_mm_loadu_si128(src.add(p * 4).cast()), shuffle);
                _mm_storeu_si128(dst.add(p * 3).cast(), packed);
                p += 4;
            }
            while p < pixels {
                *dst.add(p * 3) = *src.add(p * 4 + 2);
                *dst.add(p * 3 + 1) = *src.add(p * 4 + 1);
                *dst.add(p * 3 + 2) = *src.add(p * 4);
                p += 1;
            }
        }
    }
    // SAFETY: every byte in `0..len` was written above.
    unsafe { rgb.set_len(len) };
    rgb
}

pub fn copy_rows(
    data: &[u8],
    row_bytes: usize,
    stride: usize,
    rows: usize,
    mirrored: bool,
) -> Option<Vec<u8>> {
    if stride < row_bytes || data.len() < rows.checked_mul(stride)? {
        return None;
    }
    let output_len = rows.checked_mul(row_bytes)?;
    if output_len == 0 {
        return Some(Vec::new());
    }
    if !mirrored {
        let mut pixels = Vec::with_capacity(output_len);
        for input in data.chunks(stride).take(rows) {
            pixels.extend_from_slice(&input[..row_bytes]);
        }
        return Some(pixels);
    }
    let mut pixels = Vec::with_capacity(output_len);
    let spare = &mut pixels.spare_capacity_mut()[..output_len];
    for (input, output) in data.chunks(stride).zip(spare.chunks_exact_mut(row_bytes)) {
        let (target, padding) = output.as_chunks_mut::<4>();
        for (pixel, source) in target
            .iter_mut()
            .zip(input[..row_bytes].as_chunks::<4>().0.iter().rev())
        {
            *pixel = source.map(MaybeUninit::new);
        }
        padding.fill(MaybeUninit::new(0));
    }
    // SAFETY: every row writes all row_bytes of its chunk, so all output_len bytes are initialized.
    unsafe { pixels.set_len(output_len) };
    Some(pixels)
}

pub fn downsample_nearest(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    target_width: u32,
    target_height: u32,
) -> Vec<u8> {
    let target_width = target_width as usize;
    let target_height = target_height as usize;
    let mut pixels = Vec::with_capacity(target_width * target_height * 4);
    for y in 0..target_height {
        let row = &data[y * height / target_height * stride..];
        for x in 0..target_width {
            let offset = x * width / target_width * 4;
            pixels.extend_from_slice(&row[offset..offset + 4]);
        }
    }
    pixels
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ChannelOrder {
    Bgra,
    Rgba,
    Argb,
    Abgr,
}

pub fn convert_32bit_rows(
    raw_data: &[u8],
    bytes_per_row: usize,
    width: usize,
    height: usize,
    order: ChannelOrder,
) -> Option<Vec<u8>> {
    if height == 0 {
        return Some(Vec::new());
    }
    let row_bytes = width.checked_mul(4)?;
    let readable_rows = match raw_data.len().checked_sub(row_bytes) {
        None => 0,
        Some(_) if bytes_per_row == 0 => height,
        Some(remaining) => remaining / bytes_per_row + 1,
    };
    if readable_rows < height {
        let row_start = readable_rows.checked_mul(bytes_per_row)?;
        let row_end = row_start.checked_add(row_bytes)?;
        tracing::warn!(
            row_start,
            row_end,
            raw_len = raw_data.len(),
            "Row bounds exceeded raw data length during thumbnail capture",
        );
        return None;
    }
    if row_bytes == 0 {
        return Some(Vec::new());
    }

    let mut rgba_data = vec![0; row_bytes.checked_mul(height)?];
    for y in 0..height {
        let row_start = y * bytes_per_row;
        let row = &raw_data[row_start..row_start + row_bytes];
        let output = &mut rgba_data[y * row_bytes..(y + 1) * row_bytes];
        match order {
            ChannelOrder::Bgra => reorder_32bit_row::<2, 1, 0, 3>(row, output),
            ChannelOrder::Rgba => output.copy_from_slice(row),
            ChannelOrder::Argb => reorder_32bit_row::<1, 2, 3, 0>(row, output),
            ChannelOrder::Abgr => reorder_32bit_row::<3, 2, 1, 0>(row, output),
        }
    }

    Some(rgba_data)
}

fn reorder_32bit_row<const R: usize, const G: usize, const B: usize, const A: usize>(
    source: &[u8],
    target: &mut [u8],
) {
    for (source, target) in source
        .as_chunks::<4>()
        .0
        .iter()
        .zip(target.as_chunks_mut::<4>().0)
    {
        *target = [source[R], source[G], source[B], source[A]];
    }
}

#[derive(Copy, Clone)]
pub enum Nv12Range {
    Video,
    _Full,
}

pub fn convert_nv12_planes(
    y_plane: &[u8],
    y_stride: usize,
    uv_plane: &[u8],
    uv_stride: usize,
    width: usize,
    height: usize,
    range: Nv12Range,
) -> Option<Vec<u8>> {
    let rgba_len = width.checked_mul(height)?.checked_mul(4)?;
    if width == 0 || height == 0 {
        return Some(Vec::new());
    }
    let uv_row_bytes = width.div_ceil(2).checked_mul(2)?;
    let y_required = (height - 1).checked_mul(y_stride)?.checked_add(width)?;
    if y_required > y_plane.len() {
        tracing::warn!(
            y_required,
            width,
            y_plane_len = y_plane.len(),
            "Y row exceeded plane length during conversion",
        );
        return None;
    }
    let uv_required = ((height - 1) / 2)
        .checked_mul(uv_stride)?
        .checked_add(uv_row_bytes)?;
    if uv_required > uv_plane.len() {
        tracing::warn!(
            uv_required,
            uv_row_bytes,
            uv_plane_len = uv_plane.len(),
            "UV row exceeded plane length during conversion",
        );
        return None;
    }

    let mut rgba_data = vec![0u8; rgba_len];

    for y_idx in 0..height {
        let y_row_start = y_idx * y_stride;
        let y_row = &y_plane[y_row_start..y_row_start + width];

        let uv_row_start = (y_idx / 2) * uv_stride;
        let uv_row = &uv_plane[uv_row_start..uv_row_start + uv_row_bytes];

        let dst_row = &mut rgba_data[y_idx * width * 4..(y_idx + 1) * width * 4];
        for (x, (&y_val, dst)) in y_row.iter().zip(dst_row.chunks_exact_mut(4)).enumerate() {
            let uv_index = (x / 2) * 2;
            let cb = uv_row[uv_index];
            let cr = uv_row[uv_index + 1];
            let (r, g, b) = ycbcr_to_rgb(y_val, cb, cr, range);
            dst[0] = r;
            dst[1] = g;
            dst[2] = b;
            dst[3] = 255;
        }
    }

    Some(rgba_data)
}

pub fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8, range: Nv12Range) -> (u8, u8, u8) {
    let y = y as f32;
    let cb = cb as f32 - 128.0;
    let cr = cr as f32 - 128.0;

    let (y_value, scale) = match range {
        Nv12Range::Video => ((y - 16.0).max(0.0), 1.164383_f32),
        Nv12Range::_Full => (y, 1.0_f32),
    };

    let r = scale * y_value + 1.596027_f32 * cr;
    let g = scale * y_value - 0.391762_f32 * cb - 0.812968_f32 * cr;
    let b = scale * y_value + 2.017232_f32 * cb;

    (clamp_channel(r), clamp_channel(g), clamp_channel(b))
}

fn clamp_channel(value: f32) -> u8 {
    value.clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsamples_with_nearest_source_pixels() {
        let source: Vec<u8> = (0..4u8)
            .flat_map(|y| (0..4u8).flat_map(move |x| [x, y, 0, 255]))
            .collect();
        assert_eq!(
            downsample_nearest(&source, 4, 4, 16, 2, 2),
            vec![0, 0, 0, 255, 2, 0, 0, 255, 0, 2, 0, 255, 2, 2, 0, 255]
        );
    }

    const PADDED: [u8; 20] = [
        1, 2, 3, 4, 5, 6, 7, 8, 99, 99, //
        9, 10, 11, 12, 13, 14, 15, 16, 99, 99,
    ];

    #[test]
    fn unpads_rows_and_swaps_red_and_blue() {
        assert_eq!(
            unpad_rgba_to_bgra(&PADDED, 2, 10, 2).unwrap(),
            vec![3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
        assert_eq!(unpad_rows(&PADDED, 8, 10, 1).unwrap(), PADDED[..8].to_vec());
    }

    #[test]
    fn unpads_wgpu_aligned_stride_without_copying_padding() {
        let width = 3usize;
        let height = 2usize;
        let stride = 256;
        let mut data = vec![99u8; stride * height];
        for row in 0..height {
            for column in 0..width {
                let base = row * stride + column * 4;
                data[base] = 10;
                data[base + 1] = 20;
                data[base + 2] = 30;
                data[base + 3] = 255;
            }
        }
        let out = unpad_rgba_to_bgra(&data, width, stride, height).unwrap();
        assert_eq!(
            out,
            vec![
                30, 20, 10, 255, 30, 20, 10, 255, 30, 20, 10, 255, 30, 20, 10, 255, 30, 20, 10,
                255, 30, 20, 10, 255
            ]
        );
        assert!(!out.contains(&99));
    }

    #[test]
    fn rejects_short_rows_and_zero_stride() {
        assert_eq!(unpad_rgba_to_bgra(&[0; 12], 4, 12, 1), None);
        assert_eq!(unpad_rgba_to_bgra(&[0; 16], 4, 0, 1), None);
    }

    fn swapped_copy(data: &[u8], width: usize, stride: usize, rows: usize) -> Vec<u8> {
        let row_bytes = width * 4;
        let mut out = vec![0u8; row_bytes * rows];
        for row in 0..rows {
            for col in 0..width {
                let s = row * stride + col * 4;
                let d = row * row_bytes + col * 4;
                out[d] = data[s + 2];
                out[d + 1] = data[s + 1];
                out[d + 2] = data[s];
                out[d + 3] = data[s + 3];
            }
        }
        out
    }

    fn assert_unpad_helpers(
        data: &[u8],
        width: usize,
        stride: usize,
        rows: usize,
        expected: &[u8],
    ) {
        let row_bytes = width * 4;
        assert_eq!(
            unpad_rgba_to_bgra(data, width, stride, rows).unwrap(),
            expected,
            "dispatch width {width} stride {stride} rows {rows}"
        );
        assert_eq!(
            unpad_rgba_to_bgra_scalar(data, width, stride, rows, row_bytes),
            expected,
            "scalar width {width} stride {stride} rows {rows}"
        );
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("ssse3") {
                let ssse3 =
                    unsafe { unpad_rgba_to_bgra_ssse3(data, width, stride, rows, row_bytes) };
                assert_eq!(
                    ssse3, expected,
                    "ssse3 width {width} stride {stride} rows {rows}"
                );
            }
            if is_x86_feature_detected!("avx2") {
                let avx2 = unsafe { unpad_rgba_to_bgra_avx2(data, width, stride, rows, row_bytes) };
                assert_eq!(
                    avx2, expected,
                    "avx2 width {width} stride {stride} rows {rows}"
                );
            }
        }
    }

    #[test]
    fn unpad_matches_an_independent_swap_across_tails_and_padding() {
        let widths = [1usize, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, 33, 1080, 1248];
        let rows = [1usize, 2, 3];
        for width in widths {
            for rows in rows {
                let row_bytes = width * 4;
                for stride in [row_bytes, row_bytes + 4, row_bytes.next_multiple_of(256)] {
                    let mut data = vec![0xA5u8; stride * rows];
                    for row in 0..rows {
                        for byte in 0..row_bytes {
                            data[row * stride + byte] = (row * 17 + byte * 3 + 1) as u8;
                        }
                    }
                    let expected = swapped_copy(&data, width, stride, rows);
                    assert_unpad_helpers(&data, width, stride, rows, &expected);
                }
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn ssse3_and_avx2_unpad_match_scalar_on_the_preview_frame() {
        let width = 1248usize;
        let rows = 702usize;
        let stride = (width * 4).next_multiple_of(256);
        let mut data = vec![0xA5u8; stride * rows];
        for row in 0..rows {
            for byte in 0..width * 4 {
                data[row * stride + byte] = (row.wrapping_mul(13) + byte) as u8;
            }
        }
        let scalar = unpad_rgba_to_bgra_scalar(&data, width, stride, rows, width * 4);
        if is_x86_feature_detected!("ssse3") {
            let ssse3 = unsafe { unpad_rgba_to_bgra_ssse3(&data, width, stride, rows, width * 4) };
            assert_eq!(ssse3, scalar);
        }
        if is_x86_feature_detected!("avx2") {
            let avx2 = unsafe { unpad_rgba_to_bgra_avx2(&data, width, stride, rows, width * 4) };
            assert_eq!(avx2, scalar);
        }
        assert_eq!(
            unpad_rgba_to_bgra(&data, width, stride, rows).unwrap(),
            scalar
        );
    }

    #[test]
    fn crop_bgra_to_rgb_preserves_offsets_and_ignores_alpha() {
        let data: Vec<_> = (0..12u8)
            .flat_map(|i| {
                [
                    i,
                    60 + i,
                    160 + i,
                    if i.is_multiple_of(2) { 0 } else { 255 },
                ]
            })
            .collect();
        assert_eq!(
            crop_bgra_to_rgb(&data, (4, 3), (1, 1, 2, 2)).unwrap(),
            [165, 65, 5, 166, 66, 6, 169, 69, 9, 170, 70, 10]
        );
        assert_eq!(
            crop_bgra_to_rgb(&data, (4, 3), (3, 2, 1, 1)).unwrap(),
            [171, 71, 11]
        );
        assert_eq!(
            crop_bgra_to_rgb(&data[..44], (4, 3), (1, 1, 2, 2)),
            crop_bgra_to_rgb(&data, (4, 3), (1, 1, 2, 2))
        );
        assert!(crop_bgra_to_rgb(&data[..43], (4, 3), (1, 1, 2, 2)).is_none());
    }

    #[test]
    fn crop_bgra_to_rgb_matches_each_source_pixel_at_odd_widths() {
        for width in (1..=70).chain([127, 128, 129, 257]) {
            let data: Vec<u8> = (0..width * 5 * 4).map(|i| (i * 7 + 3) as u8).collect();
            for (x, y, w, h) in [
                (0, 0, width, 5),
                (width / 2, 1, width - width / 2, 3),
                (width / 3, 2, width - width / 3, 3),
                (0, 4, width, 1),
            ] {
                // End the input at the crop's last byte so no kernel has slack to read into.
                let end = (((y + h - 1) * width + x + w) * 4) as usize;
                let actual = crop_bgra_to_rgb(&data[..end], (width, 5), (x, y, w, h)).unwrap();
                let mut expected = Vec::new();
                for row in y..y + h {
                    for col in x..x + w {
                        let i = (row * width + col) as usize * 4;
                        expected.extend_from_slice(&[data[i + 2], data[i + 1], data[i]]);
                    }
                }
                assert_eq!(actual, expected);
                let start = ((y * width + x) * 4) as usize;
                let scalar = crop_bgra_to_rgb_scalar(
                    &data[start..end],
                    width as usize * 4,
                    w as usize * 4,
                    w as usize * 3,
                    (w * h) as usize * 3,
                );
                assert_eq!(scalar, expected);
            }
        }
    }

    #[test]
    fn crop_bgra_to_rgb_checks_bounds_before_allocating() {
        let data = [0; 48];
        for rect in [
            (3, 0, 2, 1),
            (0, 2, 1, 2),
            (u32::MAX, 0, 1, 1),
            (0, u32::MAX, 1, 1),
            (1, 1, u32::MAX, u32::MAX),
        ] {
            assert!(crop_bgra_to_rgb(&data, (4, 3), rect).is_none());
        }
        let huge = (u32::MAX, u32::MAX);
        assert!(crop_bgra_to_rgb(&data, huge, (0, 0, huge.0, huge.1)).is_none());
        assert!(crop_bgra_to_rgb(&data, huge, (0, huge.1 - 1, 1, 1)).is_none());
        for rect in [(4, 0, 0, 3), (0, 3, 4, 0), (4, 3, 0, 0)] {
            assert_eq!(crop_bgra_to_rgb(&data, (4, 3), rect), Some(Vec::new()));
        }
    }

    #[test]
    fn copies_rows_and_mirrors_each_row() {
        assert_eq!(
            copy_rows(&PADDED, 8, 10, 2, false).unwrap(),
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
        assert_eq!(
            copy_rows(&PADDED, 8, 10, 2, true).unwrap(),
            vec![5, 6, 7, 8, 1, 2, 3, 4, 13, 14, 15, 16, 9, 10, 11, 12]
        );
        assert_eq!(copy_rows(&PADDED, 8, 6, 2, false), None);
        assert_eq!(copy_rows(&PADDED, 8, 10, 3, false), None);
    }

    fn zeroed_copy_rows(
        data: &[u8],
        row_bytes: usize,
        stride: usize,
        rows: usize,
        mirrored: bool,
    ) -> Vec<u8> {
        let mut pixels = vec![0; rows * row_bytes];
        for (row, output) in pixels.chunks_exact_mut(row_bytes.max(1)).enumerate() {
            let input = &data[row * stride..row * stride + row_bytes];
            if mirrored {
                let source = input.as_chunks::<4>().0.iter().rev();
                for (target, source) in output.as_chunks_mut::<4>().0.iter_mut().zip(source) {
                    *target = *source;
                }
            } else {
                output.copy_from_slice(input);
            }
        }
        pixels
    }

    #[test]
    fn copy_rows_matches_a_zeroed_copy_for_every_shape() {
        for (row_bytes, stride, rows) in [
            (0, 0, 3),
            (0, 8, 3),
            (8, 8, 0),
            (4, 4, 1),
            (12, 12, 5),
            (12, 16, 5),
            (15, 15, 3),
            (15, 64, 3),
            (1280 * 3, 1280 * 3 + 64, 7),
            (1366 * 4, (1366 * 4usize).next_multiple_of(256), 9),
        ] {
            let data: Vec<u8> = (0..stride * rows + 5).map(|i| (i * 7 + 3) as u8).collect();
            for mirrored in [false, true] {
                assert_eq!(
                    copy_rows(&data, row_bytes, stride, rows, mirrored).unwrap(),
                    zeroed_copy_rows(&data, row_bytes, stride, rows, mirrored),
                    "{row_bytes} {stride} {rows} {mirrored}"
                );
            }
        }
    }

    #[test]
    fn swaps_into_a_reused_buffer() {
        let mut target = vec![0; 99];
        swap_red_blue_into(&[1, 2, 3, 4], &mut target);
        assert_eq!(target, vec![3, 2, 1, 4]);
    }

    #[test]
    fn converts_multiple_padded_rows_without_last_row_padding() {
        let expected = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        for raw in [&PADDED[..], &PADDED[..18]] {
            assert_eq!(
                convert_32bit_rows(raw, 10, 2, 2, ChannelOrder::Rgba),
                Some(expected.clone())
            );
        }
    }

    #[test]
    fn rejects_a_truncated_second_row() {
        assert_eq!(
            convert_32bit_rows(&PADDED[..17], 10, 2, 2, ChannelOrder::Rgba),
            None
        );
    }

    #[test]
    fn zero_stride_reuses_a_complete_row_and_rejects_short_input() {
        let raw = [1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            convert_32bit_rows(&raw, 0, 2, 2, ChannelOrder::Bgra),
            Some(vec![3, 2, 1, 4, 7, 6, 5, 8, 3, 2, 1, 4, 7, 6, 5, 8])
        );
        assert_eq!(
            convert_32bit_rows(&raw[..7], 0, 2, 2, ChannelOrder::Bgra),
            None
        );
    }

    #[test]
    fn thumbnail_channel_orders_and_nv12_match_the_picker() {
        let raw = vec![1, 2, 3, 4, 5, 6, 7, 8, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(
            convert_32bit_rows(&raw, 12, 2, 1, ChannelOrder::Bgra).unwrap(),
            vec![3, 2, 1, 4, 7, 6, 5, 8]
        );
        assert_eq!(
            convert_32bit_rows(&raw, 12, 2, 1, ChannelOrder::Argb).unwrap(),
            vec![2, 3, 4, 1, 6, 7, 8, 5]
        );
        assert_eq!(ycbcr_to_rgb(81, 90, 240, Nv12Range::Video), (254, 0, 0));
        let y_plane = vec![16, 235, 0xaa, 0xaa, 235, 16, 0xaa, 0xaa];
        let uv_plane = vec![128, 128, 0xaa, 0xaa];
        let out = convert_nv12_planes(&y_plane, 4, &uv_plane, 4, 2, 2, Nv12Range::Video).unwrap();
        assert_eq!(&out[0..8], &[0, 0, 0, 255, 254, 254, 254, 255]);
        assert!(convert_nv12_planes(&[16], 4, &uv_plane, 4, 2, 1, Nv12Range::Video).is_none());
    }

    #[test]
    fn convert_nv12_planes_handles_odd_width_and_rejects_overflow() {
        let y_plane = vec![16, 128, 235, 0xaa, 235, 128, 16, 0xaa];
        let uv_plane = vec![128, 128, 90, 240];
        let out = convert_nv12_planes(&y_plane, 4, &uv_plane, 4, 3, 2, Nv12Range::Video).unwrap();
        assert_eq!(out.len(), 3 * 2 * 4);
        assert_eq!(&out[0..4], &[0, 0, 0, 255]);
        let (r, g, b) = ycbcr_to_rgb(235, 90, 240, Nv12Range::Video);
        assert_eq!(&out[8..12], &[r, g, b, 255]);
        assert!(
            convert_nv12_planes(&y_plane, 4, &uv_plane, 4, usize::MAX, 2, Nv12Range::Video)
                .is_none()
        );
    }

    #[test]
    fn unpad_rows_rejects_short_buffers_and_overflow() {
        let data = vec![1, 2, 3, 4, 0, 0, 5, 6, 7, 8];
        assert_eq!(
            unpad_rows(&data, 4, 6, 2),
            Some(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );
        assert!(unpad_rows(&data, 4, 6, 3).is_none());
        assert!(unpad_rows(&data, 8, 4, 1).is_none());
        assert!(unpad_rows(&data, usize::MAX, usize::MAX, 2).is_none());
    }
}
