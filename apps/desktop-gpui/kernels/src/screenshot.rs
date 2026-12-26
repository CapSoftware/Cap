pub fn is_opaque(rgba: &[u8]) -> bool {
    const ALPHA_MASK: u128 = 0xff000000ff000000ff000000ff000000;
    let mut chunks = rgba.chunks_exact(64);
    for chunk in &mut chunks {
        let b0 = u128::from_le_bytes(chunk[0..16].try_into().unwrap());
        let b1 = u128::from_le_bytes(chunk[16..32].try_into().unwrap());
        let b2 = u128::from_le_bytes(chunk[32..48].try_into().unwrap());
        let b3 = u128::from_le_bytes(chunk[48..64].try_into().unwrap());
        if (b0 & b1 & b2 & b3) & ALPHA_MASK != ALPHA_MASK {
            return false;
        }
    }
    let mut rem = chunks.remainder().chunks_exact(16);
    for block in &mut rem {
        if u128::from_le_bytes(block.try_into().unwrap()) & ALPHA_MASK != ALPHA_MASK {
            return false;
        }
    }
    rem.remainder()
        .iter()
        .skip(3)
        .step_by(4)
        .all(|&alpha| alpha == 255)
}

pub fn has_translucent_pixel(rgba: &[u8]) -> bool {
    !is_opaque(rgba)
}

pub fn flatten_onto_white(rgba: &[u8]) -> Vec<u8> {
    if is_opaque(rgba) {
        return rgba.to_vec();
    }
    let mut rgba = rgba.to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha == 255 {
            continue;
        }
        if alpha == 0 {
            pixel[0] = 255;
            pixel[1] = 255;
            pixel[2] = 255;
            pixel[3] = 255;
            continue;
        }
        let a = u32::from(alpha);
        let inv = 255 - a;
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * a + 255 * inv + 127) / 255) as u8;
        }
        pixel[3] = 255;
    }
    rgba
}

fn blend_pixel_over(dst: &mut [u8], src: [u8; 4]) {
    if src[3] == 0 {
        return;
    }
    if src[3] == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let sa = f32::from(src[3]) / 255.;
    let da = f32::from(dst[3]) / 255.;
    let oa = sa + da * (1. - sa);
    if oa <= 0. {
        dst.fill(0);
        return;
    }
    for channel in 0..3 {
        let s = f32::from(src[channel]);
        let d = f32::from(dst[channel]);
        dst[channel] = ((s * sa + d * da * (1. - sa)) / oa).round().clamp(0., 255.) as u8;
    }
    dst[3] = (oa * 255.).round() as u8;
}

// Source-over onto an opaque destination. `oa` is exactly 1.0 for every
// 8-bit source alpha, so the divide drops out and the result is the integer
// rounding of `(s*a + d*(255-a)) / 255`, which is bit-identical to the float
// path for all 16.6M (src, dst, alpha) combinations.
fn blend_pixel_over_opaque(dst: &mut [u8], src: [u8; 4]) {
    let alpha = u32::from(src[3]);
    let inverse = 255 - alpha;
    for channel in 0..3 {
        dst[channel] = ((u32::from(src[channel]) * alpha + u32::from(dst[channel]) * inverse + 127)
            / 255) as u8;
    }
    dst[3] = 255;
}

pub fn blit_over(canvas: &mut [u8], size: (u32, u32), region: &image::RgbaImage, at: (u32, u32)) {
    blit_over_offset(
        canvas,
        size,
        region.as_raw(),
        region.dimensions(),
        (i64::from(at.0), i64::from(at.1)),
    );
}

pub fn blit_over_offset(
    dst: &mut [u8],
    dst_size: (u32, u32),
    src: &[u8],
    src_size: (u32, u32),
    offset: (i64, i64),
) {
    if offset.0 >= i64::from(dst_size.0)
        || offset.1 >= i64::from(dst_size.1)
        || offset.0 <= -i64::from(src_size.0)
        || offset.1 <= -i64::from(src_size.1)
    {
        return;
    }

    let src_x = (-offset.0).max(0) as usize;
    let src_y = (-offset.1).max(0) as usize;
    let dst_x = offset.0.max(0) as usize;
    let dst_y = offset.1.max(0) as usize;
    let width = (src_size.0 as usize - src_x).min(dst_size.0 as usize - dst_x);
    let height = (src_size.1 as usize - src_y).min(dst_size.1 as usize - dst_y);
    let dst_stride = dst_size.0 as usize * 4;
    let src_stride = src_size.0 as usize * 4;
    for row in 0..height {
        let src_start = (src_y + row) * src_stride + src_x * 4;
        let dst_start = (dst_y + row) * dst_stride + dst_x * 4;
        let source = &src[src_start..src_start + width * 4];
        let target = &mut dst[dst_start..dst_start + width * 4];
        if is_opaque(source) {
            target.copy_from_slice(source);
        } else {
            blend_row_over(target, source);
        }
    }
}

enum Backdrop {
    Transparent,
    Opaque,
    Mixed,
}

// One pass over the destination alpha bytes instead of two predicate scans.
fn classify_backdrop(rgba: &[u8]) -> Backdrop {
    const ALPHA_MASK: u128 = 0xff000000ff000000ff000000ff000000;
    let (mut transparent, mut opaque) = (true, true);
    let mut blocks = rgba.chunks_exact(16);
    for block in blocks.by_ref() {
        let alpha = u128::from_le_bytes(block.try_into().unwrap()) & ALPHA_MASK;
        transparent &= alpha == 0;
        opaque &= alpha == ALPHA_MASK;
        if !transparent && !opaque {
            return Backdrop::Mixed;
        }
    }
    for &alpha in blocks.remainder().iter().skip(3).step_by(4) {
        transparent &= alpha == 0;
        opaque &= alpha == 255;
    }
    match (transparent, opaque) {
        (true, _) => Backdrop::Transparent,
        (_, true) => Backdrop::Opaque,
        _ => Backdrop::Mixed,
    }
}

#[inline(never)]
fn blend_row_over(target: &mut [u8], source: &[u8]) {
    match classify_backdrop(target) {
        Backdrop::Transparent => {
            // Over a fully transparent row the destination contributes
            // nothing, so each pixel is either the source or left alone.
            for (target, source) in target.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
                if source[3] != 0 {
                    target.copy_from_slice(source);
                }
            }
        }
        Backdrop::Opaque => {
            // Blocks of four pixels: a fully opaque block is a straight copy,
            // anything else takes the branchless integer blend so the common
            // run of opaque pixels never pays for per-pixel branching.
            const ALPHA_MASK: u128 = 0xff000000ff000000ff000000ff000000;
            let mut targets = target.chunks_exact_mut(16);
            let mut sources = source.chunks_exact(16);
            for (target, source) in targets.by_ref().zip(sources.by_ref()) {
                if u128::from_le_bytes(source.try_into().unwrap()) & ALPHA_MASK == ALPHA_MASK {
                    target.copy_from_slice(source);
                    continue;
                }
                for (target, source) in target.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
                    blend_pixel_over_opaque(target, source.try_into().unwrap());
                }
            }
            for (target, source) in targets
                .into_remainder()
                .chunks_exact_mut(4)
                .zip(sources.remainder().chunks_exact(4))
            {
                blend_pixel_over_opaque(target, source.try_into().unwrap());
            }
        }
        Backdrop::Mixed => {
            for (target, source) in target.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
                blend_pixel_over(target, source.try_into().unwrap());
            }
        }
    }
}

pub fn premultiply(rgba: &mut [u8]) {
    if is_opaque(rgba) {
        return;
    }
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u16::from(pixel[3]);
        if alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
}

pub fn demultiply(rgba: &mut [u8]) {
    if is_opaque(rgba) {
        return;
    }
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha == 255 || alpha == 0 {
            continue;
        }
        for channel in &mut pixel[..3] {
            let value = (u32::from(*channel) * 255 + alpha / 2) / alpha;
            *channel = value.min(255) as u8;
        }
    }
}

pub fn blend_rect_premultiplied(
    data: &mut [u8],
    size: (u32, u32),
    at: (f64, f64),
    rect: (u32, u32),
    color: [u8; 4],
) {
    let alpha = f32::from(color[3]) / 255.;
    if alpha <= 0. {
        return;
    }
    let src = [
        (f32::from(color[0]) * alpha).round() as u8,
        (f32::from(color[1]) * alpha).round() as u8,
        (f32::from(color[2]) * alpha).round() as u8,
        color[3],
    ];
    let inverse = 1. - alpha;
    let stride = size.0 as usize * 4;
    let x0 = at.0.round() as i64;
    let y0 = at.1.round() as i64;
    for row in 0..i64::from(rect.1) {
        let y = y0 + row;
        if y < 0 || y >= i64::from(size.1) {
            continue;
        }
        for column in 0..i64::from(rect.0) {
            let x = x0 + column;
            if x < 0 || x >= i64::from(size.0) {
                continue;
            }
            let start = y as usize * stride + x as usize * 4;
            for channel in 0..4 {
                let d = f32::from(data[start + channel]);
                data[start + channel] =
                    (f32::from(src[channel]) + d * inverse).round().min(255.) as u8;
            }
        }
    }
}

pub fn mask_filter(
    rgba: &[u8],
    frame_width: u32,
    frame_height: u32,
    region: (u32, u32, u32, u32),
    pixelate: bool,
    level: f64,
) -> Option<image::RgbaImage> {
    if frame_width == 0 || frame_height == 0 {
        return None;
    }
    let stride = (frame_width as usize).checked_mul(4)?;
    let frame_bytes = stride.checked_mul(frame_height as usize)?;
    if rgba.len() < frame_bytes {
        return None;
    }

    let (x0, y0, width, height) = region;
    if x0.checked_add(width)? > frame_width || y0.checked_add(height)? > frame_height {
        return None;
    }
    if pixelate {
        let block = (level.round() as u32).max(2);
        return pixelate_region(rgba, stride, region, block);
    }

    blur_triangle(rgba, stride, x0, y0, width, height, level)
}

fn blur_triangle(
    rgba: &[u8],
    stride: usize,
    x0: u32,
    y0: u32,
    width: u32,
    height: u32,
    level: f64,
) -> Option<image::RgbaImage> {
    if width == 0 || height == 0 {
        return image::RgbaImage::from_raw(width, height, Vec::new());
    }
    let factor = ((level / 4.).round() as u32).max(2);
    let small_w = (width / factor).max(1);
    let small_h = (height / factor).max(1);
    let small = resize_triangle(rgba, stride, (x0, y0, width, height), (small_w, small_h));
    let blurred = resize_triangle(
        &small,
        small_w as usize * 4,
        (0, 0, small_w, small_h),
        (width, height),
    );
    image::RgbaImage::from_raw(width, height, blurred)
}

struct AxisSamples {
    start: Vec<u32>,
    count: Vec<u32>,
    offset: Vec<usize>,
    weights: Vec<f32>,
    max_taps: u32,
}

struct Tap2 {
    start: u32,
    w0: f32,
    w1: f32,
}

fn triangle_kernel(x: f32) -> f32 {
    let distance = x.abs();
    if distance < 1.0 { 1.0 - distance } else { 0.0 }
}

fn triangle_axis(input_size: u32, output_size: u32) -> AxisSamples {
    let ratio = input_size as f32 / output_size as f32;
    let scale = if ratio < 1.0 { 1.0 } else { ratio };
    let support = scale;
    let outputs = output_size as usize;
    let mut start = Vec::with_capacity(outputs);
    let mut count = Vec::with_capacity(outputs);
    let mut offset = Vec::with_capacity(outputs);
    let mut weights = Vec::new();
    let mut max_taps = 0u32;

    for out in 0..output_size {
        let input = (out as f32 + 0.5) * ratio;
        let left = ((input - support).floor() as i64).clamp(0, i64::from(input_size) - 1) as u32;
        let right = ((input + support).ceil() as i64)
            .clamp(i64::from(left) + 1, i64::from(input_size)) as u32;
        let center = input - 0.5;
        let begin = weights.len();
        let mut sum = 0.0f32;
        for index in left..right {
            let weight = triangle_kernel((index as f32 - center) / scale);
            weights.push(weight);
            sum += weight;
        }
        let window = &mut weights[begin..];
        for weight in window.iter_mut() {
            *weight /= sum;
        }

        // The support can include a zero at either end. Dropping those leaves
        // at most two contributing pixels per axis when scaling up.
        let leading = u32::from(window[0] == 0.0);
        let trailing = u32::from(window[window.len() - 1] == 0.0);
        let taps = right - left - leading - trailing;
        max_taps = max_taps.max(taps);
        start.push(left + leading);
        count.push(taps);
        offset.push(begin + leading as usize);
    }

    AxisSamples {
        start,
        count,
        offset,
        weights,
        max_taps,
    }
}

fn pack_tap2(axis: &AxisSamples) -> Vec<Tap2> {
    axis.start
        .iter()
        .enumerate()
        .map(|(out, &start)| {
            let at = axis.offset[out];
            Tap2 {
                start,
                w0: axis.weights[at],
                w1: if axis.count[out] == 2 {
                    axis.weights[at + 1]
                } else {
                    0.0
                },
            }
        })
        .collect()
}

#[inline(always)]
fn quantize_channel(value: f32) -> u8 {
    // Doubling is exact. Truncate to half steps before rounding up so the
    // float just below a tie cannot round across it as it can with x + 0.5.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        // Use a signed conversion so x86 can truncate four channels at once.
        let nonnegative = value.max(0.0);
        let scaled = nonnegative.min(255.0) * 2.0;
        // SAFETY: max maps NaN to zero and min caps infinity, so scaled is in 0..=510.
        let half_steps = unsafe { scaled.to_int_unchecked::<i32>() };
        ((half_steps + 1) >> 1) as u8
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        let half_steps = (value * 2.0) as u32;
        ((half_steps.min(2 * 255) + 1) >> 1) as u8
    }
}

fn copy_region(
    src: &[u8],
    stride: usize,
    (x0, y0, width, height): (u32, u32, u32, u32),
) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let mut copied = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height {
        let start = (y0 + row) as usize * stride + x0 as usize * 4;
        copied.extend_from_slice(&src[start..start + row_bytes]);
    }
    copied
}

// image::imageops::resize with FilterType::Triangle samples vertically into
// f32, then horizontally, and rounds only when the horizontal pass stores.
// Doing those passes in the other order, or rounding the intermediate, changes bytes.
fn resize_triangle(
    src: &[u8],
    stride: usize,
    (x0, y0, width, height): (u32, u32, u32, u32),
    (new_width, new_height): (u32, u32),
) -> Vec<u8> {
    if width == 0 || height == 0 {
        return vec![0u8; new_width as usize * new_height as usize * 4];
    }
    if new_width == 0 || new_height == 0 {
        return Vec::new();
    }
    if new_width == width && new_height == height {
        return copy_region(src, stride, (x0, y0, width, height));
    }

    let vertical_weights = triangle_axis(height, new_height);
    let horizontal_weights = triangle_axis(width, new_width);
    let row_bytes = width as usize * 4;
    let mut vertical = vec![0f32; row_bytes];
    let packed = (horizontal_weights.max_taps <= 2).then(|| pack_tap2(&horizontal_weights));
    let out_row = new_width as usize * 4;
    let mut out = vec![0u8; out_row * new_height as usize];
    for out_y in 0..new_height as usize {
        let tap_count = vertical_weights.count[out_y] as usize;
        let weight_at = vertical_weights.offset[out_y];
        let src_y0 = vertical_weights.start[out_y];
        let weights = &vertical_weights.weights[weight_at..weight_at + tap_count];
        for (tap, &weight) in weights.iter().enumerate() {
            let src_y = src_y0 + tap as u32;
            let start = (y0 + src_y) as usize * stride + x0 as usize * 4;
            accumulate_row(
                &mut vertical,
                &src[start..start + row_bytes],
                weight,
                tap == 0,
            );
        }
        let dst = &mut out[out_y * out_row..(out_y + 1) * out_row];
        if let Some(packed) = &packed {
            sample_horizontal_tap2(&vertical, dst, packed);
        } else {
            sample_horizontal_general(&vertical, dst, &horizontal_weights);
        }
    }
    out
}

// Separate from resize setup so the SAXPY vectorizes on its own.
#[inline(never)]
fn accumulate_row(dst: &mut [f32], src: &[u8], weight: f32, replace: bool) {
    if replace {
        for (slot, &pixel) in dst.iter_mut().zip(src) {
            *slot = f32::from(pixel) * weight;
        }
    } else {
        for (slot, &pixel) in dst.iter_mut().zip(src) {
            *slot += f32::from(pixel) * weight;
        }
    }
}

#[inline(never)]
fn sample_horizontal_tap2(src_row: &[f32], dst_row: &mut [u8], taps: &[Tap2]) {
    let (src, _) = src_row.as_chunks::<4>();
    let (dst, _) = dst_row.as_chunks_mut::<4>();
    for (dst, tap) in dst.iter_mut().zip(taps) {
        let i = tap.start as usize;
        let left = &src[i];
        let right = &src[(i + 1).min(src.len() - 1)];
        *dst = [
            quantize_channel(left[0] * tap.w0 + right[0] * tap.w1),
            quantize_channel(left[1] * tap.w0 + right[1] * tap.w1),
            quantize_channel(left[2] * tap.w0 + right[2] * tap.w1),
            quantize_channel(left[3] * tap.w0 + right[3] * tap.w1),
        ];
    }
}

#[inline(never)]
fn sample_horizontal_general(src_row: &[f32], dst_row: &mut [u8], axis: &AxisSamples) {
    debug_assert_eq!(dst_row.len(), axis.start.len() * 4);
    let src = src_row.as_ptr();
    let dst = dst_row.as_mut_ptr();
    let weights = axis.weights.as_ptr();
    for out_x in 0..axis.start.len() {
        let tap_count = axis.count[out_x] as usize;
        let weight_at = axis.offset[out_x];
        let src_x0 = axis.start[out_x] as usize;
        let mut acc = [0.0f32; 4];
        // SAFETY: triangle_axis keeps src_x0 + tap inside the row, weight_at + tap
        // inside `weights`, and out_x inside dst_row.
        unsafe {
            for tap in 0..tap_count {
                let weight = *weights.add(weight_at + tap);
                let pixel = src.add((src_x0 + tap) * 4);
                acc[0] += (*pixel) * weight;
                acc[1] += (*pixel.add(1)) * weight;
                acc[2] += (*pixel.add(2)) * weight;
                acc[3] += (*pixel.add(3)) * weight;
            }
            let out = dst.add(out_x * 4);
            *out = quantize_channel(acc[0]);
            *out.add(1) = quantize_channel(acc[1]);
            *out.add(2) = quantize_channel(acc[2]);
            *out.add(3) = quantize_channel(acc[3]);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Redaction {
    #[default]
    Legacy,
    NoisyPixelate,
    SecureBlur,
}

pub fn redact_filter(
    rgba: &[u8],
    frame_width: u32,
    frame_height: u32,
    region: (u32, u32, u32, u32),
    redaction: Redaction,
    level: f64,
    seed: u64,
) -> Option<image::RgbaImage> {
    redact_filter_with(
        rgba,
        frame_width,
        frame_height,
        region,
        redaction,
        level,
        seed,
        REDACT_NOISE,
    )
}

#[allow(clippy::too_many_arguments)]
fn redact_filter_with(
    rgba: &[u8],
    frame_width: u32,
    frame_height: u32,
    region: (u32, u32, u32, u32),
    redaction: Redaction,
    level: f64,
    seed: u64,
    amplitude: i32,
) -> Option<image::RgbaImage> {
    if redaction == Redaction::Legacy {
        return mask_filter(rgba, frame_width, frame_height, region, true, level);
    }
    if frame_width == 0 || frame_height == 0 {
        return None;
    }
    let stride = frame_width as usize * 4;
    if rgba.len() < stride * frame_height as usize {
        return None;
    }
    let (x0, y0, width, height) = region;
    if x0.saturating_add(width) > frame_width || y0.saturating_add(height) > frame_height {
        return None;
    }
    let block = noise_block(redaction, level);
    let pixelated = noisy_pixelate(rgba, stride, region, block, seed, amplitude);
    if redaction == Redaction::SecureBlur {
        let bytes = pixelated.into_raw();
        return blur_triangle(
            &bytes,
            width as usize * 4,
            0,
            0,
            width,
            height,
            level.max(8.),
        );
    }
    Some(pixelated)
}

/// Redacts `region` at the chosen `level`, never weaker than the floor for the
/// tallest line of text inside it (see `redact_level`). Every redaction the
/// editor shows or an export writes goes through here.
#[allow(clippy::too_many_arguments)]
pub fn redact_region(
    rgba: &[u8],
    frame_width: u32,
    frame_height: u32,
    region: (u32, u32, u32, u32),
    redaction: Redaction,
    pixelate: bool,
    level: f64,
    seed: u64,
) -> Option<image::RgbaImage> {
    if frame_width == 0 || frame_height == 0 {
        return None;
    }
    let stride = frame_width as usize * 4;
    let (x0, y0, width, height) = region;
    if rgba.len() < stride * frame_height as usize
        || x0.saturating_add(width) > frame_width
        || y0.saturating_add(height) > frame_height
    {
        return None;
    }
    let text_height = ink_height(rgba, stride, region);
    let drawn = redact_level(redaction, pixelate, level, text_height);
    if redaction == Redaction::Legacy {
        return mask_filter(rgba, frame_width, frame_height, region, pixelate, drawn);
    }
    redact_filter_with(
        rgba,
        frame_width,
        frame_height,
        region,
        redaction,
        drawn,
        seed,
        redact_noise_amplitude(redaction, level, text_height),
    )
}

fn noise_block(redaction: Redaction, level: f64) -> u32 {
    match redaction {
        Redaction::SecureBlur => ((level / 2.).round() as u32).max(2),
        _ => (level.round() as u32).max(2),
    }
}

/// The level a redaction draws at: the chosen one, raised so the tallest line
/// of text it covers (`text_height` pixels) is never readable. Above the floor
/// half the chosen level still counts, so lighter levels stay lighter, and the
/// result scales with the image, so a larger export matches the preview.
pub fn redact_level(redaction: Redaction, pixelate: bool, level: f64, text_height: u32) -> f64 {
    level.max(text_level(redaction, pixelate, level, text_height))
}

/// The level the text under a redaction asks for at the chosen `level`.
fn text_level(redaction: Redaction, pixelate: bool, level: f64, text_height: u32) -> f64 {
    let per_pixel = match (redaction, pixelate) {
        (Redaction::NoisyPixelate, _) => REDACT_FLOOR_PIXELATE,
        (Redaction::SecureBlur, _) => REDACT_FLOOR_SECURE_BLUR,
        (Redaction::Legacy, true) => REDACT_FLOOR_PIXELATE,
        (Redaction::Legacy, false) => REDACT_FLOOR_SMOOTH_BLUR,
    };
    f64::from(text_height) * per_pixel + level.max(0.) / 2.
}

/// Floor levels per pixel of text height. Text recognition over 11 to 40 pt
/// text at 1x and 2x, dark on light and light on dark, read nothing from
/// 0.40 (pixelate), 0.75 (secure blur) and 1.52 (smooth blur) up, reading the
/// redacted box alone or the whole image around it; these are at least twice
/// that.
pub const REDACT_FLOOR_PIXELATE: f64 = 0.8;
pub const REDACT_FLOOR_SECURE_BLUR: f64 = 1.5;
pub const REDACT_FLOOR_SMOOTH_BLUR: f64 = 3.05;

/// Steps between neighbouring pixels below this (on any of `INK_SIGNALS`, the
/// first being the 0..=765 sum of a pixel's colour bytes) are never edges.
const INK_MIN_STEP: i32 = 24;
/// Faint or smoothed text: two neighbouring steps of the same sign, each at
/// least `INK_HALF_STEP`, together at least this, count as one edge.
const INK_FAINT_STEP: i32 = 16;
const INK_HALF_STEP: i32 = 8;
/// A row with this many edges crosses text. With two, it does when they close a
/// band no wider than half the region (a stroke, as in a lone digit) rather
/// than the sides of a panel.
const INK_MIN_EDGES: u32 = 3;

/// The tallest run of rows inside `region` that cross text: rows with at
/// least three edges, or two that close a narrow band, an edge being a
/// visible step between neighbouring pixels (a soft edge over several pixels
/// counts once). The step is fixed,
/// not relative to the strongest one, so faint text next to black text
/// still counts. Text lines are separated by rows with no such edges,
/// and so are lines on a panel whose sides are the only edges in the row, so
/// this is the height of the largest line. A region with no quiet row, such as
/// a photo, reports its own height; a flat one reports 0. Measured on each of
/// `INK_SIGNALS`, the tallest wins.
pub fn ink_height(rgba: &[u8], stride: usize, region: (u32, u32, u32, u32)) -> u32 {
    let mut best = ink_height_on(rgba, stride, region, 0, |pixel| {
        i32::from(pixel[0]) + i32::from(pixel[1]) + i32::from(pixel[2])
    });
    best = best.max(ink_height_on(rgba, stride, region, best, |pixel| {
        2 * i32::from(pixel[1]) - i32::from(pixel[0]) - i32::from(pixel[2])
    }));
    best = best.max(ink_height_on(rgba, stride, region, best, |pixel| {
        i32::from(pixel[0]) - i32::from(pixel[2])
    }));
    best
}

fn ink_height_on<F: Fn(&[u8]) -> i32>(
    rgba: &[u8],
    stride: usize,
    (x0, y0, width, height): (u32, u32, u32, u32),
    best_so_far: u32,
    signal: F,
) -> u32 {
    if width < 2 || height == 0 || best_so_far >= height {
        return best_so_far;
    }
    let start = x0 as usize * 4;
    let end = start + width as usize * 4;
    let (mut longest, mut run) = (0u32, 0u32);
    let y_end = y0 + height;
    for y in y0..y_end {
        let target = longest.max(best_so_far);
        if run + (y_end - y) <= target {
            break;
        }
        let row = &rgba[y as usize * stride..][start..end];
        let crosses = row_crosses_text(row, &signal);
        run = if crosses { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

#[inline(always)]
fn row_crosses_text<F: Fn(&[u8]) -> i32>(row: &[u8], signal: &F) -> bool {
    let width = row.len() / 4;
    let (mut p_edges, mut p_last) = (0u32, 0i8);
    let mut p_first: Option<(usize, i8)> = None;
    let mut p_band = None;

    let (mut f_edges, mut f_last) = (0u32, 0i8);
    let mut f_first: Option<(usize, i8)> = None;
    let mut f_band = None;

    let mut previous = signal(&row[..4]);
    let mut last_step = 0i32;
    for (x, pixel) in row.chunks_exact(4).enumerate().skip(1) {
        let value = signal(pixel);
        let step = value - previous;
        let abs_step = step.abs();

        let p_sign = if abs_step >= INK_MIN_STEP {
            step.signum() as i8
        } else {
            0
        };
        if p_sign != 0 && p_sign != p_last {
            p_edges += 1;
            if p_edges >= INK_MIN_EDGES {
                return true;
            }
            match p_first {
                None => p_first = Some((x, p_sign)),
                Some((at, opening)) if p_edges == 2 && opening != p_sign => {
                    p_band = Some(x - at);
                }
                _ => {}
            }
        }
        p_last = p_sign;

        let f_edge = if abs_step >= INK_FAINT_STEP {
            step
        } else if step.signum() == last_step.signum()
            && abs_step >= INK_HALF_STEP
            && last_step.abs() >= INK_HALF_STEP
        {
            step + last_step
        } else {
            0
        };
        let f_sign = f_edge.signum() as i8;
        if f_sign != 0 && f_sign != f_last {
            f_edges += 1;
            if f_edges >= INK_MIN_EDGES {
                return true;
            }
            match f_first {
                None => f_first = Some((x, f_sign)),
                Some((at, opening)) if f_edges == 2 && opening != f_sign => {
                    f_band = Some(x - at);
                }
                _ => {}
            }
        }
        f_last = f_sign;

        last_step = step;
        previous = value;
    }
    let p_stroke = p_edges == 2 && p_band.is_some_and(|band| band * 2 <= width);
    let f_stroke = f_edges == 2 && f_band.is_some_and(|band| band * 2 <= width);
    p_stroke || f_stroke
}

pub const REDACT_NOISE: i32 = 28;
/// Blocks up to this many pixels always get the full noise.
pub const REDACT_NOISE_FULL_BLOCK: u32 = 12;
const REDACT_NOISE_MIN: i32 = 2;

/// The noise a redaction's blocks get: the full amount when the text under it
/// sets the block size, less in proportion when the chosen level makes the
/// blocks larger than that.
pub fn redact_noise_amplitude(redaction: Redaction, level: f64, text_height: u32) -> i32 {
    let asked = text_level(redaction, true, level, text_height);
    let text_block = noise_block(redaction, asked).max(REDACT_NOISE_FULL_BLOCK);
    let block = noise_block(redaction, level.max(asked));
    let scaled = u64::from(REDACT_NOISE as u32) * u64::from(text_block) / u64::from(block);
    (scaled.min(REDACT_NOISE as u64) as i32).max(REDACT_NOISE_MIN)
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// The most a block's colour channels move apart from each other: the green
/// channel and the red-blue pair each get up to this much of their own noise.
pub const REDACT_CHROMA_NOISE: i32 = 6;
const GREEN_SALT: u64 = 0x632b_e59b_d9b4_e019;
const APART_SALT: u64 = 0x2545_f491_4f6c_dd1d;

fn redact_noise(seed: u64, block_x: u32, block_y: u32, amplitude: i32) -> i32 {
    let amplitude = amplitude.clamp(0, REDACT_NOISE);
    let key = seed ^ (u64::from(block_x) << 40) ^ (u64::from(block_y) << 16);
    let span = (amplitude * 2 + 1) as u64;
    (splitmix64(key) % span) as i32 - amplitude
}

/// A block's colour: one brightness offset for all three channels, plus a
/// small offset of its own for green and one that moves the larger of red
/// and blue up and the smaller down. Which channel is red does not matter, so
/// BGRA (preview) and RGBA (export) bytes redact to the same colours.
fn noisy_color(average: [i32; 4], seed: u64, block: (u32, u32), amplitude: i32) -> [u8; 4] {
    let (bx, by) = block;
    let light = redact_noise(seed, bx, by, amplitude);
    let green = redact_noise(seed.wrapping_add(GREEN_SALT), bx, by, REDACT_CHROMA_NOISE);
    let apart = redact_noise(seed.wrapping_add(APART_SALT), bx, by, REDACT_CHROMA_NOISE);
    let [first, second, third, alpha] = average;
    let apart = match first.cmp(&third) {
        std::cmp::Ordering::Greater => (apart, -apart),
        std::cmp::Ordering::Less => (-apart, apart),
        std::cmp::Ordering::Equal => (0, 0),
    };
    let channel = |value: i32| value.clamp(0, 255) as u8;
    [
        channel(first + light + apart.0),
        channel(second + light + green),
        channel(third + light + apart.1),
        channel(alpha),
    ]
}

fn noisy_pixelate(
    rgba: &[u8],
    stride: usize,
    (x0, y0, width, height): (u32, u32, u32, u32),
    block: u32,
    seed: u64,
    amplitude: i32,
) -> image::RgbaImage {
    let out_stride = width as usize * 4;
    let mut raw = vec![0u8; out_stride * height as usize];
    let mut by = 0;
    while by < height {
        let bh = block.min(height - by);
        let mut bx = 0;
        while bx < width {
            let bw = block.min(width - bx);
            let mut sum = [0u64; 4];
            let src_x_start = (x0 + bx) as usize * 4;
            let src_x_end = src_x_start + bw as usize * 4;
            for y in by..by + bh {
                let row_start = (y0 + y) as usize * stride;
                let row = &rgba[row_start + src_x_start..row_start + src_x_end];
                let mut r_sum = 0u64;
                let mut g_sum = 0u64;
                let mut b_sum = 0u64;
                let mut a_sum = 0u64;
                for px in row.as_chunks::<4>().0 {
                    r_sum += u64::from(px[0]);
                    g_sum += u64::from(px[1]);
                    b_sum += u64::from(px[2]);
                    a_sum += u64::from(px[3]);
                }
                sum[0] += r_sum;
                sum[1] += g_sum;
                sum[2] += b_sum;
                sum[3] += a_sum;
            }
            let count = u64::from(bw * bh).max(1);
            let average = sum.map(|total| (total / count) as i32);
            let color = noisy_color(average, seed, (bx / block, by / block), amplitude);
            let dst_x_start = bx as usize * 4;
            let dst_x_end = dst_x_start + bw as usize * 4;
            for y in by..by + bh {
                let row_start = y as usize * out_stride;
                for px in raw[row_start + dst_x_start..row_start + dst_x_end]
                    .as_chunks_mut::<4>()
                    .0
                {
                    *px = color;
                }
            }
            bx += block;
        }
        by += block;
    }
    image::RgbaImage::from_raw(width, height, raw).expect("pixelate buffer size matches dimensions")
}

fn pixelate_region(
    rgba: &[u8],
    stride: usize,
    (x0, y0, width, height): (u32, u32, u32, u32),
    block: u32,
) -> Option<image::RgbaImage> {
    let columns: Vec<usize> = pixelated_samples(width, block)
        .map(|x| (x0 as usize + x) * 4)
        .collect();
    let row_bytes = width as usize * 4;
    let mut pixels = Vec::with_capacity(row_bytes * height as usize);
    let mut previous = None;
    for y in pixelated_samples(height, block) {
        if previous == Some(y) {
            pixels.extend_from_within(pixels.len() - row_bytes..);
            continue;
        }
        let row = &rgba[(y0 as usize + y) * stride..];
        for &offset in &columns {
            pixels.extend_from_slice(&row[offset..offset + 4]);
        }
        previous = Some(y);
    }
    image::RgbaImage::from_raw(width, height, pixels)
}

fn pixelated_samples(size: u32, block: u32) -> impl Iterator<Item = usize> {
    let small = (size / block).max(1);
    (0..size).map(move |x| nearest_sample(nearest_sample(x, small, size), size, small) as usize)
}

fn nearest_sample(output: u32, input: u32, output_size: u32) -> u32 {
    let ratio = input as f32 / output_size as f32;
    let sample = ((output as f32 + 0.5) * ratio).floor() as i64;
    sample.clamp(0, i64::from(input) - 1) as u32
}

#[inline]
fn fill_rgba_zeroed(dst: &mut [u8], fill: [u8; 4]) {
    if fill == [0, 0, 0, 0] {
        return;
    }
    for px in dst.as_chunks_mut::<4>().0 {
        *px = fill;
    }
}

pub fn copy_overlap(
    dst: &mut [u8],
    (dst_w, dst_h): (usize, usize),
    src: &[u8],
    (src_w, src_h): (usize, usize),
    (dx, dy): (i128, i128),
) -> Option<(usize, usize, usize, usize)> {
    let dw = dst_w as i128;
    let dh = dst_h as i128;
    let sw = src_w as i128;
    let sh = src_h as i128;

    let ox_start = dx.clamp(0, dw) as usize;
    let ox_end = (dx + sw).clamp(0, dw) as usize;
    let oy_start = dy.clamp(0, dh) as usize;
    let oy_end = (dy + sh).clamp(0, dh) as usize;

    if ox_start >= ox_end || oy_start >= oy_end {
        return None;
    }

    let sx_start = (ox_start as i128 - dx) as usize;
    let sy_start = (oy_start as i128 - dy) as usize;
    let copy_bytes = (ox_end - ox_start).checked_mul(4)?;
    let dst_stride = dst_w.checked_mul(4)?;
    let src_stride = src_w.checked_mul(4)?;
    if dst.len() < dst_h.checked_mul(dst_stride)? || src.len() < src_h.checked_mul(src_stride)? {
        return None;
    }

    let mut src_off = sy_start * src_stride + sx_start * 4;
    let mut dst_off = oy_start * dst_stride + ox_start * 4;
    for _ in oy_start..oy_end {
        dst[dst_off..dst_off + copy_bytes].copy_from_slice(&src[src_off..src_off + copy_bytes]);
        src_off += src_stride;
        dst_off += dst_stride;
    }

    Some((ox_start, ox_end, oy_start, oy_end))
}

pub fn crop_or_expand(
    src: &[u8],
    (src_w, src_h): (u32, u32),
    (x, y, width, height): (i64, i64, u32, u32),
    fill: [u8; 4],
) -> (u32, u32, Vec<u8>) {
    let out_w = width.max(1);
    let out_h = height.max(1);
    let (ow, oh) = (out_w as usize, out_h as usize);
    let mut buf = vec![0u8; ow * oh * 4];

    let Some((ox_start, ox_end, oy_start, oy_end)) = copy_overlap(
        &mut buf,
        (ow, oh),
        src,
        (src_w as usize, src_h as usize),
        (-i128::from(x), -i128::from(y)),
    ) else {
        fill_rgba_zeroed(&mut buf, fill);
        return (out_w, out_h, buf);
    };

    if fill != [0, 0, 0, 0] {
        let stride = ow * 4;
        if oy_start > 0 {
            fill_rgba_zeroed(&mut buf[..oy_start * stride], fill);
        }
        if oy_end < oh {
            fill_rgba_zeroed(&mut buf[oy_end * stride..], fill);
        }
        if ox_start > 0 || ox_end < ow {
            let left_bytes = ox_start * 4;
            let right_start = ox_end * 4;
            for row in buf[oy_start * stride..oy_end * stride].chunks_exact_mut(stride) {
                if left_bytes > 0 {
                    fill_rgba_zeroed(&mut row[..left_bytes], fill);
                }
                if right_start < stride {
                    fill_rgba_zeroed(&mut row[right_start..], fill);
                }
            }
        }
    }

    (out_w, out_h, buf)
}

#[inline]
fn differs_bytes(px: &[u8; 4], bg: [u8; 4], threshold: u8) -> bool {
    px[0].abs_diff(bg[0]) > threshold
        || px[1].abs_diff(bg[1]) > threshold
        || px[2].abs_diff(bg[2]) > threshold
        || px[3].abs_diff(bg[3]) > threshold
}

#[inline]
fn find_first_diff_scalar(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    row.as_chunks::<4>()
        .0
        .iter()
        .position(|px| differs_bytes(px, bg, threshold))
}

#[inline]
fn find_last_diff_scalar(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    row.as_chunks::<4>()
        .0
        .iter()
        .rposition(|px| differs_bytes(px, bg, threshold))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn find_first_diff_avx2(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_subs_epu8,
    };

    let bg_v = _mm256_set1_epi32(i32::from_ne_bytes(bg));
    let thresh_v = _mm256_set1_epi8(threshold as i8);
    let zero = _mm256_setzero_si256();

    let mut offset = 0usize;
    let len = row.len();
    while offset + 32 <= len {
        // SAFETY: `offset + 32 <= row.len()` guarantees 32 readable bytes at `row.as_ptr().add(offset)`.
        let px = unsafe { _mm256_loadu_si256(row.as_ptr().add(offset).cast()) };
        let diff = _mm256_or_si256(_mm256_subs_epu8(px, bg_v), _mm256_subs_epu8(bg_v, px));
        let over = _mm256_subs_epu8(diff, thresh_v);
        let eq_zero = _mm256_cmpeq_epi8(over, zero);
        let mask = (!_mm256_movemask_epi8(eq_zero)) as u32;
        if mask != 0 {
            return Some((offset + mask.trailing_zeros() as usize) / 4);
        }
        offset += 32;
    }

    find_first_diff_scalar(&row[offset..], bg, threshold).map(|rel| offset / 4 + rel)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn find_last_diff_avx2(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_subs_epu8,
    };

    let bg_v = _mm256_set1_epi32(i32::from_ne_bytes(bg));
    let thresh_v = _mm256_set1_epi8(threshold as i8);
    let zero = _mm256_setzero_si256();

    let mut end = row.len();
    while end >= 32 {
        end -= 32;
        // SAFETY: `end + 32 <= row.len()` guarantees 32 readable bytes at `row.as_ptr().add(end)`.
        let px = unsafe { _mm256_loadu_si256(row.as_ptr().add(end).cast()) };
        let diff = _mm256_or_si256(_mm256_subs_epu8(px, bg_v), _mm256_subs_epu8(bg_v, px));
        let over = _mm256_subs_epu8(diff, thresh_v);
        let eq_zero = _mm256_cmpeq_epi8(over, zero);
        let mask = (!_mm256_movemask_epi8(eq_zero)) as u32;
        if mask != 0 {
            let byte_in_chunk = 31 - mask.leading_zeros() as usize;
            return Some((end + byte_in_chunk) / 4);
        }
    }

    find_last_diff_scalar(&row[..end], bg, threshold)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn find_first_diff_neon(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    use std::arch::aarch64::{
        vabdq_u8, vcgtq_u8, vdupq_n_u8, vdupq_n_u32, vld1q_u8, vmaxvq_u8, vreinterpretq_u8_u32,
    };

    let bg_v = vreinterpretq_u8_u32(vdupq_n_u32(u32::from_ne_bytes(bg)));
    let thresh_v = vdupq_n_u8(threshold);

    let mut offset = 0usize;
    let len = row.len();
    while offset + 16 <= len {
        // SAFETY: `offset + 16 <= row.len()` guarantees 16 readable bytes at `row.as_ptr().add(offset)`.
        let px = unsafe { vld1q_u8(row.as_ptr().add(offset)) };
        let gt = vcgtq_u8(vabdq_u8(px, bg_v), thresh_v);
        if vmaxvq_u8(gt) != 0 {
            return find_first_diff_scalar(&row[offset..offset + 16], bg, threshold)
                .map(|rel| offset / 4 + rel);
        }
        offset += 16;
    }

    find_first_diff_scalar(&row[offset..], bg, threshold).map(|rel| offset / 4 + rel)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn find_last_diff_neon(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    use std::arch::aarch64::{
        vabdq_u8, vcgtq_u8, vdupq_n_u8, vdupq_n_u32, vld1q_u8, vmaxvq_u8, vreinterpretq_u8_u32,
    };

    let bg_v = vreinterpretq_u8_u32(vdupq_n_u32(u32::from_ne_bytes(bg)));
    let thresh_v = vdupq_n_u8(threshold);

    let mut end = row.len();
    while end >= 16 {
        end -= 16;
        // SAFETY: `end + 16 <= row.len()` guarantees 16 readable bytes at `row.as_ptr().add(end)`.
        let px = unsafe { vld1q_u8(row.as_ptr().add(end)) };
        let gt = vcgtq_u8(vabdq_u8(px, bg_v), thresh_v);
        if vmaxvq_u8(gt) != 0 {
            return find_last_diff_scalar(&row[end..end + 16], bg, threshold)
                .map(|rel| end / 4 + rel);
        }
    }

    find_last_diff_scalar(&row[..end], bg, threshold)
}

#[inline]
fn find_first_diff(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 availability was verified by `is_x86_feature_detected!`.
            return unsafe { find_first_diff_avx2(row, bg, threshold) };
        }
        find_first_diff_scalar(row, bg, threshold)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on aarch64 targets.
        unsafe { find_first_diff_neon(row, bg, threshold) }
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        find_first_diff_scalar(row, bg, threshold)
    }
}

#[inline]
fn find_last_diff(row: &[u8], bg: [u8; 4], threshold: u8) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 availability was verified by `is_x86_feature_detected!`.
            return unsafe { find_last_diff_avx2(row, bg, threshold) };
        }
        find_last_diff_scalar(row, bg, threshold)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on aarch64 targets.
        unsafe { find_last_diff_neon(row, bg, threshold) }
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        find_last_diff_scalar(row, bg, threshold)
    }
}

pub fn content_bounds(
    rgba: &[u8],
    (w, h): (u32, u32),
    background: [u8; 4],
    threshold: u8,
) -> Option<(u32, u32, u32, u32)> {
    if w == 0 || h == 0 {
        return None;
    }
    let (width, height) = (w as usize, h as usize);
    let stride = width.checked_mul(4)?;
    if rgba.len() < height.checked_mul(stride)? {
        return None;
    }

    let mut top = height;
    let mut left = width;
    let mut right = 0usize;
    for y in 0..height {
        let row = &rgba[y * stride..(y + 1) * stride];
        if let Some(first_x) = find_first_diff(row, background, threshold) {
            top = y;
            left = first_x;
            right = find_last_diff(&row[first_x * 4..], background, threshold)
                .map_or(first_x + 1, |rel| first_x + rel + 1);
            break;
        }
    }
    if top == height {
        return None;
    }

    let mut bottom = top + 1;
    for y in (top + 1..height).rev() {
        let row = &rgba[y * stride..(y + 1) * stride];
        if let Some(first_x) = find_first_diff(row, background, threshold) {
            bottom = y + 1;
            left = left.min(first_x);
            if right < width
                && let Some(rel) = find_last_diff(&row[right * 4..], background, threshold)
            {
                right += rel + 1;
            }
            break;
        }
    }

    for y in (top + 1)..bottom.saturating_sub(1) {
        if left == 0 && right == width {
            break;
        }
        let row = &rgba[y * stride..(y + 1) * stride];
        if left > 0
            && let Some(x) = find_first_diff(&row[..left * 4], background, threshold)
        {
            left = x;
        }
        if right < width
            && let Some(rel) = find_last_diff(&row[right * 4..], background, threshold)
        {
            right += rel + 1;
        }
    }

    Some((
        left as u32,
        top as u32,
        (right - left) as u32,
        (bottom - top) as u32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[(x * 7 % 256) as u8, (y * 5 % 256) as u8, 90, 255]);
            }
        }
        rgba
    }

    #[test]
    fn a_noisy_pixelate_fills_each_block_with_one_colour_off_its_average() {
        let rgba = gradient(40, 30);
        let out = redact_filter(
            &rgba,
            40,
            30,
            (4, 2, 24, 16),
            Redaction::NoisyPixelate,
            8.,
            7,
        )
        .unwrap();
        assert_eq!((out.width(), out.height()), (24, 16));
        for (bx, by) in [(0u32, 0u32), (8, 8), (16, 0)] {
            let first = *out.get_pixel(bx, by);
            for y in by..by + 8 {
                for x in bx..bx + 8 {
                    assert_eq!(*out.get_pixel(x, y), first);
                }
            }
            let mut sum = [0i32; 3];
            for y in by..by + 8 {
                for x in bx..bx + 8 {
                    let at = (((2 + y) * 40 + 4 + x) * 4) as usize;
                    for (total, value) in sum.iter_mut().zip(&rgba[at..at + 3]) {
                        *total += i32::from(*value);
                    }
                }
            }
            for (total, value) in sum.iter().zip(first.0.iter()) {
                let delta = i32::from(*value) - total / 64;
                assert!(delta.abs() <= REDACT_NOISE + REDACT_CHROMA_NOISE, "{delta}");
            }
            assert_eq!(first[3], 255);
        }
    }

    fn hue_offsets(pixel: &[u8]) -> (i32, i32) {
        let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(i32::from);
        (r - g, b - g)
    }

    #[test]
    fn every_redaction_keeps_the_colour_of_a_flat_region() {
        let source = [92u8, 82, 85, 255];
        let rgba: Vec<u8> = source.repeat(160 * 120);
        let want = hue_offsets(&source);
        let mut worst = 0;
        for (redaction, pixelate) in [
            (Redaction::NoisyPixelate, true),
            (Redaction::SecureBlur, false),
            (Redaction::Legacy, true),
            (Redaction::Legacy, false),
        ] {
            for (level, seed) in [(2., 1), (8., 7), (24., 11), (60., 42)] {
                let out = redact_region(
                    &rgba,
                    160,
                    120,
                    (10, 6, 137, 101),
                    redaction,
                    pixelate,
                    level,
                    seed,
                )
                .unwrap();
                let bound = if redaction == Redaction::Legacy {
                    1
                } else {
                    2 * REDACT_CHROMA_NOISE + 1
                };
                for pixel in out.as_raw().chunks_exact(4) {
                    let got = hue_offsets(pixel);
                    let shift = (got.0 - want.0)
                        .abs()
                        .max((got.1 - want.1).abs())
                        .max((got.0 - got.1 - want.0 + want.1).abs());
                    worst = worst.max(shift);
                    assert!(
                        shift <= bound,
                        "{redaction:?} level {level} seed {seed}: {pixel:?} from {source:?}"
                    );
                    assert_eq!(pixel[3], 255);
                }
            }
        }
        // Channels move apart by at most twice the colour noise (one bit of
        // rounding from the blur): 12 here, where the old noise reached 56.
        assert!(worst <= 2 * REDACT_CHROMA_NOISE + 1, "{worst}");
    }

    #[test]
    fn a_noisy_pixelate_keeps_the_channels_of_a_block_close() {
        let rgba = gradient(64, 48);
        let block = 8;
        let out = redact_filter(
            &rgba,
            64,
            48,
            (0, 0, 64, 48),
            Redaction::NoisyPixelate,
            8.,
            3,
        )
        .unwrap();
        for by in (0..48).step_by(block) {
            for bx in (0..64).step_by(block) {
                let mut sum = [0i32; 3];
                for y in by..by + block {
                    for x in bx..bx + block {
                        let at = (y * 64 + x) * 4;
                        for (total, value) in sum.iter_mut().zip(&rgba[at..at + 3]) {
                            *total += i32::from(*value);
                        }
                    }
                }
                let pixel = out.get_pixel(bx as u32, by as u32);
                let deltas: Vec<i32> = (0..3)
                    .map(|c| i32::from(pixel[c]) - sum[c] / (block * block) as i32)
                    .collect();
                let unclamped = (0..3).all(|c| pixel[c] != 0 && pixel[c] != 255);
                if unclamped {
                    let spread = deltas.iter().max().unwrap() - deltas.iter().min().unwrap();
                    assert!(
                        spread <= 2 * REDACT_CHROMA_NOISE,
                        "block ({bx},{by}) channels moved apart: {deltas:?}"
                    );
                }
            }
        }
    }

    /// Text sets the block size: the noise is the old kernel's full amount
    /// at the slider minimum and the default, for 11, 25 and 40 pt text at 1x
    /// and 2x (their measured ink heights). Only a level that makes the blocks
    /// larger than the text asks for calms it, in proportion.
    #[test]
    fn text_sized_blocks_get_the_full_noise() {
        for redaction in [Redaction::NoisyPixelate, Redaction::SecureBlur] {
            for text_height in [11, 21, 24, 46, 38, 74] {
                for level in [4., 17.4] {
                    assert_eq!(
                        redact_noise_amplitude(redaction, level, text_height),
                        REDACT_NOISE,
                        "{redaction:?} text {text_height} level {level}"
                    );
                }
            }
            // Flat ground: the level alone sets the blocks, full noise up to
            // 12 px blocks.
            for level in [4., 8., 12.] {
                assert_eq!(redact_noise_amplitude(redaction, level, 0), REDACT_NOISE);
            }
            // Larger levels: the level alone asks for half its blocks, so
            // never less than about half the noise.
            for level in (12..=400).map(f64::from) {
                let amplitude = redact_noise_amplitude(redaction, level, 0);
                assert!((REDACT_NOISE / 2 - 1..=REDACT_NOISE).contains(&amplitude));
            }
        }
        // The slider at its top over flat ground: blocks twice what the
        // level alone asks for, so half the noise.
        assert_eq!(redact_noise_amplitude(Redaction::NoisyPixelate, 50., 0), 14);
        assert!((0..256).all(|x| redact_noise(5, x, 1, 9).abs() <= 9));
        assert!((0..64).all(|x| redact_noise(5, x, 1, -5) == 0));
    }

    /// The colour noise is a chosen amount: changing it is a decision, not a
    /// side effect.
    #[test]
    fn the_colour_noise_amount_is_pinned() {
        assert_eq!(REDACT_CHROMA_NOISE, 6);
    }

    /// Text whose channels sum to its background's still gets colour noise:
    /// red minus green moves from seed to seed.
    #[test]
    fn a_coloured_block_gets_colour_noise() {
        let rgba: Vec<u8> = [158u8, 68, 158, 255].repeat(16 * 16);
        let difference: std::collections::HashSet<i32> = (0..64)
            .map(|seed| {
                let out = redact_filter(
                    &rgba,
                    16,
                    16,
                    (0, 0, 16, 16),
                    Redaction::NoisyPixelate,
                    16.,
                    seed,
                )
                .unwrap();
                let pixel = out.get_pixel(0, 0);
                i32::from(pixel[0]) - i32::from(pixel[1])
            })
            .collect();
        let spread = difference.iter().max().unwrap() - difference.iter().min().unwrap();
        assert!(spread >= REDACT_CHROMA_NOISE, "{difference:?}");
    }

    #[test]
    fn the_noise_is_stable_per_seed_and_differs_between_seeds() {
        let rgba = gradient(32, 32);
        let run = |seed| {
            redact_filter(
                &rgba,
                32,
                32,
                (0, 0, 32, 32),
                Redaction::NoisyPixelate,
                8.,
                seed,
            )
            .unwrap()
            .into_raw()
        };
        assert_eq!(run(1), run(1));
        assert_ne!(run(1), run(2));
        let spread: std::collections::HashSet<i32> = (0..64)
            .map(|x| redact_noise(3, x, 0, REDACT_NOISE))
            .collect();
        assert!(spread.len() > 16);
    }

    #[test]
    fn bgra_and_rgba_bytes_redact_to_the_same_colours() {
        let rgba = gradient(32, 32);
        let swap = |bytes: &[u8]| -> Vec<u8> {
            bytes
                .chunks_exact(4)
                .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
                .collect()
        };
        let bgra = swap(&rgba);
        for redaction in [Redaction::NoisyPixelate, Redaction::SecureBlur] {
            let run = |bytes: &[u8]| {
                redact_filter(bytes, 32, 32, (0, 0, 32, 32), redaction, 8., 9)
                    .unwrap()
                    .into_raw()
            };
            assert_eq!(swap(&run(&bgra)), run(&rgba), "{redaction:?}");
        }
    }

    #[test]
    fn a_secure_blur_leaves_no_block_edges_and_no_source_pixels() {
        let rgba = gradient(48, 48);
        let pixelated = redact_filter(
            &rgba,
            48,
            48,
            (0, 0, 48, 48),
            Redaction::NoisyPixelate,
            16.,
            5,
        )
        .unwrap();
        let secure =
            redact_filter(&rgba, 48, 48, (0, 0, 48, 48), Redaction::SecureBlur, 16., 5).unwrap();
        assert_eq!((secure.width(), secure.height()), (48, 48));
        assert_ne!(secure.as_raw(), pixelated.as_raw());
        assert_ne!(secure.as_raw().as_slice(), rgba.as_slice());
    }

    #[test]
    fn a_region_past_the_frame_is_refused() {
        let rgba = gradient(16, 16);
        assert!(
            redact_filter(
                &rgba,
                16,
                16,
                (10, 0, 10, 4),
                Redaction::NoisyPixelate,
                4.,
                1
            )
            .is_none()
        );
    }

    /// White with `lines` bands of dark glyph-like strokes, `line` rows tall
    /// and `gap` rows apart, starting at row `top`.
    fn text_like(width: u32, height: u32, top: u32, line: u32, gap: u32, lines: u32) -> Vec<u8> {
        let mut rgba = vec![255u8; (width * height * 4) as usize];
        for index in 0..lines {
            let start = top + index * (line + gap);
            for y in start..(start + line).min(height) {
                for x in (0..width).filter(|x| (x / 3 + y) % 4 == 0) {
                    let at = ((y * width + x) * 4) as usize;
                    rgba[at..at + 3].copy_from_slice(&[20, 20, 24]);
                }
            }
        }
        rgba
    }

    /// Text that differs from its background only in hue (the same channel
    /// sum) is measured like dark text, in either channel order.
    #[test]
    fn ink_height_sees_text_that_differs_only_in_colour() {
        let (width, height) = (120, 60);
        let dark = text_like(width, height, 6, 14, 8, 2);
        let recolour = |ink: [u8; 3], ground: [u8; 3]| -> Vec<u8> {
            dark.chunks_exact(4)
                .flat_map(|pixel| {
                    let [r, g, b] = if pixel[0] == 20 { ink } else { ground };
                    [r, g, b, 255]
                })
                .collect()
        };
        let want = ink_height(&dark, width as usize * 4, (0, 0, width, height));
        assert_eq!(want, 14);
        for (ink, ground) in [
            ([158, 68, 158], [128, 128, 128]),
            ([68, 158, 158], [128, 128, 128]),
            ([200, 100, 84], [128, 128, 128]),
            ([84, 100, 200], [128, 128, 128]),
        ] {
            let rgba = recolour(ink, ground);
            assert_eq!(
                ink_height(&rgba, width as usize * 4, (0, 0, width, height)),
                want,
                "{ink:?} on {ground:?}"
            );
        }
        // Faint text: one channel 16 apart (8 for green) is the least that
        // counts; less is taken for flat ground.
        for (ink, counts) in [
            ([128, 128, 144], true),
            ([128, 128, 143], false),
            ([144, 128, 128], true),
            ([128, 136, 128], true),
            ([128, 135, 128], false),
        ] {
            let rgba = recolour(ink, [128, 128, 128]);
            let measured = ink_height(&rgba, width as usize * 4, (0, 0, width, height));
            assert_eq!(measured, if counts { want } else { 0 }, "{ink:?}");
        }
    }

    /// A soft edge in two stages (a step, a smaller one, a step) still counts
    /// as the plain rule counts it: the faint rule never lowers a floor.
    #[test]
    fn a_two_stage_edge_keeps_its_height() {
        let row: [u8; 18] = [
            100, 100, 110, 114, 124, 124, 124, 124, 124, 124, 124, 124, 124, 114, 110, 100, 100,
            100,
        ];
        let rgba: Vec<u8> = (0..20)
            .flat_map(|_| row.iter().flat_map(|v| [*v, *v, *v, 255]))
            .collect();
        assert!(ink_height(&rgba, 18 * 4, (0, 0, 18, 20)) >= 20);
    }

    /// Faint strokes whose edges rise over two pixels in steps too small to
    /// count alone (8 on blue) are text.
    /// Neighbouring steps of opposite sign (up 10, down 8) never join into
    /// one edge: flat ground with that ripple is not text.
    #[test]
    fn opposite_steps_do_not_join() {
        let (width, height) = (60u32, 30u32);
        let profile = [128u8, 138, 130, 128];
        let rgba: Vec<u8> = (0..height)
            .flat_map(|_| (0..width).map(|x| profile[x as usize % profile.len()]))
            .flat_map(|blue| [128, 128, blue, 255])
            .collect();
        assert_eq!(
            ink_height(&rgba, width as usize * 4, (0, 0, width, height)),
            0
        );
    }

    #[test]
    fn a_smoothed_faint_stroke_counts() {
        let (width, height) = (60u32, 30u32);
        let profile = [128u8, 136, 144, 144, 136, 128];
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let blue = if (8..22).contains(&y) {
                    profile[x as usize % profile.len()]
                } else {
                    128
                };
                rgba.extend_from_slice(&[128, 128, blue, 255]);
            }
        }
        assert_eq!(
            ink_height(&rgba, width as usize * 4, (0, 0, width, height)),
            14
        );
    }

    #[test]
    fn ink_height_is_the_tallest_line_whatever_the_channel_order() {
        let rgba = text_like(120, 100, 10, 18, 9, 3);
        let stride = 120 * 4;
        assert_eq!(ink_height(&rgba, stride, (0, 0, 120, 100)), 18);
        let first = text_like(120, 100, 10, 18, 9, 1);
        let second = text_like(120, 100, 40, 30, 0, 1);
        let tall: Vec<u8> = first.iter().zip(&second).map(|(a, b)| *a.min(b)).collect();
        assert_eq!(ink_height(&tall, stride, (0, 0, 120, 100)), 30);
        let bgra: Vec<u8> = rgba
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect();
        assert_eq!(ink_height(&bgra, stride, (0, 0, 120, 100)), 18);
        assert_eq!(ink_height(&[200u8; 40 * 40 * 4], 160, (0, 0, 40, 40)), 0);
        let noise: Vec<u8> = (0..40 * 30 * 4u32)
            .map(|i| (i.wrapping_mul(37) % 251) as u8)
            .collect();
        assert_eq!(ink_height(&noise, 160, (0, 0, 40, 30)), 30);
        let ramp: Vec<u8> = (0..40 * 30u32)
            .flat_map(|i| [(i % 40 * 6) as u8, 90, 90, 255])
            .collect();
        assert_eq!(ink_height(&ramp, 160, (0, 0, 40, 30)), 0);
        let mut panel = text_like(120, 100, 10, 18, 9, 1);
        for y in 35..95 {
            for x in 0..60 {
                let at = ((y * 120 + x) * 4) as usize;
                panel[at..at + 3].copy_from_slice(&[30, 30, 34]);
            }
        }
        assert_eq!(ink_height(&panel, stride, (0, 0, 120, 100)), 18);

        let mut faint = vec![255u8; 160 * 100 * 4];
        let mut strokes = |rows: std::ops::Range<u32>, columns: std::ops::Range<u32>, grey: u8| {
            for y in rows {
                for x in columns.clone().filter(|x| (x / 3 + y) % 4 == 0) {
                    let at = ((y * 160 + x) * 4) as usize;
                    faint[at..at + 3].copy_from_slice(&[grey; 3]);
                }
            }
        };
        strokes(10..18, 0..40, 0);
        strokes(30..90, 50..150, 200);
        assert_eq!(ink_height(&faint, 160 * 4, (0, 0, 160, 100)), 60);

        let mut digit = vec![255u8; 100 * 80 * 4];
        for y in 10..70 {
            for x in 46..52 {
                let at = ((y * 100 + x) * 4) as usize;
                digit[at..at + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        assert_eq!(ink_height(&digit, 100 * 4, (0, 0, 100, 80)), 60);

        let mut wide = text_like(120, 100, 10, 18, 9, 1);
        for y in 35..95 {
            for x in 20..100 {
                let at = ((y * 120 + x) * 4) as usize;
                wide[at..at + 3].copy_from_slice(&[30, 30, 34]);
            }
        }
        assert_eq!(ink_height(&wide, stride, (0, 0, 120, 100)), 18);
        assert_eq!(ink_height(&rgba, stride, (0, 0, 0, 10)), 0);
    }

    #[test]
    fn the_floor_follows_the_text_and_lighter_levels_stay_lighter() {
        for redaction in [
            Redaction::NoisyPixelate,
            Redaction::SecureBlur,
            Redaction::Legacy,
        ] {
            for pixelate in [true, false] {
                let per_pixel = match (redaction, pixelate) {
                    (Redaction::NoisyPixelate, _) | (Redaction::Legacy, true) => {
                        REDACT_FLOOR_PIXELATE
                    }
                    (Redaction::SecureBlur, _) => REDACT_FLOOR_SECURE_BLUR,
                    (Redaction::Legacy, false) => REDACT_FLOOR_SMOOTH_BLUR,
                };
                let minimum = redact_level(redaction, pixelate, 4., 60);
                assert!(minimum >= 60. * per_pixel, "{redaction:?} {pixelate}");
                assert!(redact_level(redaction, pixelate, 1., 60) >= 60. * per_pixel);
                let mut previous = 0.;
                for level in [4., 6., 10., 16., 17.4, 24., 34., 46., 50.] {
                    let drawn = redact_level(redaction, pixelate, level, 60);
                    assert!(drawn > previous, "{redaction:?} {pixelate} {level}");
                    assert!(drawn >= level);
                    previous = drawn;
                }
                assert_eq!(redact_level(redaction, pixelate, 46., 4), 46.);
                assert_eq!(redact_level(redaction, pixelate, 4., 0), 4.);
            }
        }
    }

    #[test]
    fn a_larger_export_draws_the_preview_scaled() {
        for redaction in [
            Redaction::NoisyPixelate,
            Redaction::SecureBlur,
            Redaction::Legacy,
        ] {
            for (level, height) in [(4., 60), (20., 60), (46., 8), (17.4, 31)] {
                for scale in [2u32, 3] {
                    let preview = redact_level(redaction, false, level, height);
                    let export =
                        redact_level(redaction, false, level * f64::from(scale), height * scale);
                    assert!(
                        (export - preview * f64::from(scale)).abs() < 1e-9,
                        "{redaction:?} {level} {height}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_region_is_redacted_at_its_floor_not_the_chosen_level() {
        let (width, height) = (160u32, 90u32);
        let rgba = text_like(width, height, 20, 40, 10, 1);
        let region = (0, 0, width, height);
        for (redaction, pixelate) in [
            (Redaction::NoisyPixelate, true),
            (Redaction::SecureBlur, false),
            (Redaction::Legacy, false),
            (Redaction::Legacy, true),
        ] {
            let drawn = redact_level(redaction, pixelate, 4., 40);
            assert!(drawn > 4.);
            let out =
                redact_region(&rgba, width, height, region, redaction, pixelate, 4., 3).unwrap();
            let expected = if redaction == Redaction::Legacy {
                mask_filter(&rgba, width, height, region, pixelate, drawn)
            } else {
                redact_filter(&rgba, width, height, region, redaction, drawn, 3)
            }
            .unwrap();
            assert_eq!(out, expected, "{redaction:?} {pixelate}");
            let weak = if redaction == Redaction::Legacy {
                mask_filter(&rgba, width, height, region, pixelate, 4.)
            } else {
                redact_filter(&rgba, width, height, region, redaction, 4., 3)
            }
            .unwrap();
            assert_ne!(out, weak, "{redaction:?} {pixelate}");
        }
        assert!(
            redact_region(
                &rgba,
                width,
                height,
                (100, 0, 80, 10),
                Redaction::NoisyPixelate,
                true,
                4.,
                3
            )
            .is_none()
        );
        assert!(
            redact_region(
                &rgba[..16],
                width,
                height,
                region,
                Redaction::Legacy,
                true,
                4.,
                3
            )
            .is_none()
        );
    }

    #[test]
    fn the_legacy_redaction_is_the_original_pixelate() {
        let rgba = gradient(20, 20);
        let legacy =
            redact_filter(&rgba, 20, 20, (0, 0, 20, 20), Redaction::Legacy, 5., 9).unwrap();
        let original = mask_filter(&rgba, 20, 20, (0, 0, 20, 20), true, 5.).unwrap();
        assert_eq!(legacy.as_raw(), original.as_raw());
    }

    fn reference_pixelate(
        rgba: &[u8],
        frame_width: u32,
        (x0, y0, width, height): (u32, u32, u32, u32),
        block: u32,
    ) -> Vec<u8> {
        let source = image::imageops::crop_imm(
            &image::RgbaImage::from_raw(
                frame_width,
                (rgba.len() / 4) as u32 / frame_width,
                rgba.to_vec(),
            )
            .unwrap(),
            x0,
            y0,
            width,
            height,
        )
        .to_image();
        let small = image::imageops::resize(
            &source,
            (width / block).max(1),
            (height / block).max(1),
            image::imageops::FilterType::Nearest,
        );
        image::imageops::resize(&small, width, height, image::imageops::FilterType::Nearest)
            .into_raw()
    }

    fn reference_blur(
        rgba: &[u8],
        frame_width: u32,
        (x0, y0, width, height): (u32, u32, u32, u32),
        level: f64,
    ) -> Vec<u8> {
        let stride = frame_width as usize * 4;
        let mut copied = Vec::with_capacity(width as usize * height as usize * 4);
        for row in 0..height {
            let start = (y0 + row) as usize * stride + x0 as usize * 4;
            copied.extend_from_slice(&rgba[start..start + width as usize * 4]);
        }
        let source = image::RgbaImage::from_raw(width, height, copied).unwrap();
        let factor = ((level / 4.).round() as u32).max(2);
        let small = image::imageops::resize(
            &source,
            (width / factor).max(1),
            (height / factor).max(1),
            image::imageops::FilterType::Triangle,
        );
        image::imageops::resize(&small, width, height, image::imageops::FilterType::Triangle)
            .into_raw()
    }

    fn assert_blur_matches(
        rgba: &[u8],
        frame_width: u32,
        frame_height: u32,
        region: (u32, u32, u32, u32),
        level: f64,
    ) {
        let actual = mask_filter(rgba, frame_width, frame_height, region, false, level)
            .unwrap()
            .into_raw();
        let expected = reference_blur(rgba, frame_width, region, level);
        assert_eq!(actual.len(), expected.len());
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut mismatches = 0usize;
        let mut first = None;
        for (index, (&got, &want)) in actual.iter().zip(expected.iter()).enumerate() {
            let delta = got.abs_diff(want);
            if delta == 0 {
                continue;
            }
            mismatches += 1;
            sum += u64::from(delta);
            if delta > max {
                max = delta;
            }
            if first.is_none() {
                first = Some((index, got, want));
            }
        }
        assert_eq!(
            max,
            0,
            "{region:?} level {level}: max {max} mismatches {mismatches} mean {} first {first:?}",
            if actual.is_empty() {
                0.0
            } else {
                sum as f64 / actual.len() as f64
            }
        );
    }

    #[test]
    fn triangle_upscaling_keeps_only_contributing_pixels() {
        for (input, output) in [(1, 8), (4, 8), (7, 21), (13, 37)] {
            let axis = triangle_axis(input, output);
            assert!(axis.max_taps <= 2);
            for (&at, &count) in axis.offset.iter().zip(&axis.count) {
                assert!(matches!(count, 1 | 2));
                assert!(!axis.weights[at..at + count as usize].contains(&0.0));
            }
        }
    }

    #[test]
    fn blur_matches_triangle_resize_across_sizes_levels_and_odd_dimensions() {
        let levels = [0.5, 1.0, 2.2, 4.0, 7.5, 8.0, 15.9, 16.0, 18.0, 40.0, 100.0];
        for (width, height) in [
            (1u32, 1u32),
            (1, 2),
            (2, 1),
            (2, 3),
            (3, 5),
            (5, 3),
            (7, 13),
            (8, 8),
            (15, 17),
            (16, 9),
            (31, 33),
            (33, 31),
            (63, 65),
            (64, 48),
            (100, 1),
            (1, 100),
            (127, 81),
        ] {
            let rgba: Vec<u8> = (0..width * height * 4)
                .map(|i| (i.wrapping_mul(37).wrapping_add(19) % 251) as u8)
                .collect();
            for level in levels {
                assert_blur_matches(&rgba, width, height, (0, 0, width, height), level);
            }
        }

        let (frame_width, frame_height) = (80u32, 60u32);
        let rgba: Vec<u8> = (0..frame_width * frame_height * 4)
            .map(|i| (i.wrapping_mul(91) % 251) as u8)
            .collect();
        for region in [
            (0, 0, 80, 60),
            (3, 5, 17, 13),
            (7, 2, 13, 29),
            (4, 4, 0, 9),
            (4, 4, 9, 0),
            (0, 0, 1, 1),
            (11, 9, 63, 41),
            (20, 15, 15, 17),
        ] {
            for level in levels {
                assert_blur_matches(&rgba, frame_width, frame_height, region, level);
            }
        }

        let (width, height) = (400u32, 300u32);
        let rgba: Vec<u8> = (0..width * height * 4)
            .map(|i| (i.wrapping_mul(31) % 251) as u8)
            .collect();
        for level in [8.0, 16.0, 40.0] {
            assert_blur_matches(&rgba, width, height, (0, 0, width, height), level);
        }
    }

    #[test]
    fn blur_matches_triangle_resize_for_full_byte_range() {
        let levels = [0.5, 1.0, 2.2, 4.0, 7.5, 8.0, 15.9, 16.0, 18.0, 40.0, 100.0];
        for (width, height) in [(17u32, 19u32), (31, 33), (64, 48)] {
            let rgba = full_range_rgba(width, height);
            assert!(rgba.contains(&0) && rgba.contains(&255));
            for level in levels {
                assert_blur_matches(&rgba, width, height, (0, 0, width, height), level);
            }
        }

        let (frame_width, frame_height) = (80u32, 60u32);
        let rgba = full_range_rgba(frame_width, frame_height);
        let region = (3u32, 5u32, 17u32, 13u32);
        let cropped = copy_region(&rgba, frame_width as usize * 4, region);
        assert!(cropped.contains(&0) && cropped.contains(&255));
        for level in levels {
            assert_blur_matches(&rgba, frame_width, frame_height, region, level);
        }

        for fill in [0u8, 255u8] {
            let (width, height) = (32u32, 24u32);
            let rgba = vec![fill; width as usize * height as usize * 4];
            for level in [8.0, 16.0, 40.0] {
                assert_blur_matches(&rgba, width, height, (0, 0, width, height), level);
            }
        }
    }

    fn full_range_rgba(width: u32, height: u32) -> Vec<u8> {
        (0..width as usize * height as usize)
            .flat_map(|i| {
                let channel = (i % 256) as u8;
                [
                    channel,
                    255 - channel,
                    channel.wrapping_mul(3),
                    if i % 2 == 0 { 0 } else { 255 },
                ]
            })
            .collect()
    }

    #[test]
    fn quantize_channel_matches_clamped_round() {
        let expected = |value: f32| value.clamp(0.0, 255.0).round() as u8;
        let mut values = vec![f32::NAN];
        for n in 0..255 {
            let half = n as f32 + 0.5;
            values.extend([half.next_down(), half, half.next_up()]);
        }
        for n in 0..=255 {
            let integer = n as f32;
            values.extend([integer.next_down(), integer, integer.next_up()]);
        }
        for value in [
            0.5,
            1.5,
            127.5,
            254.5,
            -0.0,
            -0.1,
            -0.5,
            -1.0,
            -1.5,
            -127.5,
            -255.0,
            -1000.0,
            f32::NEG_INFINITY,
            255.5,
            256.0,
            256.5,
            1000.0,
            f32::INFINITY,
        ] {
            values.extend([value.next_down(), value, value.next_up()]);
        }
        for value in values {
            assert_eq!(quantize_channel(value), expected(value), "{value:?}");
        }
    }

    #[test]
    fn pixelate_matches_two_nearest_resizes() {
        let (frame_width, frame_height) = (61u32, 47u32);
        let rgba: Vec<u8> = (0..frame_width * frame_height * 4)
            .map(|i| (i.wrapping_mul(37) % 251) as u8)
            .collect();
        for region in [
            (0, 0, 61, 47),
            (3, 5, 1, 1),
            (4, 4, 0, 9),
            (4, 4, 9, 0),
            (7, 2, 13, 29),
            (60, 0, 1, 47),
            (10, 11, 50, 36),
        ] {
            for level in [1., 2., 2.6, 3., 7., 16., 40., 100.] {
                let block = (f64::round(level) as u32).max(2);
                let actual =
                    mask_filter(&rgba, frame_width, frame_height, region, true, level).unwrap();
                assert_eq!(actual.dimensions(), (region.2, region.3));
                assert_eq!(
                    actual.into_raw(),
                    reference_pixelate(&rgba, frame_width, region, block),
                    "{region:?} at {level}"
                );
            }
        }
    }

    fn reference_blit(
        dst: &mut [u8],
        dst_size: (u32, u32),
        src: &[u8],
        src_size: (u32, u32),
        offset: (i64, i64),
    ) {
        for y in 0..src_size.1 {
            for x in 0..src_size.0 {
                let dx = i64::from(x) + offset.0;
                let dy = i64::from(y) + offset.1;
                if dx < 0 || dy < 0 || dx >= i64::from(dst_size.0) || dy >= i64::from(dst_size.1) {
                    continue;
                }
                let source = (y as usize * src_size.0 as usize + x as usize) * 4;
                let target = (dy as usize * dst_size.0 as usize + dx as usize) * 4;
                blend_pixel_over(
                    &mut dst[target..target + 4],
                    src[source..source + 4].try_into().unwrap(),
                );
            }
        }
    }

    #[test]
    fn uniform_backdrops_match_scalar_source_over() {
        // Widths either side of the four-pixel block stride the opaque
        // backdrop path copies through.
        for width in [1, 3, 4, 5, 7, 8, 15, 16, 17, 31, 32, 33] {
            let size = (width, 3);
            let src: Vec<u8> = (0..width * 3)
                .flat_map(|i| {
                    [
                        i as u8,
                        (i * 17) as u8,
                        (i * 29) as u8,
                        match i % 5 {
                            0 => 0,
                            1 => 255,
                            2 => 128,
                            3 => 1,
                            _ => 254,
                        },
                    ]
                })
                .collect();
            // The export canvas is either cleared to zero or filled with
            // white, so both uniform backdrops are the real-world cases.
            for backdrop in [
                [0, 0, 0, 0],
                [255, 255, 255, 255],
                [11, 22, 33, 255],
                [11, 22, 33, 0],
                [11, 22, 33, 128],
            ] {
                for stray in [None, Some(0usize), Some(1), Some(4), Some(7)] {
                    let mut initial: Vec<u8> = (0..width * 3).flat_map(|_| backdrop).collect();
                    // A single differing alpha must drop the row out of the
                    // uniform fast paths and back onto the general blend.
                    if let Some(index) = stray
                        && let Some(pixel) = initial.chunks_exact_mut(4).nth(index)
                    {
                        pixel[3] = 97;
                    }
                    let mut expected = initial.clone();
                    let mut actual = initial;
                    reference_blit(&mut expected, size, &src, size, (0, 0));
                    blit_over_offset(&mut actual, size, &src, size, (0, 0));
                    assert_eq!(actual, expected, "{width}, {backdrop:?}, {stray:?}");
                }
            }
        }
    }

    #[test]
    fn clipped_blits_match_scalar_source_over() {
        for width in [0, 1, 3, 4, 5, 15, 16, 17, 31, 32, 33] {
            let src_size = (width, 4);
            let dst_size = (19, 7);
            for alpha in [0, 128, 255] {
                let mut src: Vec<u8> = (0..width * 4)
                    .flat_map(|i| [i as u8, (i * 17) as u8, (i * 29) as u8, alpha])
                    .collect();
                for mixed in [false, true] {
                    if mixed {
                        for (i, pixel) in src.chunks_exact_mut(4).enumerate() {
                            pixel[3] = i.wrapping_mul(71) as u8;
                        }
                    }
                    for x in [-34, -17, -1, 0, 1, 18, 19, 34] {
                        for y in [-5, -1, 0, 1, 6, 7] {
                            let initial: Vec<u8> = (0..19 * 7)
                                .flat_map(|i| [31, 127, 231, (i * 43) as u8])
                                .collect();
                            let mut expected = initial.clone();
                            let mut actual = initial;
                            reference_blit(&mut expected, dst_size, &src, src_size, (x, y));
                            blit_over_offset(&mut actual, dst_size, &src, src_size, (x, y));
                            assert_eq!(
                                actual, expected,
                                "{src_size:?}, {alpha}, {mixed}, {x}, {y}"
                            );
                            if x >= 0 && y >= 0 {
                                let region =
                                    image::RgbaImage::from_raw(width, 4, src.clone()).unwrap();
                                let mut actual: Vec<u8> = (0..19 * 7)
                                    .flat_map(|i| [31, 127, 231, (i * 43) as u8])
                                    .collect();
                                blit_over(&mut actual, dst_size, &region, (x as u32, y as u32));
                                assert_eq!(actual, expected);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn opaque_row_fast_path_respects_every_alpha_byte() {
        let size = (33, 2);
        for changed in 0..66 {
            let mut src = vec![255; 33 * 2 * 4];
            src[changed * 4 + 3] = 127;
            let mut expected = vec![61; src.len()];
            let mut actual = expected.clone();
            reference_blit(&mut expected, size, &src, size, (0, 0));
            blit_over_offset(&mut actual, size, &src, size, (0, 0));
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn blits_outside_the_canvas_do_not_touch_buffers() {
        for offset in [(i64::MIN, 0), (i64::MAX, 0), (0, i64::MIN), (0, i64::MAX)] {
            blit_over_offset(&mut [], (1, 1), &[], (1, 1), offset);
        }
        blit_over_offset(&mut [], (0, 0), &[], (0, 0), (0, 0));
    }

    fn reference_flatten(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![255; rgba.len()];
        blit_over_offset(&mut out, (width, height), rgba, (width, height), (0, 0));
        out
    }

    #[test]
    fn white_flatten_matches_source_over_for_every_channel_and_alpha() {
        let rgba: Vec<u8> = (0..=255u8)
            .flat_map(|alpha| {
                (0..=255u8).flat_map(move |channel| {
                    [channel, 255 - channel, channel.wrapping_mul(17), alpha]
                })
            })
            .collect();
        assert_eq!(
            flatten_onto_white(&rgba),
            reference_flatten(&rgba, 256, 256)
        );
    }

    #[test]
    fn opacity_check_matches_individual_alpha_bytes_at_block_boundaries() {
        for length in 0..130 {
            let opaque = vec![255; length];
            assert!(is_opaque(&opaque));
            assert!(!has_translucent_pixel(&opaque));
            for changed_byte in 0..length {
                let mut rgba = opaque.clone();
                rgba[changed_byte] = 127;
                let expected = rgba.iter().skip(3).step_by(4).all(|&alpha| alpha == 255);
                assert_eq!(is_opaque(&rgba), expected);
                assert_eq!(has_translucent_pixel(&rgba), !expected);
            }
        }
    }

    #[test]
    fn flattening_an_opaque_canvas_is_the_identity() {
        let rgba = vec![10, 20, 30, 255, 40, 50, 60, 255];
        assert_eq!(flatten_onto_white(&rgba), rgba);
    }

    #[test]
    fn premultiply_roundtrip_is_exact_for_opaque_pixels() {
        let mut rgba = vec![13, 200, 91, 255, 1, 2, 3, 0];
        premultiply(&mut rgba);
        demultiply(&mut rgba);
        assert_eq!(rgba, vec![13, 200, 91, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn mask_filter_returns_the_region_size_and_rejects_short_frames() {
        let rgba: Vec<u8> = (0..16u32 * 12 * 4).map(|value| value as u8).collect();
        for pixelate in [false, true] {
            let filtered = mask_filter(&rgba, 16, 12, (2, 3, 9, 7), pixelate, 8.).unwrap();
            assert_eq!(filtered.dimensions(), (9, 7));
        }
        assert!(mask_filter(&rgba[..10], 16, 12, (0, 0, 1, 1), true, 8.).is_none());
        assert!(mask_filter(&rgba, 0, 12, (0, 0, 1, 1), true, 8.).is_none());
        assert!(mask_filter(&rgba, 16, 12, (12, 0, 8, 4), true, 8.).is_none());
        assert!(mask_filter(&rgba, 16, 12, (0, 10, 4, 5), false, 8.).is_none());
    }

    #[test]
    fn ink_height_matches_reference_across_patterns() {
        fn ref_row_crosses(row: &[u8], signal: fn(&[u8]) -> i32, faint: bool) -> bool {
            let width = row.len() / 4;
            let (mut edges, mut last) = (0, 0i8);
            let mut first: Option<(usize, i8)> = None;
            let mut band = None;
            let mut previous = signal(&row[..4]);
            let mut last_step = 0i32;
            for (x, pixel) in row.chunks_exact(4).enumerate().skip(1) {
                let value = signal(pixel);
                let step = value - previous;
                let edge = if !faint {
                    if step.abs() >= INK_MIN_STEP { step } else { 0 }
                } else if step.abs() >= INK_FAINT_STEP {
                    step
                } else if step.signum() == last_step.signum()
                    && step.abs() >= INK_HALF_STEP
                    && last_step.abs() >= INK_HALF_STEP
                {
                    step + last_step
                } else {
                    0
                };
                let sign = edge.signum() as i8;
                if sign != 0 && sign != last {
                    edges += 1;
                    match first {
                        None => first = Some((x, sign)),
                        Some((at, opening)) if edges == 2 && opening != sign => band = Some(x - at),
                        _ => {}
                    }
                }
                last = sign;
                last_step = step;
                previous = value;
            }
            let stroke = edges == 2 && band.is_some_and(|band| band * 2 <= width);
            edges >= INK_MIN_EDGES || stroke
        }

        fn ref_ink_height(
            rgba: &[u8],
            stride: usize,
            (x0, y0, width, height): (u32, u32, u32, u32),
        ) -> u32 {
            if width < 2 || height == 0 {
                return 0;
            }
            let signals: [fn(&[u8]) -> i32; 3] = [
                |p| i32::from(p[0]) + i32::from(p[1]) + i32::from(p[2]),
                |p| 2 * i32::from(p[1]) - i32::from(p[0]) - i32::from(p[2]),
                |p| i32::from(p[0]) - i32::from(p[2]),
            ];
            let start = x0 as usize * 4;
            let end = start + width as usize * 4;
            signals
                .iter()
                .map(|signal| {
                    let (mut longest, mut run) = (0u32, 0u32);
                    for y in y0..y0 + height {
                        let row = &rgba[y as usize * stride..][start..end];
                        let crosses = ref_row_crosses(row, *signal, false)
                            || ref_row_crosses(row, *signal, true);
                        run = if crosses { run + 1 } else { 0 };
                        longest = longest.max(run);
                    }
                    longest
                })
                .max()
                .unwrap_or(0)
        }

        let (w, h) = (64u32, 48u32);
        let mut state = 0x1234_5678_u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };
        for case in 0..16 {
            let mut rgba = vec![120u8; (w * h * 4) as usize];
            match case % 4 {
                0 => {}
                1 => {
                    for y in 10..22 {
                        for x in 12..16 {
                            let off = ((y * w + x) * 4) as usize;
                            rgba[off] = 132;
                            rgba[off + 1] = 112;
                            rgba[off + 2] = 120;
                        }
                    }
                }
                2 => {
                    for y in 4..18 {
                        for x in 20..24 {
                            let off = ((y * w + x) * 4) as usize;
                            rgba[off..off + 3].copy_from_slice(&[120, 120, 145]);
                        }
                    }
                }
                _ => {
                    for b in &mut rgba {
                        *b = next();
                    }
                }
            }
            let region = (4, 2, 52, 40);
            assert_eq!(
                ink_height(&rgba, w as usize * 4, region),
                ref_ink_height(&rgba, w as usize * 4, region),
                "case {case}"
            );
        }
    }

    #[test]
    fn content_bounds_matches_scalar_across_widths_and_edges() {
        fn reference(
            rgba: &[u8],
            (w, h): (u32, u32),
            bg: [u8; 4],
            threshold: u8,
        ) -> Option<(u32, u32, u32, u32)> {
            let (mut left, mut top, mut right, mut bottom) = (w, h, 0u32, 0u32);
            for y in 0..h {
                for x in 0..w {
                    let off = ((y * w + x) * 4) as usize;
                    if (0..4).any(|c| rgba[off + c].abs_diff(bg[c]) > threshold) {
                        left = left.min(x);
                        top = top.min(y);
                        right = right.max(x + 1);
                        bottom = bottom.max(y + 1);
                    }
                }
            }
            (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
        }

        let bg = [30u8, 40, 50, 255];
        assert_eq!(content_bounds(&[], (0, 0), bg, 24), None);
        for w in 1u32..=40 {
            let mut rgba: Vec<u8> = (0..w * 3).flat_map(|_| bg).collect();
            assert_eq!(content_bounds(&rgba, (w, 3), bg, 24), None);

            let mid = ((w + w / 2) * 4) as usize;
            rgba[mid..mid + 4].copy_from_slice(&[54, 16, 74, 231]);
            assert_eq!(content_bounds(&rgba, (w, 3), bg, 24), None);

            let end = ((2 * w + (w - 1)) * 4) as usize;
            rgba[end..end + 4].copy_from_slice(&[30, 40, 50, 230]);
            assert_eq!(
                content_bounds(&rgba, (w, 3), bg, 24),
                reference(&rgba, (w, 3), bg, 24)
            );
        }
    }

    #[test]
    fn crop_or_expand_matches_pixel_copy_across_overlaps() {
        let (sw, sh) = (23u32, 17u32);
        let src = gradient(sw, sh);
        for fill in [[0, 0, 0, 0], [12, 34, 56, 255]] {
            for rect in [
                (0, 0, 23, 17),
                (4, 3, 12, 9),
                (-5, -4, 33, 25),
                (-3, 5, 15, 18),
                (10, -2, 20, 12),
                (50, 50, 10, 10),
                (-50, -50, 8, 8),
                (5, 5, 0, 0),
            ] {
                let (ow, oh, actual) = crop_or_expand(&src, (sw, sh), rect, fill);
                let (ew, eh) = (rect.2.max(1), rect.3.max(1));
                assert_eq!((ow, oh), (ew, eh));
                let mut expected: Vec<u8> = (0..ew * eh).flat_map(|_| fill).collect();
                for sy in 0..sh {
                    let dy = i64::from(sy) - rect.1;
                    if dy < 0 || dy >= i64::from(eh) {
                        continue;
                    }
                    for sx in 0..sw {
                        let dx = i64::from(sx) - rect.0;
                        if dx < 0 || dx >= i64::from(ew) {
                            continue;
                        }
                        let so = ((sy * sw + sx) * 4) as usize;
                        let doff = ((dy as u32 * ew + dx as u32) * 4) as usize;
                        expected[doff..doff + 4].copy_from_slice(&src[so..so + 4]);
                    }
                }
                assert_eq!(actual, expected, "fill={fill:?} rect={rect:?}");
            }
        }
    }
}
