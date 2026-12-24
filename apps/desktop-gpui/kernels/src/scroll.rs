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
    let mut rgba = vec![0; row_bytes.checked_mul(height)?];
    for (input, output) in bytes.chunks(stride).zip(rgba.chunks_exact_mut(row_bytes)) {
        for (src, dst) in input[..row_bytes]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(output.as_chunks_mut::<4>().0)
        {
            let px = u32::from_le_bytes(*src);
            let out = ((px & 0x00ff_0000) >> 16)
                | (px & 0x0000_ff00)
                | ((px & 0x0000_00ff) << 16)
                | 0xff00_0000;
            *dst = out.to_le_bytes();
        }
    }
    Some(rgba)
}

pub fn transpose_rgba(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    transpose_col::<4>(rgba, width, height)
}

pub fn transpose_rgb(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    transpose_row::<3>(rgb, width, height)
}

const RGBA_BLOCK: usize = 16;
const RGB_BLOCK: usize = 32;

fn transpose_col<const N: usize>(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; bytes.len()];
    if width == 0 || height == 0 {
        return out;
    }
    let pixels = width.checked_mul(height).unwrap();
    let source = &bytes.as_chunks::<N>().0[..pixels];
    let target = &mut out.as_chunks_mut::<N>().0[..pixels];
    for y0 in (0..height).step_by(RGBA_BLOCK) {
        let y_end = y0.saturating_add(RGBA_BLOCK).min(height);
        for x0 in (0..width).step_by(RGBA_BLOCK) {
            let x_end = x0.saturating_add(RGBA_BLOCK).min(width);
            for x in x0..x_end {
                let col = &mut target[x * height + y0..x * height + y_end];
                for (dy, dest) in col.iter_mut().enumerate() {
                    *dest = source[(y0 + dy) * width + x];
                }
            }
        }
    }
    out
}

fn transpose_row<const N: usize>(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; bytes.len()];
    if width == 0 || height == 0 {
        return out;
    }
    let pixels = width.checked_mul(height).unwrap();
    let source = &bytes.as_chunks::<N>().0[..pixels];
    let target = &mut out.as_chunks_mut::<N>().0[..pixels];
    for y0 in (0..height).step_by(RGB_BLOCK) {
        let y_end = y0.saturating_add(RGB_BLOCK).min(height);
        for x0 in (0..width).step_by(RGB_BLOCK) {
            let x_end = x0.saturating_add(RGB_BLOCK).min(width);
            for y in y0..y_end {
                let row = &source[y * width + x0..y * width + x_end];
                for (dx, &pixel) in row.iter().enumerate() {
                    target[(x0 + dx) * height + y] = pixel;
                }
            }
        }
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
    fn opaque_rgba_and_transpose_preserve_edge_shapes_and_trailing_bytes() {
        for (w, h, pad) in [(1, 1, 0), (3, 5, 0), (7, 9, 4), (33, 35, 8)] {
            let stride = w * 4 + pad;
            let data: Vec<u8> = (0..stride * (h - 1) + w * 4)
                .map(|i: usize| (i.wrapping_mul(37) + 5) as u8)
                .collect();
            let mut expected = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                for px in data[row * stride..row * stride + w * 4].as_chunks::<4>().0 {
                    expected.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            assert_eq!(opaque_rgba(&data, w, h, stride).unwrap(), expected);
        }

        for (w, h) in [(1, 65), (33, 1), (31, 32), (65, 67)] {
            let rgba: Vec<u8> = (0..w * h * 4 + 2)
                .map(|i: usize| (i.wrapping_mul(19) + 3) as u8)
                .collect();
            let mut expected = vec![0u8; rgba.len()];
            for x in 0..w {
                for y in 0..h {
                    let s = (y * w + x) * 4;
                    let d = (x * h + y) * 4;
                    expected[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
                }
            }
            assert_eq!(transpose_rgba(&rgba, w, h), expected);
        }
    }

    #[test]
    #[should_panic]
    fn transpose_rgba_rejects_short_buffer_without_wrapping() {
        let _ = transpose_rgba(&[0; 16], usize::MAX / 2, 2);
    }
}
