//! AVX2 version of the swscale bicubic path for packed RGB shrunk by exactly
//! 3:2 into 4:2:0, such as a 1920×1080 screen recorded at 1280×720.
//!
//! It applies the filter swscale builds for `SWS_BICUBIC` (B = 0, C = 0.6,
//! widened by the ratio), so the picture stays the one swscale makes. At 3:2
//! that filter has only two phases, and one is the other reversed.

use std::arch::x86_64::*;

use ffmpeg::format::Pixel;
use ffmpeg::frame;

/// Weights of source pixels `3i - 2 ..= 3i + 3` for output `2i`, in 1/16384.
/// Output `2i + 1` uses them reversed on `3i - 1 ..= 3i + 4`.
const LUMA_TAPS: [i16; 6] = [-819, 1568, 10_265, 6_281, -759, -152];

/// Vertical chroma is a 3:1 shrink centred on row `3i + 1`. The weights three
/// rows away are zero, which leaves nine rows and one spare slot.
const CHROMA_ROWS: [isize; 10] = [-5, -4, -2, -1, 0, 0, 1, 2, 4, 5];
const CHROMA_TAPS: [i16; 10] = [-243, -485, 1_901, 4_288, 5_462, 0, 4_288, 1_901, -485, -243];

const TAP_BITS: i32 = 14;
/// Fraction bits kept between passes. Bicubic overshoot still fits `i16`.
const ROW_BITS: i32 = 6;
const OUT_SHIFT: i32 = TAP_BITS + ROW_BITS;

/// Rows held at once. One output step reads `3i - 4 ..= 3i + 6`.
const RING: usize = 12;
/// Spare samples around a row, for the repeated edge and vector overrun.
const PAD: usize = 32;

/// Full range RGB to limited range BT.709 in 1/32768, without the offsets.
const Y_RGB: [i16; 3] = [5_983, 20_127, 2_032];
const CB_RGB: [i16; 3] = [-3_298, -11_094, 14_392];
const CR_RGB: [i16; 3] = [14_392, -13_072, -1_320];

/// Converts `src` into `dst` when this kernel covers the pair. Returns `false`
/// with `dst` untouched otherwise.
pub(crate) fn try_convert(src: &frame::Video, dst: &mut frame::Video) -> bool {
    let bgr = match src.format() {
        Pixel::BGRA | Pixel::BGRZ => true,
        Pixel::RGBA | Pixel::RGBZ => false,
        _ => return false,
    };
    let nv12 = match dst.format() {
        Pixel::YUV420P => false,
        Pixel::NV12 => true,
        _ => return false,
    };
    let (src_w, src_h) = (src.width() as usize, src.height() as usize);
    let (dst_w, dst_h) = (dst.width() as usize, dst.height() as usize);
    // Chroma is halved before its own 3:2 step, so the width needs a multiple
    // of 4. Below the length of the filter swscale shortens it.
    if dst_w < 16
        || dst_h < 16
        || !dst_w.is_multiple_of(4)
        || !dst_h.is_multiple_of(2)
        || src_w * 2 != dst_w * 3
        || src_h * 2 != dst_h * 3
        || !std::arch::is_x86_feature_detected!("avx2")
    {
        return false;
    }

    let (chroma_w, chroma_h) = (dst_w / 2, dst_h / 2);
    let fits = |frame: &frame::Video, plane: usize, row_bytes: usize, rows: usize| {
        // SAFETY: `plane` is below the plane count of the checked formats.
        let linesize = unsafe { (*frame.as_ptr()).linesize[plane] };
        linesize > 0
            && linesize as usize >= row_bytes
            && linesize as usize * (rows - 1) + row_bytes <= frame.data(plane).len()
    };
    let chroma_fits = if nv12 {
        fits(dst, 1, dst_w, chroma_h)
    } else {
        fits(dst, 1, chroma_w, chroma_h) && fits(dst, 2, chroma_w, chroma_h)
    };
    if !fits(src, 0, src_w * 4, src_h) || !fits(dst, 0, dst_w, dst_h) || !chroma_fits {
        return false;
    }

    // SAFETY: AVX2 was detected above.
    unsafe { convert(src, dst, bgr, nv12) };
    true
}

/// The last `RING` source rows, each padded so a vector may overrun.
struct Ring {
    samples: Vec<i16>,
    stride: usize,
}

impl Ring {
    fn new(width: usize) -> Self {
        let stride = width + PAD;
        Self {
            samples: vec![0; stride * RING],
            stride,
        }
    }

    fn row(&self, row: usize) -> &[i16] {
        &self.samples[row % RING * self.stride..][..self.stride]
    }

    fn row_mut(&mut self, row: usize) -> &mut [i16] {
        &mut self.samples[row % RING * self.stride..][..self.stride]
    }
}

#[target_feature(enable = "avx2")]
fn convert(src: &frame::Video, dst: &mut frame::Video, bgr: bool, nv12: bool) {
    let (src_w, src_h) = (src.width() as usize, src.height() as usize);
    let (dst_w, dst_h) = (dst.width() as usize, dst.height() as usize);
    let (half_w, chroma_w) = (src_w / 2, dst_w / 2);
    let (src_stride, src_data) = (src.stride(0), src.data(0));

    let mut luma = Ring::new(src_w);
    let mut chroma = [Ring::new(half_w), Ring::new(half_w)];
    let mut line = vec![0i16; src_w + 2 * PAD];
    let mut chroma_bytes = [vec![0u8; chroma_w], vec![0u8; chroma_w]];
    let mut reversed = LUMA_TAPS;
    reversed.reverse();

    let mut ready = 0;
    for step in 0..dst_h / 2 {
        let base = step * 3;
        while ready < src_h.min(base + 7) {
            let pixels = &src_data[ready * src_stride..][..src_w * 4];
            let [u, v] = &mut chroma;
            let (u, v) = (u.row_mut(ready), v.row_mut(ready));
            split_row(pixels, bgr, luma.row_mut(ready), u, v);
            ready += 1;
        }
        // Rows past an edge repeat the edge, as swscale does.
        let clamp = |offset: isize| (base as isize + offset).clamp(0, src_h as isize - 1) as usize;

        let y_stride = dst.stride(0);
        for (odd, first, taps) in [(0, -2, &LUMA_TAPS), (1, -1, &reversed)] {
            let rows = [0, 1, 2, 3, 4, 5].map(|tap| luma.row(clamp(first + tap)));
            blend_rows(&rows, taps, &mut line, src_w);
            let out = &mut dst.data_mut(0)[(step * 2 + odd) * y_stride..][..dst_w];
            shrink_row(&mut line, src_w, 16, out);
        }

        for (plane, ring) in chroma.iter().enumerate() {
            let rows = CHROMA_ROWS.map(|offset| ring.row(clamp(1 + offset)));
            blend_rows(&rows, &CHROMA_TAPS, &mut line, half_w);
            if nv12 {
                shrink_row(&mut line, half_w, 128, &mut chroma_bytes[plane]);
            } else {
                let stride = dst.stride(1 + plane);
                let out = &mut dst.data_mut(1 + plane)[step * stride..][..chroma_w];
                shrink_row(&mut line, half_w, 128, out);
            }
        }
        if nv12 {
            let stride = dst.stride(1);
            let out = &mut dst.data_mut(1)[step * stride..][..dst_w];
            let [u, v] = &chroma_bytes;
            for ((out, u), v) in out.chunks_exact_mut(2).zip(u).zip(v) {
                out.copy_from_slice(&[*u, *v]);
            }
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn pair(low: i16, high: i16) -> __m256i {
    _mm256_set1_epi32(pack_pair(low, high))
}

#[inline]
fn pack_pair(low: i16, high: i16) -> i32 {
    i32::from(low as u16) | i32::from(high) << 16
}

/// One colour sum per pixel. `green` carries a 1 next to each green sample,
/// which picks up the rounding stored beside the green weight.
#[target_feature(enable = "avx2")]
#[inline]
fn dot(outer: __m256i, green: __m256i, weights: &(__m256i, __m256i)) -> __m256i {
    _mm256_add_epi32(
        _mm256_madd_epi16(outer, weights.0),
        _mm256_madd_epi16(green, weights.1),
    )
}

#[target_feature(enable = "avx2")]
fn weights([r, g, b]: [i16; 3], bgr: bool) -> (__m256i, __m256i) {
    let outer = if bgr { pair(b, r) } else { pair(r, b) };
    (outer, pair(g, 1 << (14 - ROW_BITS)))
}

/// One source row as luma, and as chroma averaged over pixel pairs, which is
/// how swscale reads RGB for a 4:2:0 output.
#[target_feature(enable = "avx2")]
fn split_row(pixels: &[u8], bgr: bool, y: &mut [i16], u: &mut [i16], v: &mut [i16]) {
    let y_weights = weights(Y_RGB, bgr);
    let u_weights = weights(CB_RGB, bgr);
    let v_weights = weights(CR_RGB, bgr);
    let outer_mask = _mm256_set1_epi32(0x00ff_00ff);
    let green_mask = _mm256_set1_epi32(0xff);
    let one = _mm256_set1_epi32(1 << 16);
    let chroma_order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);

    let mut tail = [0u8; 64];
    for (block, chunk) in pixels.chunks(64).enumerate() {
        let chunk: &[u8; 64] = match chunk.try_into() {
            Ok(chunk) => chunk,
            Err(_) => {
                tail[..chunk.len()].copy_from_slice(chunk);
                &tail
            }
        };
        // SAFETY: both loads are inside the 64-byte chunk.
        let (a, b) = unsafe {
            (
                _mm256_loadu_si256(chunk.as_ptr().cast()),
                _mm256_loadu_si256(chunk.as_ptr().add(32).cast()),
            )
        };
        let outer_a = _mm256_and_si256(a, outer_mask);
        let outer_b = _mm256_and_si256(b, outer_mask);
        let green_a = _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi32::<8>(a), green_mask), one);
        let green_b = _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi32::<8>(b), green_mask), one);

        let luma = _mm256_packs_epi32(
            _mm256_srai_epi32::<{ 15 - ROW_BITS }>(dot(outer_a, green_a, &y_weights)),
            _mm256_srai_epi32::<{ 15 - ROW_BITS }>(dot(outer_b, green_b, &y_weights)),
        );
        let luma = _mm256_permute4x64_epi64::<0xD8>(luma);
        let cb = _mm256_hadd_epi32(
            dot(outer_a, green_a, &u_weights),
            dot(outer_b, green_b, &u_weights),
        );
        let cr = _mm256_hadd_epi32(
            dot(outer_a, green_a, &v_weights),
            dot(outer_b, green_b, &v_weights),
        );
        // Two samples at a time: u0 u4 v0 v4 | u2 u6 v2 v6 before the permute.
        let chroma = _mm256_packs_epi32(
            _mm256_srai_epi32::<{ 16 - ROW_BITS }>(cb),
            _mm256_srai_epi32::<{ 16 - ROW_BITS }>(cr),
        );
        let chroma = _mm256_permutevar8x32_epi32(chroma, chroma_order);

        let y = &mut y[block * 16..][..16];
        let u = &mut u[block * 8..][..8];
        let v = &mut v[block * 8..][..8];
        // SAFETY: the slices above hold exactly one vector each.
        unsafe {
            _mm256_storeu_si256(y.as_mut_ptr().cast(), luma);
            _mm_storeu_si128(u.as_mut_ptr().cast(), _mm256_castsi256_si128(chroma));
            _mm_storeu_si128(v.as_mut_ptr().cast(), _mm256_extracti128_si256::<1>(chroma));
        }
    }
}

/// Weighs `rows` into `line`, which gets its `width` samples at `PAD`.
#[target_feature(enable = "avx2")]
fn blend_rows<const ROWS: usize>(
    rows: &[&[i16]; ROWS],
    taps: &[i16; ROWS],
    line: &mut [i16],
    width: usize,
) {
    const { assert!(ROWS.is_multiple_of(2)) };
    let round = _mm256_set1_epi32(1 << (TAP_BITS - 1));
    for x in (0..width).step_by(16) {
        let (mut low, mut high) = (round, round);
        for (rows, taps) in rows.chunks_exact(2).zip(taps.chunks_exact(2)) {
            let (a, b) = (&rows[0][x..][..16], &rows[1][x..][..16]);
            // SAFETY: both slices hold exactly one vector.
            let (a, b) = unsafe {
                (
                    _mm256_loadu_si256(a.as_ptr().cast()),
                    _mm256_loadu_si256(b.as_ptr().cast()),
                )
            };
            let taps = pair(taps[0], taps[1]);
            low = _mm256_add_epi32(low, _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), taps));
            high = _mm256_add_epi32(high, _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), taps));
        }
        let words = _mm256_packs_epi32(
            _mm256_srai_epi32::<TAP_BITS>(low),
            _mm256_srai_epi32::<TAP_BITS>(high),
        );
        let out = &mut line[PAD + x..][..16];
        // SAFETY: `out` holds exactly one vector.
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), words) };
    }
}

/// Filters the `width` samples at `PAD` in `line` down to two thirds, adds
/// `offset` and stores bytes.
#[target_feature(enable = "avx2")]
fn shrink_row(line: &mut [i16], width: usize, offset: i32, out: &mut [u8]) {
    let (first, last) = (line[PAD], line[PAD + width - 1]);
    line[..PAD].fill(first);
    line[PAD + width..][..PAD].fill(last);

    let mut taps = [_mm256_setzero_si256(); 3];
    for (index, taps) in taps.iter_mut().enumerate() {
        let t = LUMA_TAPS;
        let even = pack_pair(t[index * 2], t[index * 2 + 1]);
        let odd = pack_pair(t[5 - index * 2], t[4 - index * 2]);
        *taps = _mm256_setr_epi32(even, odd, even, odd, even, odd, even, odd);
    }
    let start = _mm256_set1_epi32((offset << OUT_SHIFT) + (1 << (OUT_SHIFT - 1)));

    for (block, out) in out.chunks_mut(16).enumerate() {
        let window: &[i16; 30] = line[PAD + block * 24 - 2..].first_chunk().unwrap();
        let low = eight_outputs(window.first_chunk().unwrap(), &taps, start);
        let high = eight_outputs(window.last_chunk().unwrap(), &taps, start);
        let words = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi32(low, high));
        let bytes = _mm_packus_epi16(
            _mm256_castsi256_si128(words),
            _mm256_extracti128_si256::<1>(words),
        );
        let mut whole = [0u8; 16];
        let target = if out.len() == 16 {
            &mut *out
        } else {
            &mut whole[..]
        };
        // SAFETY: `target` is 16 bytes long either way.
        unsafe { _mm_storeu_si128(target.as_mut_ptr().cast(), bytes) };
        if out.len() < 16 {
            out.copy_from_slice(&whole[..out.len()]);
        }
    }
}

/// Eight outputs from the twelve samples at `window[2..14]` and their taps.
#[target_feature(enable = "avx2")]
#[inline]
fn eight_outputs(window: &[i16; 18], taps: &[__m256i; 3], start: __m256i) -> __m256i {
    // Samples 0 1, 1 2, 3 4, 4 5: one pair of taps for four outputs.
    let spread = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        0, 1, 2, 3, 2, 3, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11,
    ));
    let mut sum = start;
    for (index, taps) in taps.iter().enumerate() {
        // SAFETY: the furthest load ends at sample 4 + 6 + 8 = 18.
        let samples = unsafe {
            let at = window.as_ptr().add(index * 2);
            _mm256_loadu2_m128i(at.add(6).cast(), at.cast())
        };
        let samples = _mm256_shuffle_epi8(samples, spread);
        sum = _mm256_add_epi32(sum, _mm256_madd_epi16(samples, *taps));
    }
    _mm256_srai_epi32::<OUT_SHIFT>(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bicubic(src: &frame::Video, dst: &mut frame::Video) {
        scaler(src, dst).run(src, dst).unwrap();
    }

    fn scaler(src: &frame::Video, dst: &frame::Video) -> ffmpeg::software::scaling::Context {
        let mut scaler = ffmpeg::software::scaling::Context::get(
            src.format(),
            src.width(),
            src.height(),
            dst.format(),
            dst.width(),
            dst.height(),
            ffmpeg::software::scaling::flag::Flags::BICUBIC,
        )
        .unwrap();
        super::super::colour::use_bt709_for_rgb_input(&mut scaler, src.format(), dst.format())
            .unwrap();
        scaler
    }

    fn painted(
        format: Pixel,
        width: u32,
        height: u32,
        rgb: impl Fn(usize, usize) -> [u8; 3],
    ) -> frame::Video {
        let mut frame = frame::Video::new(format, width, height);
        let stride = frame.stride(0);
        for y in 0..height as usize {
            for x in 0..width as usize {
                let [r, g, b] = rgb(x, y);
                let pixel = match format {
                    Pixel::BGRA | Pixel::BGRZ => [b, g, r, (x * 31 + y) as u8],
                    _ => [r, g, b, (x * 31 + y) as u8],
                };
                frame.data_mut(0)[y * stride + x * 4..][..4].copy_from_slice(&pixel);
            }
        }
        frame
    }

    /// Dark strokes one and two pixels wide on white, with coloured runs, as
    /// in a screen full of small text.
    fn text_like(x: usize, y: usize) -> [u8; 3] {
        let ink = match (x / 120 + y / 60) % 4 {
            0 => [20, 20, 20],
            1 => [0, 0, 200],
            2 => [163, 21, 21],
            _ => [0, 128, 0],
        };
        let glyph = (x / 7).wrapping_mul(2_654_435_761) ^ (y / 13).wrapping_mul(40_503);
        let stroke = match glyph % 4 {
            0 => x % 7 == 1,
            1 => y % 13 == 4,
            2 => (x + y) % 7 < 2,
            _ => x % 7 == 3 || y % 13 == 9,
        };
        if stroke && y % 13 < 10 { ink } else { [255; 3] }
    }

    fn noise(x: usize, y: usize) -> [u8; 3] {
        let mut state = (x as u32).wrapping_mul(0x9E37_79B9) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
        state ^= state >> 15;
        state = state.wrapping_mul(0x2C1B_3C6D);
        state ^= state >> 12;
        let [r, g, b, _] = state.to_le_bytes();
        [r, g, b]
    }

    /// Largest and mean difference over every visible byte of every plane.
    fn difference(a: &frame::Video, b: &frame::Video) -> (u8, f64) {
        let nv12 = a.format() == Pixel::NV12;
        let (mut max, mut sum, mut count) = (0, 0u64, 0u64);
        for plane in 0..a.planes() {
            let halved = plane > 0;
            let width = a.width() as usize / if halved && !nv12 { 2 } else { 1 };
            for y in 0..a.height() as usize / if halved { 2 } else { 1 } {
                let a = &a.data(plane)[y * a.stride(plane)..][..width];
                let b = &b.data(plane)[y * b.stride(plane)..][..width];
                for (a, b) in a.iter().zip(b) {
                    max = max.max(a.abs_diff(*b));
                    sum += u64::from(a.abs_diff(*b));
                    count += 1;
                }
            }
        }
        (max, sum as f64 / count as f64)
    }

    #[test]
    fn matches_swscale_bicubic() {
        ffmpeg::init().unwrap();
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        type Paint = fn(usize, usize) -> [u8; 3];
        let paints: [(&str, Paint); 5] = [
            ("text", text_like),
            ("noise", noise),
            ("checks", |x, y| [((x + y) % 2 * 255) as u8; 3]),
            ("bars", |x, _| {
                [[255, 0, 0], [0, 255, 0], [0, 0, 255]][x / 5 % 3]
            }),
            ("ramp", |x, y| {
                [(x / 2) as u8, (y / 2) as u8, ((x + y) / 4) as u8]
            }),
        ];
        for (name, paint) in paints {
            for (width, height) in [(1920, 1080), (1080, 1920), (1728, 1080), (54, 36), (30, 24)] {
                for (from, to) in [
                    (Pixel::BGRZ, Pixel::YUV420P),
                    (Pixel::BGRA, Pixel::NV12),
                    (Pixel::RGBA, Pixel::YUV420P),
                    (Pixel::RGBZ, Pixel::NV12),
                ] {
                    let src = painted(from, width, height, paint);
                    let mut fast = frame::Video::new(to, width / 3 * 2, height / 3 * 2);
                    let mut slow = frame::Video::new(to, width / 3 * 2, height / 3 * 2);
                    assert!(try_convert(&src, &mut fast), "{width}x{height}");
                    bicubic(&src, &mut slow);
                    let (max, mean) = difference(&fast, &slow);
                    assert!(
                        max <= 2 && mean < 0.25,
                        "{name} {width}x{height} {from:?} -> {to:?}: max {max}, mean {mean:.3}"
                    );
                }
            }
        }
    }

    #[test]
    fn leaves_other_conversions_alone() {
        ffmpeg::init().unwrap();
        for (from, (src_w, src_h), to, (dst_w, dst_h)) in [
            (Pixel::BGRZ, (2560, 1440), Pixel::YUV420P, (1920, 1080)),
            (Pixel::BGRZ, (1920, 1080), Pixel::YUV420P, (960, 540)),
            (Pixel::BGRZ, (1920, 1080), Pixel::YUV420P, (1280, 1080)),
            (Pixel::BGRZ, (9, 6), Pixel::YUV420P, (6, 4)),
            (Pixel::BGRZ, (27, 24), Pixel::YUV420P, (18, 16)),
            (Pixel::BGRZ, (1920, 1080), Pixel::YUV444P, (1280, 720)),
            (Pixel::BGRZ, (1920, 1080), Pixel::BGRZ, (1280, 720)),
            (Pixel::NV12, (1920, 1080), Pixel::YUV420P, (1280, 720)),
        ] {
            let src = frame::Video::new(from, src_w, src_h);
            let mut dst = frame::Video::new(to, dst_w, dst_h);
            assert!(
                !try_convert(&src, &mut dst),
                "{from:?} {src_w}x{src_h} -> {to:?} {dst_w}x{dst_h}"
            );
        }
    }

    #[test]
    #[ignore = "release timing bench, run with --ignored --nocapture"]
    fn bench_1080_to_720() {
        ffmpeg::init().unwrap();
        for format in [Pixel::YUV420P, Pixel::NV12] {
            let src = painted(Pixel::BGRZ, 1920, 1080, text_like);
            let mut dst = frame::Video::new(format, 1280, 720);
            let mut scaler = scaler(&src, &dst);
            let (mut slow, mut fast) = (Vec::new(), Vec::new());
            for _ in 0..101 {
                let start = std::time::Instant::now();
                scaler.run(&src, &mut dst).unwrap();
                slow.push(start.elapsed());
                let start = std::time::Instant::now();
                assert!(try_convert(&src, &mut dst));
                fast.push(start.elapsed());
            }
            for (name, times) in [("swscale", &mut slow), ("avx2", &mut fast)] {
                times.sort();
                println!(
                    "{format:?} {name}: median {:?}, min {:?}, p90 {:?}",
                    times[50], times[0], times[90]
                );
            }
        }
    }
}
