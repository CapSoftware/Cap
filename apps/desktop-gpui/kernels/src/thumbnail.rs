use image::{DynamicImage, GenericImageView, RgbaImage};
use std::borrow::Cow;

const PRESCALE_HEADROOM: u32 = 4;
const MAX_PRESCALE_FACTOR: u32 = u8::MAX as u32;

pub fn fit_centered(image: &RgbaImage, target_width: u32, target_height: u32) -> RgbaImage {
    let width = image.width();
    let height = image.height();

    if width == target_width && height == target_height {
        return image.clone();
    }

    if width == 0 || height == 0 {
        return RgbaImage::from_pixel(target_width, target_height, image::Rgba([0, 0, 0, 0]));
    }

    let (scaled_width, scaled_height) = fitted_size(width, height, target_width, target_height);

    let resized = if (scaled_width, scaled_height) == image.dimensions() {
        Cow::Borrowed(image)
    } else {
        Cow::Owned(resize_lanczos3(
            image,
            scaled_width.max(1),
            scaled_height.max(1),
        ))
    };

    place_centered(&resized, target_width, target_height)
}

/// [`fit_centered`] for a full-resolution RGB or RGBA capture. A source more
/// than `2 * PRESCALE_HEADROOM` times the fitted size is box-averaged by a
/// whole factor first, leaving Lanczos3 at least `PRESCALE_HEADROOM` times the
/// fitted size to filter; anything smaller takes [`fit_centered`] unchanged.
pub fn fit_centered_capture(
    image: DynamicImage,
    target_width: u32,
    target_height: u32,
) -> RgbaImage {
    let (width, height) = (image.width(), image.height());
    let channels = match &image {
        DynamicImage::ImageRgb8(_) => 3,
        DynamicImage::ImageRgba8(_) => 4,
        _ => 0,
    };
    let factor =
        if channels == 0 || width == 0 || height == 0 || target_width == 0 || target_height == 0 {
            1
        } else {
            prescale_factor(width, height, target_width, target_height)
        };
    if factor < 2 {
        return fit_centered(&image.into_rgba8(), target_width, target_height);
    }

    let (scaled_width, scaled_height) = fitted_size(width, height, target_width, target_height);
    let reduced = match channels {
        3 => box_downscale::<3>(image.as_bytes(), width, height, factor),
        _ => box_downscale::<4>(image.as_bytes(), width, height, factor),
    };
    let resized = resize_lanczos3_at(
        &reduced,
        scaled_width,
        scaled_height,
        width as f32 / (factor * scaled_width) as f32,
        height as f32 / (factor * scaled_height) as f32,
    );
    place_centered(&resized, target_width, target_height)
}

fn prescale_factor(width: u32, height: u32, target_width: u32, target_height: u32) -> u32 {
    let (scaled_width, scaled_height) = fitted_size(width, height, target_width, target_height);
    (width / (scaled_width * PRESCALE_HEADROOM))
        .min(height / (scaled_height * PRESCALE_HEADROOM))
        .min(MAX_PRESCALE_FACTOR)
}

fn fitted_size(width: u32, height: u32, target_width: u32, target_height: u32) -> (u32, u32) {
    let scale = (target_width as f32 / width as f32)
        .min(target_height as f32 / height as f32)
        .max(f32::MIN_POSITIVE);

    let scaled_width = (width as f32 * scale)
        .round()
        .clamp(1.0, target_width as f32) as u32;
    let scaled_height = (height as f32 * scale)
        .round()
        .clamp(1.0, target_height as f32) as u32;
    (scaled_width, scaled_height)
}

fn place_centered(resized: &RgbaImage, target_width: u32, target_height: u32) -> RgbaImage {
    let (scaled_width, scaled_height) = resized.dimensions();
    let offset_x = (target_width - scaled_width) / 2;
    let offset_y = (target_height - scaled_height) / 2;

    let mut canvas = RgbaImage::from_pixel(target_width, target_height, image::Rgba([0, 0, 0, 0]));

    let target_stride = target_width as usize * 4;
    let row_bytes = scaled_width as usize * 4;
    let canvas_raw = canvas.as_mut();
    let resized_raw = resized.as_raw();

    if crate::screenshot::is_opaque(resized_raw) {
        for y in 0..scaled_height as usize {
            let canvas_start = (y + offset_y as usize) * target_stride + offset_x as usize * 4;
            let resized_start = y * row_bytes;
            canvas_raw[canvas_start..canvas_start + row_bytes]
                .copy_from_slice(&resized_raw[resized_start..resized_start + row_bytes]);
        }
    } else {
        image::imageops::overlay(&mut canvas, resized, offset_x as i64, offset_y as i64);
    }

    canvas
}

/// Average `factor` x `factor` blocks of packed `CHANNELS`-byte pixels into
/// RGBA, rounding to nearest. The last row and column of blocks average only
/// the pixels they cover, so no edge pixels are lost.
fn box_downscale<const CHANNELS: usize>(
    pixels: &[u8],
    width: u32,
    height: u32,
    factor: u32,
) -> RgbaImage {
    let (width, height, factor) = (width as usize, height as usize, factor as usize);
    let stride = width * CHANNELS;
    let reduced_width = width.div_ceil(factor);
    let reduced_height = height.div_ceil(factor);
    let mut reduced = RgbaImage::new(reduced_width as u32, reduced_height as u32);
    let mut columns = vec![0u16; stride];
    for (output, band) in reduced
        .chunks_exact_mut(reduced_width * 4)
        .zip(pixels[..stride * height].chunks(stride * factor))
    {
        columns.fill(0);
        accumulate_rows(&mut columns, band);
        let band_rows = band.len() / stride;
        let full = BlockDivisor::new((band_rows * factor) as u32);
        let last = BlockDivisor::new((band_rows * (width - (reduced_width - 1) * factor)) as u32);
        // Only the final column averages a short block, so it takes its own
        // divisor; splitting it out keeps that branch out of the pixel loop.
        let (body, tail) = output.split_at_mut((reduced_width - 1) * 4);
        for (index, pixel) in body.chunks_exact_mut(4).enumerate() {
            let block = &columns[index * factor * CHANNELS..(index + 1) * factor * CHANNELS];
            let sums = block_sums::<CHANNELS>(block);
            for (channel, sum) in pixel.iter_mut().zip(sums) {
                *channel = full.rounded(sum);
            }
            if CHANNELS == 3 {
                pixel[3] = u8::MAX;
            }
        }
        let sums = block_sums::<CHANNELS>(&columns[(reduced_width - 1) * factor * CHANNELS..]);
        for (channel, sum) in tail.iter_mut().zip(sums) {
            *channel = last.rounded(sum);
        }
        if CHANNELS == 3 {
            tail[3] = u8::MAX;
        }
    }
    reduced
}

fn block_sums<const CHANNELS: usize>(block: &[u16]) -> [u32; CHANNELS] {
    let mut sums = [0u32; CHANNELS];
    for source in block.chunks_exact(CHANNELS) {
        for (sum, &value) in sums.iter_mut().zip(source) {
            *sum += u32::from(value);
        }
    }
    sums
}

/// `(sum + count / 2) / count` by a reciprocal multiply. Exact while
/// `256 * count^2 < 2^40`, which `MAX_PRESCALE_FACTOR` keeps.
struct BlockDivisor {
    half: u32,
    multiplier: u64,
}

impl BlockDivisor {
    fn new(count: u32) -> Self {
        Self {
            half: count / 2,
            multiplier: (1u64 << 40) / u64::from(count) + 1,
        }
    }

    fn rounded(&self, sum: u32) -> u8 {
        ((u64::from(sum + self.half) * self.multiplier) >> 40) as u8
    }
}

fn accumulate_rows(columns: &mut [u16], band: &[u8]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if is_x86_feature_detected!("avx2") {
        unsafe { accumulate_rows_avx2(columns, band) };
        return;
    }
    accumulate_rows_portable(columns, band);
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
fn accumulate_rows_avx2(columns: &mut [u16], band: &[u8]) {
    accumulate_rows_portable(columns, band);
}

#[inline(always)]
fn accumulate_rows_portable(columns: &mut [u16], band: &[u8]) {
    for row in band.chunks_exact(columns.len()) {
        for (sum, &value) in columns.iter_mut().zip(row) {
            *sum += u16::from(value);
        }
    }
}

// Same weights and per-pixel f32 accumulation order as
// `image::imageops::resize(.., FilterType::Lanczos3)`, so the output is
// byte-identical; only the loop order changes, so whole blocks of a row stay in
// registers and vectorize instead of one generic `get_pixel` per tap.
// Kept out of line so inlining it doesn't slow `fit_centered`'s no-resize paths.
#[inline(never)]
pub fn resize_lanczos3(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if width == 0 || height == 0 || image.width() == 0 || image.height() == 0 {
        return image.buffer_with_dimensions(width, height);
    }
    if image.dimensions() == (width, height) {
        return image.clone();
    }
    resize_lanczos3_at(
        image,
        width,
        height,
        image.width() as f32 / width as f32,
        image.height() as f32 / height as f32,
    )
}

fn resize_lanczos3_at(
    image: &RgbaImage,
    width: u32,
    height: u32,
    ratio_x: f32,
    ratio_y: f32,
) -> RgbaImage {
    let source_row = image.width() as usize * 4;
    let output_row = width as usize * 4;
    let rows = lanczos3_taps_at(image.height(), height, ratio_y);
    let columns = lanczos3_taps_at(image.width(), width, ratio_x);
    let mut resized = image.buffer_with_dimensions(width, height);
    let height = height as usize;
    let pixels = image.as_raw();

    let strip_rows = HORIZONTAL_ROWS.min(height);
    let mut strip = vec![0f32; source_row * strip_rows];
    let mut outputs = resized.chunks_exact_mut(output_row * HORIZONTAL_ROWS);
    let mut y = 0usize;
    for out_chunk in outputs.by_ref() {
        vertical_pass(
            &mut strip,
            pixels,
            &rows.spans[y..y + HORIZONTAL_ROWS],
            &rows.weights,
            source_row,
        );
        horizontal_pass::<HORIZONTAL_ROWS>(out_chunk, &strip, &columns);
        y += HORIZONTAL_ROWS;
    }
    let rem_rows = height - y;
    if rem_rows > 0 {
        let rem_strip = &mut strip[..rem_rows * source_row];
        vertical_pass(
            rem_strip,
            pixels,
            &rows.spans[y..height],
            &rows.weights,
            source_row,
        );
        for (out_row, in_row) in outputs
            .into_remainder()
            .chunks_exact_mut(output_row)
            .zip(rem_strip.chunks_exact(source_row))
        {
            horizontal_pass::<1>(out_row, in_row, &columns);
        }
    }
    resized
}

fn horizontal_pass<const ROWS: usize>(output: &mut [u8], input: &[f32], columns: &TapPlan) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        if ROWS == 8 {
            unsafe { horizontal_pass_avx2_8(output, input, columns) };
            return;
        }
        if ROWS == 1 {
            unsafe { horizontal_pass_avx2_1(output, input, columns) };
            return;
        }
    }
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("neon") {
        if ROWS == 8 {
            unsafe { horizontal_pass_neon_8(output, input, columns) };
            return;
        }
        if ROWS == 1 {
            unsafe { horizontal_pass_neon_1(output, input, columns) };
            return;
        }
    }
    horizontal_pass_portable::<ROWS>(output, input, columns);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn horizontal_pass_avx2_8(output: &mut [u8], input: &[f32], columns: &TapPlan) {
    use std::arch::x86_64::*;

    let output_row = output.len() / 8;
    let source_row = input.len() / 8;
    let source_pixels = source_row / 4;
    let out_cols = columns.spans.len();
    assert!(output_row >= out_cols * 4);
    assert!(input.len() >= source_row * 8);

    let in_base = input.as_ptr();
    let out_base = output.as_mut_ptr();
    let weights_base = columns.weights.as_ptr();
    let zero = _mm256_setzero_ps();
    let max255 = _mm256_set1_ps(255.0);
    let two = _mm256_set1_ps(2.0);
    let one = _mm256_set1_epi32(1);

    let mut column = 0usize;
    while column < out_cols {
        let span = unsafe { *columns.spans.get_unchecked(column) };
        assert!(span.start + span.len <= source_pixels);
        assert!(span.offset + span.len <= columns.weights.len());

        let mut acc01 = zero;
        let mut acc23 = zero;
        let mut acc45 = zero;
        let mut acc67 = zero;

        let base_off = span.start * 4;
        let r0 = unsafe { in_base.add(base_off) };
        let r1 = unsafe { in_base.add(source_row + base_off) };
        let r2 = unsafe { in_base.add(source_row * 2 + base_off) };
        let r3 = unsafe { in_base.add(source_row * 3 + base_off) };
        let r4 = unsafe { in_base.add(source_row * 4 + base_off) };
        let r5 = unsafe { in_base.add(source_row * 5 + base_off) };
        let r6 = unsafe { in_base.add(source_row * 6 + base_off) };
        let r7 = unsafe { in_base.add(source_row * 7 + base_off) };
        let w_ptr = unsafe { weights_base.add(span.offset) };

        let mut tap = 0usize;
        while tap < span.len {
            unsafe {
                let w = _mm256_set1_ps(*w_ptr.add(tap));
                let off = tap * 4;
                let p01 = _mm256_set_m128(_mm_loadu_ps(r1.add(off)), _mm_loadu_ps(r0.add(off)));
                let p23 = _mm256_set_m128(_mm_loadu_ps(r3.add(off)), _mm_loadu_ps(r2.add(off)));
                let p45 = _mm256_set_m128(_mm_loadu_ps(r5.add(off)), _mm_loadu_ps(r4.add(off)));
                let p67 = _mm256_set_m128(_mm_loadu_ps(r7.add(off)), _mm_loadu_ps(r6.add(off)));
                acc01 = _mm256_add_ps(acc01, _mm256_mul_ps(p01, w));
                acc23 = _mm256_add_ps(acc23, _mm256_mul_ps(p23, w));
                acc45 = _mm256_add_ps(acc45, _mm256_mul_ps(p45, w));
                acc67 = _mm256_add_ps(acc67, _mm256_mul_ps(p67, w));
            }
            tap += 1;
        }

        let col_off = column * 4;
        for (pair, acc) in [(0usize, acc01), (2, acc23), (4, acc45), (6, acc67)] {
            let clamped = _mm256_min_ps(_mm256_max_ps(acc, zero), max255);
            let half_steps = _mm256_cvttps_epi32(_mm256_mul_ps(clamped, two));
            let quantized = _mm256_srli_epi32(_mm256_add_epi32(half_steps, one), 1);
            let packed16 = _mm256_packus_epi32(quantized, quantized);
            let packed8 = _mm256_packus_epi16(packed16, packed16);
            let lo = _mm_cvtsi128_si32(_mm256_castsi256_si128(packed8)) as u32;
            let hi = _mm_cvtsi128_si32(_mm256_extracti128_si256(packed8, 1)) as u32;
            unsafe {
                out_base
                    .add(pair * output_row + col_off)
                    .cast::<u32>()
                    .write_unaligned(lo);
                out_base
                    .add((pair + 1) * output_row + col_off)
                    .cast::<u32>()
                    .write_unaligned(hi);
            }
        }
        column += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn horizontal_pass_avx2_1(output: &mut [u8], input: &[f32], columns: &TapPlan) {
    use std::arch::x86_64::*;

    let source_pixels = input.len() / 4;
    let out_cols = columns.spans.len();
    assert!(output.len() >= out_cols * 4);

    let in_base = input.as_ptr();
    let out_base = output.as_mut_ptr();
    let weights_base = columns.weights.as_ptr();
    let zero = _mm_setzero_ps();
    let max255 = _mm_set1_ps(255.0);
    let two = _mm_set1_ps(2.0);
    let one = _mm_set1_epi32(1);

    let mut column = 0usize;
    while column < out_cols {
        let span = unsafe { *columns.spans.get_unchecked(column) };
        assert!(span.start + span.len <= source_pixels);
        assert!(span.offset + span.len <= columns.weights.len());

        let mut acc = zero;
        let row_ptr = unsafe { in_base.add(span.start * 4) };
        let w_ptr = unsafe { weights_base.add(span.offset) };
        let mut tap = 0usize;
        while tap < span.len {
            unsafe {
                let w = _mm_set1_ps(*w_ptr.add(tap));
                let p = _mm_loadu_ps(row_ptr.add(tap * 4));
                acc = _mm_add_ps(acc, _mm_mul_ps(p, w));
            }
            tap += 1;
        }
        let clamped = _mm_min_ps(_mm_max_ps(acc, zero), max255);
        let half_steps = _mm_cvttps_epi32(_mm_mul_ps(clamped, two));
        let quantized = _mm_srli_epi32(_mm_add_epi32(half_steps, one), 1);
        let packed16 = _mm_packus_epi32(quantized, quantized);
        let packed8 = _mm_packus_epi16(packed16, packed16);
        let px = _mm_cvtsi128_si32(packed8) as u32;
        unsafe {
            out_base.add(column * 4).cast::<u32>().write_unaligned(px);
        }
        column += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn horizontal_pass_neon_8(output: &mut [u8], input: &[f32], columns: &TapPlan) {
    use std::arch::aarch64::{
        vaddq_f32, vcombine_u16, vcvtaq_u32_f32, vdupq_n_f32, vget_lane_u32, vld1q_f32, vmaxq_f32,
        vminq_f32, vmulq_f32, vqmovn_u16, vqmovn_u32, vreinterpret_u32_u8,
    };

    let output_row = output.len() / 8;
    let source_row = input.len() / 8;
    let source_pixels = source_row / 4;
    let out_cols = columns.spans.len();
    assert!(output_row >= out_cols * 4);
    assert!(input.len() >= source_row * 8);

    let in_base = input.as_ptr();
    let out_base = output.as_mut_ptr();
    let weights_base = columns.weights.as_ptr();
    let zero = vdupq_n_f32(0.0);
    let max255 = vdupq_n_f32(255.0);

    for column in 0..out_cols {
        let span = unsafe { *columns.spans.get_unchecked(column) };
        assert!(span.start + span.len <= source_pixels);
        assert!(span.offset + span.len <= columns.weights.len());

        let base_off = span.start * 4;
        let r0 = unsafe { in_base.add(base_off) };
        let r1 = unsafe { in_base.add(source_row + base_off) };
        let r2 = unsafe { in_base.add(source_row * 2 + base_off) };
        let r3 = unsafe { in_base.add(source_row * 3 + base_off) };
        let r4 = unsafe { in_base.add(source_row * 4 + base_off) };
        let r5 = unsafe { in_base.add(source_row * 5 + base_off) };
        let r6 = unsafe { in_base.add(source_row * 6 + base_off) };
        let r7 = unsafe { in_base.add(source_row * 7 + base_off) };
        let w_ptr = unsafe { weights_base.add(span.offset) };

        let mut a0 = zero;
        let mut a1 = zero;
        let mut a2 = zero;
        let mut a3 = zero;
        let mut a4 = zero;
        let mut a5 = zero;
        let mut a6 = zero;
        let mut a7 = zero;

        for tap in 0..span.len {
            let w = vdupq_n_f32(unsafe { *w_ptr.add(tap) });
            let off = tap * 4;
            a0 = vaddq_f32(a0, vmulq_f32(unsafe { vld1q_f32(r0.add(off)) }, w));
            a1 = vaddq_f32(a1, vmulq_f32(unsafe { vld1q_f32(r1.add(off)) }, w));
            a2 = vaddq_f32(a2, vmulq_f32(unsafe { vld1q_f32(r2.add(off)) }, w));
            a3 = vaddq_f32(a3, vmulq_f32(unsafe { vld1q_f32(r3.add(off)) }, w));
            a4 = vaddq_f32(a4, vmulq_f32(unsafe { vld1q_f32(r4.add(off)) }, w));
            a5 = vaddq_f32(a5, vmulq_f32(unsafe { vld1q_f32(r5.add(off)) }, w));
            a6 = vaddq_f32(a6, vmulq_f32(unsafe { vld1q_f32(r6.add(off)) }, w));
            a7 = vaddq_f32(a7, vmulq_f32(unsafe { vld1q_f32(r7.add(off)) }, w));
        }

        let col_off = column * 4;
        for (row, acc) in [a0, a1, a2, a3, a4, a5, a6, a7].into_iter().enumerate() {
            let clamped = vminq_f32(vmaxq_f32(acc, zero), max255);
            let q32 = vcvtaq_u32_f32(clamped);
            let q16 = vqmovn_u32(q32);
            let q8 = vqmovn_u16(vcombine_u16(q16, q16));
            let px = vget_lane_u32::<0>(vreinterpret_u32_u8(q8));
            unsafe {
                out_base
                    .add(row * output_row + col_off)
                    .cast::<u32>()
                    .write_unaligned(px);
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn horizontal_pass_neon_1(output: &mut [u8], input: &[f32], columns: &TapPlan) {
    use std::arch::aarch64::{
        vaddq_f32, vcombine_u16, vcvtaq_u32_f32, vdupq_n_f32, vget_lane_u32, vld1q_f32, vmaxq_f32,
        vminq_f32, vmulq_f32, vqmovn_u16, vqmovn_u32, vreinterpret_u32_u8,
    };

    let source_pixels = input.len() / 4;
    let out_cols = columns.spans.len();
    assert!(output.len() >= out_cols * 4);

    let in_base = input.as_ptr();
    let out_base = output.as_mut_ptr();
    let weights_base = columns.weights.as_ptr();
    let zero = vdupq_n_f32(0.0);
    let max255 = vdupq_n_f32(255.0);

    for column in 0..out_cols {
        let span = unsafe { *columns.spans.get_unchecked(column) };
        assert!(span.start + span.len <= source_pixels);
        assert!(span.offset + span.len <= columns.weights.len());

        let mut acc = zero;
        let row_ptr = unsafe { in_base.add(span.start * 4) };
        let w_ptr = unsafe { weights_base.add(span.offset) };
        for tap in 0..span.len {
            let w = vdupq_n_f32(unsafe { *w_ptr.add(tap) });
            let p = unsafe { vld1q_f32(row_ptr.add(tap * 4)) };
            acc = vaddq_f32(acc, vmulq_f32(p, w));
        }
        let clamped = vminq_f32(vmaxq_f32(acc, zero), max255);
        let q32 = vcvtaq_u32_f32(clamped);
        let q16 = vqmovn_u32(q32);
        let q8 = vqmovn_u16(vcombine_u16(q16, q16));
        let px = vget_lane_u32::<0>(vreinterpret_u32_u8(q8));
        unsafe {
            out_base.add(column * 4).cast::<u32>().write_unaligned(px);
        }
    }
}

#[inline(always)]
fn horizontal_pass_portable<const ROWS: usize>(
    output: &mut [u8],
    input: &[f32],
    columns: &TapPlan,
) {
    let output_row = output.len() / ROWS;
    let source_row = input.len() / ROWS;
    let rows: [&[[f32; 4]]; ROWS] =
        std::array::from_fn(|row| input[row * source_row..][..source_row].as_chunks().0);
    for (column, span) in columns.spans.iter().enumerate() {
        let weights = columns.weights(span);
        let windows = rows.map(|row| &row[span.start..span.start + span.len]);
        let mut sums = [[0f32; 4]; ROWS];
        for (index, &weight) in weights.iter().enumerate() {
            for (sum, window) in sums.iter_mut().zip(&windows) {
                for (channel, &value) in sum.iter_mut().zip(&window[index]) {
                    *channel += value * weight;
                }
            }
        }
        for (row, sum) in sums.iter().enumerate() {
            let pixel = &mut output[row * output_row + column * 4..][..4];
            for (channel, &value) in pixel.iter_mut().zip(sum) {
                *channel = value.clamp(0.0, 255.0).round() as u8;
            }
        }
    }
}

const HORIZONTAL_ROWS: usize = 8;

fn vertical_pass(
    vertical: &mut [f32],
    pixels: &[u8],
    spans: &[TapSpan],
    weights: &[f32],
    source_row: usize,
) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if is_x86_feature_detected!("avx2") {
        unsafe { vertical_pass_avx2(vertical, pixels, spans, weights, source_row) };
        return;
    }
    vertical_pass_portable(vertical, pixels, spans, weights, source_row);
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
fn vertical_pass_avx2(
    vertical: &mut [f32],
    pixels: &[u8],
    spans: &[TapSpan],
    weights: &[f32],
    source_row: usize,
) {
    vertical_pass_portable(vertical, pixels, spans, weights, source_row);
}

#[inline(always)]
fn vertical_pass_portable(
    vertical: &mut [f32],
    pixels: &[u8],
    spans: &[TapSpan],
    weights: &[f32],
    source_row: usize,
) {
    for (row, span) in vertical.chunks_exact_mut(source_row).zip(spans) {
        let tap_weights = &weights[span.offset..span.offset + span.len];
        let mut blocks = row.chunks_exact_mut(VERTICAL_BLOCK);
        for (block_index, block) in blocks.by_ref().enumerate() {
            let offset = block_index * VERTICAL_BLOCK;
            let mut sums = [0f32; VERTICAL_BLOCK];
            for (index, &weight) in tap_weights.iter().enumerate() {
                let start = (span.start + index) * source_row + offset;
                let values: &[u8; VERTICAL_BLOCK] =
                    pixels[start..start + VERTICAL_BLOCK].try_into().unwrap();
                for (sum, &value) in sums.iter_mut().zip(values) {
                    *sum += f32::from(value) * weight;
                }
            }
            block.copy_from_slice(&sums);
        }
        let remainder = blocks.into_remainder();
        if !remainder.is_empty() {
            remainder.fill(0.0);
            let offset = source_row - remainder.len();
            for (index, &weight) in tap_weights.iter().enumerate() {
                let start = (span.start + index) * source_row + offset;
                for (sum, &value) in remainder.iter_mut().zip(&pixels[start..]) {
                    *sum += f32::from(value) * weight;
                }
            }
        }
    }
}

const VERTICAL_BLOCK: usize = 32;

#[derive(Clone, Copy)]
struct TapSpan {
    start: usize,
    offset: usize,
    len: usize,
}

struct TapPlan {
    spans: Vec<TapSpan>,
    weights: Vec<f32>,
}

impl TapPlan {
    fn weights(&self, span: &TapSpan) -> &[f32] {
        &self.weights[span.offset..span.offset + span.len]
    }
}

#[cfg(test)]
fn lanczos3_taps(source: u32, target: u32) -> TapPlan {
    lanczos3_taps_at(source, target, source as f32 / target as f32)
}

fn lanczos3_taps_at(source: u32, target: u32, ratio: f32) -> TapPlan {
    let scale = if ratio < 1.0 { 1.0 } else { ratio };
    let support = 3.0 * scale;
    let estimated_taps = (2.0 * support).ceil() as usize + 2;
    let mut spans = Vec::with_capacity(target as usize);
    let mut weights = Vec::with_capacity((target as usize).saturating_mul(estimated_taps));
    for index in 0..target {
        let center = (index as f32 + 0.5) * ratio;
        let start = ((center - support).floor() as i64).clamp(0, i64::from(source) - 1);
        let end = ((center + support).ceil() as i64).clamp(start + 1, i64::from(source));
        let center = center - 0.5;
        let offset = weights.len();
        let mut total = 0.0f32;
        for tap in start..end {
            let weight = lanczos3((tap as f32 - center) / scale);
            weights.push(weight);
            total += weight;
        }
        let slice = &mut weights[offset..];
        for weight in slice.iter_mut() {
            *weight /= total;
        }
        spans.push(TapSpan {
            start: start as usize,
            offset,
            len: (end - start) as usize,
        });
    }
    TapPlan { spans, weights }
}

fn lanczos3(x: f32) -> f32 {
    fn sinc(t: f32) -> f32 {
        let a = t * std::f32::consts::PI;
        if t == 0.0 { 1.0 } else { a.sin() / a }
    }

    if x.abs() < 3.0 {
        sinc(x) * sinc(x / 3.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit_centered_with_unconditional_resize(
        image: &RgbaImage,
        target_width: u32,
        target_height: u32,
    ) -> RgbaImage {
        let width = image.width();
        let height = image.height();
        if width == target_width && height == target_height {
            return image.clone();
        }
        if width == 0 || height == 0 {
            return RgbaImage::from_pixel(target_width, target_height, image::Rgba([0, 0, 0, 0]));
        }
        let scale = (target_width as f32 / width as f32)
            .min(target_height as f32 / height as f32)
            .max(f32::MIN_POSITIVE);
        let scaled_width = (width as f32 * scale)
            .round()
            .clamp(1.0, target_width as f32) as u32;
        let scaled_height = (height as f32 * scale)
            .round()
            .clamp(1.0, target_height as f32) as u32;
        let resized = image::imageops::resize(
            image,
            scaled_width.max(1),
            scaled_height.max(1),
            image::imageops::FilterType::Lanczos3,
        );
        let mut canvas =
            RgbaImage::from_pixel(target_width, target_height, image::Rgba([0, 0, 0, 0]));
        image::imageops::overlay(
            &mut canvas,
            &resized,
            i64::from((target_width - scaled_width) / 2),
            i64::from((target_height - scaled_height) / 2),
        );
        canvas
    }

    fn source(width: u32, height: u32, alpha: Option<u8>) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                (x * 17 + y * 31) as u8,
                (x * 43 + y * 7) as u8,
                211,
                alpha.unwrap_or((x + y * width) as u8),
            ])
        })
    }

    fn assert_matches_reference(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
        let unchanged = image.clone();
        let expected = fit_centered_with_unconditional_resize(image, width, height);
        let actual = fit_centered(image, width, height);
        assert_eq!(actual.dimensions(), (width, height));
        assert!(
            actual == expected,
            "RGBA output changed for {:?} into {width}x{height}",
            image.dimensions()
        );
        assert_eq!(image, &unchanged);
        actual
    }

    #[test]
    fn fitted_sources_keep_exact_centering_and_transparent_padding() {
        for (width, height, target_width, target_height) in [
            (218, 180, 320, 180),
            (320, 134, 320, 180),
            (180, 180, 320, 180),
            (320, 175, 320, 180),
            (1, 1, 3, 1),
            (2, 1, 5, 1),
            (1, 2, 1, 5),
            (3, 2, 3, 3),
        ] {
            for alpha in [Some(255), None, Some(0)] {
                let source = source(width, height, alpha);
                let actual = assert_matches_reference(&source, target_width, target_height);
                let left = (target_width - width) / 2;
                let top = (target_height - height) / 2;
                for (x, y, pixel) in actual.enumerate_pixels() {
                    if x < left || y < top || x >= left + width || y >= top + height {
                        assert_eq!(*pixel, image::Rgba([0, 0, 0, 0]));
                    } else if alpha == Some(255) {
                        assert_eq!(pixel, source.get_pixel(x - left, y - top));
                    }
                }
                if alpha == Some(0) {
                    assert!(actual.as_raw().iter().all(|value| *value == 0));
                }
            }
        }
    }

    #[test]
    fn resized_sources_match_lanczos_reference() {
        for (width, height, target_width, target_height) in [
            (53, 31, 320, 180),
            (640, 360, 320, 180),
            (641, 361, 320, 180),
            (7, 9, 16, 16),
            (17, 9, 8, 8),
            (1, 7, 4, 4),
            (7, 1, 4, 4),
            (1, 1, 3, 5),
            (2, 3, 1, 1),
        ] {
            for alpha in [Some(255), None, Some(0)] {
                assert_matches_reference(
                    &source(width, height, alpha),
                    target_width,
                    target_height,
                );
            }
        }
    }

    #[test]
    fn exact_size_preserves_hidden_rgb_and_source_pixels() {
        for alpha in [Some(255), None, Some(0)] {
            let source = source(320, 180, alpha);
            let actual = assert_matches_reference(&source, 320, 180);
            assert_eq!(actual, source);
        }
    }

    #[test]
    fn empty_sources_produce_transparent_canvas() {
        for (width, height) in [(0, 0), (0, 7), (9, 0)] {
            let source = RgbaImage::new(width, height);
            for (target_width, target_height) in [(320, 180), (1, 1), (0, 5), (7, 0), (0, 0)] {
                let actual = assert_matches_reference(&source, target_width, target_height);
                assert!(actual.as_raw().iter().all(|value| *value == 0));
            }
        }
    }

    fn noise(width: u32, height: u32) -> RgbaImage {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ u64::from(width * 31 + height);
        RgbaImage::from_fn(width, height, |_, _| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            image::Rgba((state >> 32).to_le_bytes()[..4].try_into().unwrap())
        })
    }

    #[test]
    fn lanczos3_matches_image_resize_byte_for_byte() {
        for (width, height, target_width, target_height) in [
            (3840, 2160, 320, 180),
            (2560, 1600, 288, 180),
            (1920, 1080, 320, 180),
            (1366, 768, 320, 180),
            (777, 1333, 104, 180),
            (1920, 1080, 319, 179),
            (2560, 1440, 320, 13),
            (321, 181, 320, 180),
            (320, 400, 320, 180),
            (100, 60, 320, 180),
            (1, 999, 1, 180),
            (999, 1, 320, 1),
            (1920, 1080, 1280, 720),
            (1920, 1080, 961, 541),
        ] {
            let source = noise(width, height);
            let expected = image::imageops::resize(
                &source,
                target_width,
                target_height,
                image::imageops::FilterType::Lanczos3,
            );
            assert!(
                resize_lanczos3(&source, target_width, target_height) == expected,
                "{width}x{height} into {target_width}x{target_height}"
            );
        }
    }

    fn rgb(image: &RgbaImage) -> DynamicImage {
        DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(image.clone()).into_rgb8())
    }

    fn opaque_noise(width: u32, height: u32) -> RgbaImage {
        let mut image = noise(width, height);
        for pixel in image.pixels_mut() {
            pixel[3] = 255;
        }
        image
    }

    fn interface(width: u32, height: u32) -> RgbaImage {
        let mut image = RgbaImage::from_pixel(width, height, image::Rgba([236, 236, 236, 255]));
        for x in (0..width).step_by(97) {
            for y in 0..height {
                image.put_pixel(x, y, image::Rgba([40, 40, 40, 255]));
            }
        }
        for top in (0..height.saturating_sub(12)).step_by(23) {
            let left = (top * 7) % (width / 2);
            for y in top..top + 12 {
                for x in left..(left + width / 3).min(width) {
                    image.put_pixel(x, y, image::Rgba([30, 90, 200, 255]));
                }
            }
        }
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        for _ in 0..4000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let x = (state >> 33) as u32 % (width - 8);
            let y = (state >> 13) as u32 % (height - 14);
            for dy in 0..12 {
                image.put_pixel(x, y + dy, image::Rgba([20, 20, 20, 255]));
            }
            for dx in 0..6 {
                image.put_pixel(x + dx, y, image::Rgba([20, 20, 20, 255]));
            }
        }
        image
    }

    fn checker(width: u32, height: u32, period: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let value = if (x / period + y / period) % 2 == 0 {
                0
            } else {
                255
            };
            image::Rgba([value, value, value, 255])
        })
    }

    fn gradient(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                ((x + y) * 255 / (width + height)) as u8,
                255,
            ])
        })
    }

    fn psnr(reference: &RgbaImage, actual: &RgbaImage) -> f64 {
        let squared: f64 = reference
            .as_raw()
            .iter()
            .zip(actual.as_raw())
            .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum();
        let mse = squared / reference.as_raw().len() as f64;
        if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        }
    }

    fn ssim(reference: &RgbaImage, actual: &RgbaImage) -> (f64, f64) {
        let luma = |image: &RgbaImage| -> Vec<f64> {
            image
                .pixels()
                .map(|p| (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0)
                .collect()
        };
        let (a, b) = (luma(reference), luma(actual));
        let (width, height) = (reference.width() as usize, reference.height() as usize);
        let (c1, c2) = ((0.01 * 255.0f64).powi(2), (0.03 * 255.0f64).powi(2));
        let (mut total, mut count, mut worst) = (0.0, 0, f64::INFINITY);
        for top in (0..=height - 8).step_by(4) {
            for left in (0..=width - 8).step_by(4) {
                let window = |values: &[f64]| -> Vec<f64> {
                    (top..top + 8)
                        .flat_map(|y| (left..left + 8).map(move |x| y * width + x))
                        .map(|index| values[index])
                        .collect()
                };
                let (wa, wb) = (window(&a), window(&b));
                let mean = |w: &[f64]| w.iter().sum::<f64>() / 64.0;
                let (ma, mb) = (mean(&wa), mean(&wb));
                let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
                for (x, y) in wa.iter().zip(&wb) {
                    va += (x - ma).powi(2) / 64.0;
                    vb += (y - mb).powi(2) / 64.0;
                    cov += (x - ma) * (y - mb) / 64.0;
                }
                let value = ((2.0 * ma * mb + c1) * (2.0 * cov + c2))
                    / ((ma * ma + mb * mb + c1) * (va + vb + c2));
                total += value;
                count += 1;
                worst = worst.min(value);
            }
        }
        (total / f64::from(count), worst)
    }

    #[test]
    fn box_downscale_averages_blocks_and_keeps_partial_edges() {
        let pixels: Vec<u8> = (0..5 * 3 * 3).map(|value| value as u8 * 5).collect();
        let reduced = box_downscale::<3>(&pixels, 5, 3, 2);
        assert_eq!(reduced.dimensions(), (3, 2));
        let expected = |x: u32, y: u32| -> [u8; 4] {
            let mut rgba = [0u8, 0, 0, 255];
            for (channel, value) in rgba.iter_mut().take(3).enumerate() {
                let mut sum = 0u32;
                let mut count = 0u32;
                for sy in y * 2..(y * 2 + 2).min(3) {
                    for sx in x * 2..(x * 2 + 2).min(5) {
                        sum += u32::from(pixels[((sy * 5 + sx) * 3) as usize + channel]);
                        count += 1;
                    }
                }
                *value = ((sum + count / 2) / count) as u8;
            }
            rgba
        };
        for (x, y, pixel) in reduced.enumerate_pixels() {
            assert_eq!(pixel.0, expected(x, y), "{x},{y}");
        }

        let rgba = noise(7, 5);
        let reduced = box_downscale::<4>(rgba.as_raw(), 7, 5, 3);
        assert_eq!(reduced.dimensions(), (3, 2));
        let corner = rgba.get_pixel(6, 3).0;
        let below = rgba.get_pixel(6, 4).0;
        for channel in 0..4 {
            let sum = u32::from(corner[channel]) + u32::from(below[channel]);
            assert_eq!(u32::from(reduced.get_pixel(2, 1)[channel]), (sum + 1) / 2);
        }
    }

    #[test]
    fn block_divisor_rounds_like_integer_division() {
        let check = |count: u32, sum: u32| {
            assert_eq!(
                u32::from(BlockDivisor::new(count).rounded(sum)),
                (sum + count / 2) / count,
                "{sum} / {count}"
            );
        };
        for count in 1..=64 {
            for sum in 0..=255 * count {
                check(count, sum);
            }
        }
        let max = MAX_PRESCALE_FACTOR * MAX_PRESCALE_FACTOR;
        for count in (65..=max).step_by(97).chain([max - 1, max]) {
            for quotient in [0, 1, 127, 128, 254, 255] {
                for offset in [0, 1, count / 2 - 1, count / 2, count / 2 + 1, count - 1] {
                    let sum = quotient * count + offset;
                    if sum <= 255 * count {
                        check(count, sum);
                    }
                }
            }
        }
    }

    #[test]
    fn box_downscale_does_not_overflow_at_the_largest_factor() {
        let side = MAX_PRESCALE_FACTOR;
        for value in [255u8, 254, 1] {
            let pixels = vec![value; (side * side * 3) as usize];
            let reduced = box_downscale::<3>(&pixels, side, side, side);
            assert_eq!(reduced.get_pixel(0, 0).0, [value, value, value, 255]);
        }
        assert_eq!(
            prescale_factor(400_000, 225_000, 320, 180),
            MAX_PRESCALE_FACTOR
        );
    }

    #[test]
    fn capture_fit_is_exact_below_the_prescale_threshold() {
        for (width, height) in [
            (1920, 1080),
            (1366, 768),
            (2001, 1201),
            (2559, 1439),
            (640, 360),
            (320, 180),
            (160, 90),
            (1, 1),
            (0, 0),
        ] {
            let source = noise(width, height);
            let expected = fit_centered(&source, 320, 180);
            assert!(
                fit_centered_capture(DynamicImage::ImageRgba8(source.clone()), 320, 180)
                    == expected,
                "rgba {width}x{height}"
            );
            let opaque = rgb(&source);
            let expected = fit_centered(&opaque.to_rgba8(), 320, 180);
            assert!(
                fit_centered_capture(opaque, 320, 180) == expected,
                "rgb {width}x{height}"
            );
        }
    }

    #[test]
    fn capture_fit_stays_within_tight_bounds_of_the_exact_fit() {
        for (width, height) in [
            (3840, 2160),
            (2560, 1440),
            (2561, 1441),
            (3440, 1440),
            (5120, 2880),
            (1440, 2560),
        ] {
            assert!(prescale_factor(width, height, 320, 180) >= 2);
            let sources: [(&str, RgbaImage); 9] = [
                ("noise", opaque_noise(width, height)),
                ("noise-alpha", noise(width, height)),
                ("interface", interface(width, height)),
                ("gradient", gradient(width, height)),
                ("checker-2", checker(width, height, 2)),
                ("checker-3", checker(width, height, 3)),
                ("checker-5", checker(width, height, 5)),
                ("checker-7", checker(width, height, 7)),
                ("checker-1", checker(width, height, 1)),
            ];
            for (name, source) in sources {
                let expected = fit_centered(&source, 320, 180);
                let input = if source.pixels().all(|pixel| pixel[3] == 255) {
                    rgb(&source)
                } else {
                    DynamicImage::ImageRgba8(source)
                };
                let actual = fit_centered_capture(input, 320, 180);
                assert_eq!(actual.dimensions(), expected.dimensions());
                for (a, b) in actual.pixels().zip(expected.pixels()) {
                    assert_eq!(a[3] == 0, b[3] == 0, "{name} {width}x{height} padding");
                }
                let psnr = psnr(&expected, &actual);
                let (ssim_mean, ssim_min) = ssim(&expected, &actual);
                println!(
                    "{name} {width}x{height}: psnr {psnr:.2} dB, ssim mean {ssim_mean:.5}, min {ssim_min:.5}"
                );
                assert!(psnr >= 44.0, "{name} {width}x{height}: psnr {psnr:.2}");
                assert!(
                    ssim_mean >= 0.99 && ssim_min >= 0.98,
                    "{name} {width}x{height}: ssim {ssim_mean:.5} min {ssim_min:.5}"
                );
            }
        }
    }

    #[test]
    fn portable_vertical_pass_matches_the_dispatched_one() {
        for (width, height, target_height) in [(3840, 2160, 180), (1001, 777, 180), (7, 9, 16)] {
            let source = noise(width, height);
            let source_row = width as usize * 4;
            let rows = lanczos3_taps(height, target_height);
            let mut dispatched = vec![0f32; source_row * target_height as usize];
            let mut portable = dispatched.clone();
            vertical_pass(
                &mut dispatched,
                source.as_raw(),
                &rows.spans,
                &rows.weights,
                source_row,
            );
            vertical_pass_portable(
                &mut portable,
                source.as_raw(),
                &rows.spans,
                &rows.weights,
                source_row,
            );
            assert!(
                dispatched
                    .iter()
                    .zip(&portable)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn portable_horizontal_pass_matches_the_dispatched_one() {
        for (width, target_width) in [(3840, 1920), (1001, 777), (7, 16), (1, 5), (5, 1)] {
            let source = noise(width, 9);
            let source_row = width as usize * 4;
            let output_row = target_width as usize * 4;
            let columns = lanczos3_taps(width, target_width);
            let rows = lanczos3_taps(9, 9);
            let mut vertical = vec![0f32; source_row * 9];
            vertical_pass(
                &mut vertical,
                source.as_raw(),
                &rows.spans,
                &rows.weights,
                source_row,
            );

            let mut dispatched8 = vec![0u8; output_row * HORIZONTAL_ROWS];
            let mut portable8 = vec![0u8; output_row * HORIZONTAL_ROWS];
            horizontal_pass::<HORIZONTAL_ROWS>(
                &mut dispatched8,
                &vertical[..source_row * HORIZONTAL_ROWS],
                &columns,
            );
            horizontal_pass_portable::<HORIZONTAL_ROWS>(
                &mut portable8,
                &vertical[..source_row * HORIZONTAL_ROWS],
                &columns,
            );
            assert_eq!(dispatched8, portable8, "8-row {width}->{target_width}");

            let mut dispatched1 = vec![0u8; output_row];
            let mut portable1 = vec![0u8; output_row];
            horizontal_pass::<1>(
                &mut dispatched1,
                &vertical[source_row * HORIZONTAL_ROWS..],
                &columns,
            );
            horizontal_pass_portable::<1>(
                &mut portable1,
                &vertical[source_row * HORIZONTAL_ROWS..],
                &columns,
            );
            assert_eq!(dispatched1, portable1, "1-row {width}->{target_width}");
        }
    }
}
