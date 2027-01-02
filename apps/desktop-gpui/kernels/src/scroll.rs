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
        for (src, dst) in input
            .as_chunks::<4>()
            .0
            .iter()
            .zip(output.as_chunks_mut::<4>().0)
        {
            dst.copy_from_slice(&[src[2], src[1], src[0], 255]);
        }
    }
    Some(rgba)
}

pub fn transpose_rgba(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    transpose::<4>(rgba, width, height)
}

pub fn transpose_rgb(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    transpose::<3>(rgb, width, height)
}

fn transpose<const N: usize>(bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; bytes.len()];
    if width == 0 || height == 0 {
        return out;
    }
    let pixels = width.checked_mul(height).unwrap();
    let source = &bytes.as_chunks::<N>().0[..pixels];
    let target = &mut out.as_chunks_mut::<N>().0[..pixels];
    const BLOCK: usize = 32;
    for (block, rows) in source.chunks(width * height.min(BLOCK)).enumerate() {
        for (x, column) in target.chunks_exact_mut(height).enumerate() {
            let stripe = &mut column[block * BLOCK..];
            for (dest, pixel) in stripe.iter_mut().zip(rows[x..].iter().step_by(width)) {
                *dest = *pixel;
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
    // Short bins do not amortize the packed loop on x86-64.
    if cfg!(target_arch = "x86_64") && line.len() / 4 >= PROFILE_BINS * 16 {
        return profile_with(line, |pixel| {
            let rgba = u32::from_le_bytes(*pixel);
            let red = rgba & 255;
            let green = (rgba >> 8) & 255;
            let blue = (rgba >> 16) & 255;
            red * 2 + green * 5 + blue
        });
    }
    profile_with(line, |pixel| {
        pixel[0] as u32 * 2 + pixel[1] as u32 * 5 + pixel[2] as u32
    })
}

fn profile_with(line: &[u8], weighted: impl Fn(&[u8; 4]) -> u32) -> Profile {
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
            sum += weighted(pixel) >> 3;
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
    fn brightness_matches_the_scalar_profile_at_lane_and_bin_boundaries() {
        for width in [0, 1, 31, 32, 33, 319, 511, 512, 513, 601, 1920, 3841] {
            let line: Vec<u8> = (0..width)
                .flat_map(|x| {
                    [
                        (x * 7) as u8,
                        (x * 13 + 3) as u8,
                        (x * 29) as u8,
                        (255 - x % 256) as u8,
                    ]
                })
                .collect();
            let mut expected = [0; PROFILE_BINS];
            for (bin, value) in expected.iter_mut().enumerate() {
                let start = bin * width / PROFILE_BINS;
                let end = ((bin + 1) * width / PROFILE_BINS).max(start + 1).min(width);
                if start < end {
                    let sum: u32 = (start..end)
                        .map(|x| {
                            let p = &line[x * 4..];
                            (2 * u32::from(p[0]) + 5 * u32::from(p[1]) + u32::from(p[2])) / 8
                        })
                        .sum();
                    *value = (sum / (end - start) as u32) as u8;
                }
            }
            assert_eq!(profile_line(&line), expected, "width {width}");
        }
    }

    #[test]
    #[ignore = "manual scrolling capture row benchmark"]
    fn benchmark_scroll_rows() {
        for width in [320, 601, 1920, 3840] {
            let frame: Vec<_> = (0..width * 4 * 1024usize)
                .map(|i| ((i * 17) ^ (i / 7)) as u8)
                .collect();
            let mut times = [0; 21];
            for sample in &mut times {
                let start = std::time::Instant::now();
                for row in frame.chunks_exact(width * 4) {
                    std::hint::black_box(describe_line(std::hint::black_box(row)));
                }
                *sample = start.elapsed().as_micros();
            }
            times.sort_unstable();
            eprintln!("{width}x1024 row signatures {} us", times[10]);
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
}
