#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

/// One plane of a decoded frame. `width` counts samples, `stride` counts bytes.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

impl Plane<'_> {
    /// `SAMPLE` is the bytes per sample: 1 for luma and planar chroma, 2 for
    /// interleaved NV12 chroma. Padding after each destination row is untouched.
    pub fn turn_into<const SAMPLE: usize>(&self, dst: &mut [u8], dst_stride: usize, turn: Turn) {
        const { assert!(SAMPLE == 1 || SAMPLE == 2) };
        if self.width == 0 || self.height == 0 {
            return;
        }
        match turn {
            Turn::Clockwise90 => self.quarter_turn::<SAMPLE, true>(dst, dst_stride),
            Turn::Clockwise180 => self.half_turn::<SAMPLE>(dst, dst_stride),
            Turn::Clockwise270 => self.quarter_turn::<SAMPLE, false>(dst, dst_stride),
        }
    }

    fn half_turn<const SAMPLE: usize>(&self, dst: &mut [u8], dst_stride: usize) {
        let row_bytes = self.width * SAMPLE;
        for y in 0..self.height {
            let source = &self.data[(self.height - 1 - y) * self.stride..][..row_bytes];
            let target = &mut dst[y * dst_stride..][..row_bytes];
            let (words, rest) = target.as_chunks_mut::<8>();
            let (source_rest, source_words) = source.as_rchunks::<8>();
            for (to, from) in words.iter_mut().zip(source_words.iter().rev()) {
                *to = reverse_samples::<SAMPLE>(u64::from_le_bytes(*from)).to_le_bytes();
            }
            let samples = rest.as_chunks_mut::<SAMPLE>().0;
            let source_samples = source_rest.as_chunks::<SAMPLE>().0;
            for (to, from) in samples.iter_mut().zip(source_samples.iter().rev()) {
                *to = *from;
            }
        }
    }

    fn quarter_turn<const SAMPLE: usize, const CLOCKWISE: bool>(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
    ) {
        const TILE: usize = 64;
        let (width, height) = (self.width, self.height);
        let block = 8 / SAMPLE;
        let block_width = width / block * block;
        let block_height = height / block * block;
        let source_row = |dst_x: usize| {
            if CLOCKWISE { height - 1 - dst_x } else { dst_x }
        };

        for tile in (0..block_height).step_by(TILE) {
            for dst_y in (0..block_width).step_by(block) {
                let source_x = if CLOCKWISE {
                    dst_y
                } else {
                    width - block - dst_y
                };
                for dst_x in (tile..(tile + TILE).min(block_height)).step_by(block) {
                    let mut lines = [0u64; 8];
                    for (row, line) in lines[..block].iter_mut().enumerate() {
                        let from = source_row(dst_x + row) * self.stride + source_x * SAMPLE;
                        *line = load(&self.data[from..from + 8]);
                    }
                    transpose::<SAMPLE>(&mut lines);
                    for row in 0..block {
                        let line = lines[if CLOCKWISE { row } else { block - 1 - row }];
                        let to = (dst_y + row) * dst_stride + dst_x * SAMPLE;
                        dst[to..to + 8].copy_from_slice(&line.to_le_bytes());
                    }
                }
            }
        }

        for dst_y in 0..width {
            let source_x = if CLOCKWISE { dst_y } else { width - 1 - dst_y };
            let first = if dst_y < block_width { block_height } else { 0 };
            for dst_x in first..height {
                let from = source_row(dst_x) * self.stride + source_x * SAMPLE;
                let to = dst_y * dst_stride + dst_x * SAMPLE;
                dst[to..to + SAMPLE].copy_from_slice(&self.data[from..from + SAMPLE]);
            }
        }
    }
}

fn load(bytes: &[u8]) -> u64 {
    let mut word = [0; 8];
    word.copy_from_slice(bytes);
    u64::from_le_bytes(word)
}

fn reverse_samples<const SAMPLE: usize>(word: u64) -> u64 {
    let reversed = word.swap_bytes();
    if SAMPLE == 1 {
        reversed
    } else {
        ((reversed >> 8) & 0x00ff_00ff_00ff_00ff) | ((reversed & 0x00ff_00ff_00ff_00ff) << 8)
    }
}

/// Transposes the 8x8 bytes, or the 4x4 byte pairs in the first four lines, by
/// swapping ever smaller off-diagonal squares.
fn transpose<const SAMPLE: usize>(lines: &mut [u64; 8]) {
    if SAMPLE == 1 {
        for line in 0..4 {
            swap_squares(lines, line, line + 4, 32, 0x0000_0000_ffff_ffff);
        }
        for line in [0, 1, 4, 5] {
            swap_squares(lines, line, line + 2, 16, 0x0000_ffff_0000_ffff);
        }
        for line in [0, 2, 4, 6] {
            swap_squares(lines, line, line + 1, 8, 0x00ff_00ff_00ff_00ff);
        }
    } else {
        for line in 0..2 {
            swap_squares(lines, line, line + 2, 32, 0x0000_0000_ffff_ffff);
        }
        for line in [0, 2] {
            swap_squares(lines, line, line + 1, 16, 0x0000_ffff_0000_ffff);
        }
    }
}

fn swap_squares(lines: &mut [u64; 8], upper: usize, lower: usize, shift: u32, mask: u64) {
    let difference = ((lines[upper] >> shift) ^ lines[lower]) & mask;
    lines[lower] ^= difference;
    lines[upper] ^= difference << shift;
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURNS: [Turn; 3] = [Turn::Clockwise90, Turn::Clockwise180, Turn::Clockwise270];
    const PADDING: u8 = 0xa5;

    fn expected<const SAMPLE: usize>(
        source: &Plane,
        dst_len: usize,
        dst_stride: usize,
        turn: Turn,
    ) -> Vec<u8> {
        let (width, height) = (source.width, source.height);
        let mut dst = vec![PADDING; dst_len];
        for y in 0..height {
            for x in 0..width {
                let (dst_x, dst_y) = match turn {
                    Turn::Clockwise90 => (height - 1 - y, x),
                    Turn::Clockwise180 => (width - 1 - x, height - 1 - y),
                    Turn::Clockwise270 => (y, width - 1 - x),
                };
                for byte in 0..SAMPLE {
                    dst[dst_y * dst_stride + dst_x * SAMPLE + byte] =
                        source.data[y * source.stride + x * SAMPLE + byte];
                }
            }
        }
        dst
    }

    fn assert_turns<const SAMPLE: usize>(width: usize, height: usize) {
        for padding in [0, 13] {
            let stride = width * SAMPLE + padding;
            let mut state = 0x9e37_79b9u32;
            let data: Vec<u8> = (0..(stride * height).saturating_sub(padding))
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect();
            let source = Plane {
                data: &data,
                stride,
                width,
                height,
            };
            for turn in TURNS {
                let (dst_width, dst_height) = match turn {
                    Turn::Clockwise180 => (width, height),
                    Turn::Clockwise90 | Turn::Clockwise270 => (height, width),
                };
                let dst_stride = dst_width * SAMPLE + padding;
                let dst_len = (dst_stride * dst_height).saturating_sub(padding);
                let mut dst = vec![PADDING; dst_len];
                source.turn_into::<SAMPLE>(&mut dst, dst_stride, turn);
                assert!(
                    dst == expected::<SAMPLE>(&source, dst_len, dst_stride, turn),
                    "{width}x{height} {turn:?} sample {SAMPLE} padding {padding}"
                );
            }
        }
    }

    #[test]
    fn every_turn_matches_a_sample_by_sample_copy() {
        for width in 0..=70 {
            for height in [0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 63, 64, 65, 130] {
                assert_turns::<1>(width, height);
                assert_turns::<2>(width, height);
            }
        }
    }

    #[test]
    fn video_sized_planes_match_a_sample_by_sample_copy() {
        for (width, height) in [(1920, 1080), (960, 540), (1080, 1920), (853, 481)] {
            assert_turns::<1>(width, height);
            assert_turns::<2>(width, height);
        }
    }
}
