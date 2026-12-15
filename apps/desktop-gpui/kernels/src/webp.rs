//! Byte-identical lossless WebP (simple VP8L container) encoding.
//!
//! The bitstream algorithm follows `image-webp` 0.2.4's lossless encoder
//! (MIT OR Apache-2.0), the encoder `image` uses, but transforms pixels on
//! the fly from the packed source instead of expanding to an RGBA copy, and
//! writes bits straight into the final output buffer.

use std::collections::BinaryHeap;

#[derive(Clone, Copy)]
pub enum WebpColor {
    Rgb8,
    Rgba8,
    RgbaOpaque,
}

struct BitWriter {
    out: Vec<u8>,
    buffer: u64,
    nbits: u8,
}

impl BitWriter {
    fn new(out: Vec<u8>) -> Self {
        Self {
            out,
            buffer: 0,
            nbits: 0,
        }
    }

    #[inline(always)]
    fn write_bits(&mut self, bits: u64, nbits: u8) {
        debug_assert!(nbits <= 64);
        self.buffer |= bits << self.nbits;
        self.nbits += nbits;
        if self.nbits >= 64 {
            self.out.extend_from_slice(&self.buffer.to_le_bytes());
            self.nbits -= 64;
            self.buffer = bits.checked_shr(u32::from(nbits - self.nbits)).unwrap_or(0);
        }
        debug_assert!(self.nbits < 64);
    }

    fn flush(&mut self) {
        if self.nbits % 8 != 0 {
            self.write_bits(0, 8 - self.nbits % 8);
        }
        if self.nbits > 0 {
            let bytes = self.buffer.to_le_bytes();
            self.out
                .extend_from_slice(&bytes[..self.nbits as usize / 8]);
            self.buffer = 0;
            self.nbits = 0;
        }
    }
}

fn write_single_entry_huffman_tree(w: &mut BitWriter, symbol: u8) {
    w.write_bits(1, 2);
    if symbol <= 1 {
        w.write_bits(0, 1);
        w.write_bits(u64::from(symbol), 1);
    } else {
        w.write_bits(1, 1);
        w.write_bits(u64::from(symbol), 8);
    }
}

fn build_huffman_tree(
    frequencies: &[u32],
    lengths: &mut [u8],
    codes: &mut [u16],
    length_limit: u8,
) -> bool {
    assert_eq!(frequencies.len(), lengths.len());
    assert_eq!(frequencies.len(), codes.len());
    if frequencies.iter().filter(|&&f| f > 0).count() <= 1 {
        lengths.fill(0);
        codes.fill(0);
        return false;
    }

    #[derive(Eq, PartialEq, Copy, Clone, Debug)]
    struct Item(u32, u16);
    impl Ord for Item {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            other.0.cmp(&self.0)
        }
    }
    impl PartialOrd for Item {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    let mut internal_nodes = Vec::new();
    let mut nodes = BinaryHeap::from_iter(
        frequencies
            .iter()
            .enumerate()
            .filter(|&(_, &frequency)| frequency > 0)
            .map(|(i, &frequency)| Item(frequency, i as u16)),
    );
    while nodes.len() > 1 {
        let Item(frequency1, index1) = nodes.pop().unwrap();
        let mut root = nodes.peek_mut().unwrap();
        internal_nodes.push((index1, root.1));
        *root = Item(
            frequency1 + root.0,
            internal_nodes.len() as u16 + frequencies.len() as u16 - 1,
        );
    }

    lengths.fill(0);
    let mut stack = Vec::new();
    stack.push((nodes.pop().unwrap().1, 0));
    while let Some((node, depth)) = stack.pop() {
        let node = node as usize;
        if node < frequencies.len() {
            lengths[node] = depth as u8;
        } else {
            let (left, right) = internal_nodes[node - frequencies.len()];
            stack.push((left, depth + 1));
            stack.push((right, depth + 1));
        }
    }

    let mut max_length = 0;
    for &length in lengths.iter() {
        max_length = max_length.max(length);
    }
    if max_length > length_limit {
        let mut counts = [0u32; 16];
        for &length in lengths.iter() {
            counts[length.min(length_limit) as usize] += 1;
        }
        let mut total = 0;
        for (i, count) in counts
            .iter()
            .enumerate()
            .skip(1)
            .take(length_limit as usize)
        {
            total += count << (length_limit as usize - i);
        }
        while total > 1u32 << length_limit {
            let mut i = length_limit as usize - 1;
            while counts[i] == 0 {
                i -= 1;
            }
            counts[i] -= 1;
            counts[length_limit as usize] -= 1;
            counts[i + 1] += 2;
            total -= 1;
        }
        let mut len = length_limit;
        let mut indexes = frequencies.iter().copied().enumerate().collect::<Vec<_>>();
        indexes.sort_unstable_by_key(|&(_, frequency)| frequency);
        for &(i, frequency) in &indexes {
            if frequency > 0 {
                while counts[len as usize] == 0 {
                    len -= 1;
                }
                lengths[i] = len;
                counts[len as usize] -= 1;
            }
        }
    }

    codes.fill(0);
    let mut code = 0u32;
    for len in 1..=length_limit {
        for (i, &length) in lengths.iter().enumerate() {
            if length == len {
                codes[i] = (code as u16).reverse_bits() >> (16 - len);
                code += 1;
            }
        }
        code <<= 1;
    }
    assert_eq!(code, 2 << length_limit);
    true
}

fn write_huffman_tree(
    w: &mut BitWriter,
    frequencies: &[u32],
    lengths: &mut [u8],
    codes: &mut [u16],
) {
    if !build_huffman_tree(frequencies, lengths, codes, 15) {
        let symbol = frequencies
            .iter()
            .position(|&frequency| frequency > 0)
            .unwrap_or(0);
        write_single_entry_huffman_tree(w, symbol as u8);
        return;
    }
    let mut code_length_lengths = [0u8; 16];
    let mut code_length_codes = [0u16; 16];
    let mut code_length_frequencies = [0u32; 16];
    for &length in lengths.iter() {
        code_length_frequencies[length as usize] += 1;
    }
    let single_code_length_length = !build_huffman_tree(
        &code_length_frequencies,
        &mut code_length_lengths,
        &mut code_length_codes,
        7,
    );
    const CODE_LENGTH_ORDER: [usize; 19] = [
        17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
    ];
    w.write_bits(0, 1);
    w.write_bits(19 - 4, 4);
    for i in CODE_LENGTH_ORDER {
        if i > 15 || code_length_frequencies[i] == 0 {
            w.write_bits(0, 3);
        } else if single_code_length_length {
            w.write_bits(1, 3);
        } else {
            w.write_bits(u64::from(code_length_lengths[i]), 3);
        }
    }
    match lengths.len() {
        256 => {
            w.write_bits(1, 1);
            w.write_bits(3, 3);
            w.write_bits(254, 8);
        }
        280 => w.write_bits(0, 1),
        _ => unreachable!(),
    }
    if !single_code_length_length {
        for &len in lengths.iter() {
            w.write_bits(
                u64::from(code_length_codes[len as usize]),
                code_length_lengths[len as usize],
            );
        }
    }
}

const fn length_to_symbol(len: u16) -> (u16, u8) {
    let len = len - 1;
    let highest_bit = len.ilog2() as u16;
    let second_highest_bit = (len >> (highest_bit - 1)) & 1;
    let extra_bits = highest_bit - 1;
    let symbol = 2 * highest_bit + second_highest_bit;
    (symbol, extra_bits as u8)
}

fn transform(data: &[u8], width: usize, height: usize, color: WebpColor) -> Vec<u8> {
    let mut pixels = match color {
        WebpColor::Rgb8 => {
            let mut pixels = Vec::with_capacity(width * height * 4);
            for pixel in data.chunks_exact(3) {
                pixels.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            pixels
        }
        WebpColor::Rgba8 => data.to_vec(),
        WebpColor::RgbaOpaque => data.to_vec(),
    };
    let opaque = matches!(color, WebpColor::RgbaOpaque);
    if opaque {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[0] = pixel[0].wrapping_sub(pixel[1]);
            pixel[2] = pixel[2].wrapping_sub(pixel[1]);
            pixel[3] = 255;
        }
    } else {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[0] = pixel[0].wrapping_sub(pixel[1]);
            pixel[2] = pixel[2].wrapping_sub(pixel[1]);
        }
    }
    let row_bytes = width * 4;
    for y in (1..height).rev() {
        let (prev, current) =
            pixels[(y - 1) * row_bytes..][..row_bytes * 2].split_at_mut(row_bytes);
        for (c, p) in current.iter_mut().zip(prev) {
            *c = c.wrapping_sub(*p);
        }
    }
    if row_bytes > 4 {
        for i in (4..row_bytes).rev() {
            pixels[i] = pixels[i].wrapping_sub(pixels[i - 4]);
        }
    }
    if !pixels.is_empty() {
        pixels[3] = pixels[3].wrapping_sub(255);
    }
    pixels
}

#[inline(always)]
fn count_run(
    pixel: &[u8],
    it: &mut std::iter::Peekable<std::slice::ChunksExact<'_, u8>>,
    frequencies1: &mut [u32; 280],
) {
    let mut run_length = 0u32;
    while run_length < 4096 && it.peek() == Some(&pixel) {
        run_length += 1;
        it.next();
    }
    if run_length > 0 {
        if run_length <= 4 {
            frequencies1[256 + run_length as usize - 1] += 1;
        } else {
            let (symbol, _) = length_to_symbol(run_length as u16);
            frequencies1[256 + symbol as usize] += 1;
        }
    }
}

#[inline(always)]
fn write_run(
    w: &mut BitWriter,
    pixel: &[u8],
    it: &mut std::iter::Peekable<std::slice::ChunksExact<'_, u8>>,
    codes1: &[u16; 280],
    lengths1: &[u8; 280],
) {
    let mut run_length = 0u32;
    while run_length < 4096 && it.peek() == Some(&pixel) {
        run_length += 1;
        it.next();
    }
    if run_length > 0 {
        if run_length <= 4 {
            let symbol = 256 + run_length as usize - 1;
            w.write_bits(u64::from(codes1[symbol]), lengths1[symbol]);
        } else {
            let (symbol, extra_bits) = length_to_symbol(run_length as u16);
            w.write_bits(
                u64::from(codes1[256 + symbol as usize]),
                lengths1[256 + symbol as usize],
            );
            w.write_bits(
                (run_length as u64 - 1) & ((1u64 << extra_bits) - 1),
                extra_bits,
            );
        }
    }
}

fn encode_into(data: &[u8], width: u32, height: u32, color: WebpColor) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 1024);
    out.extend_from_slice(b"RIFF\0\0\0\0WEBP");
    out.extend_from_slice(b"VP8L\0\0\0\0");
    let frame_start = out.len();
    let is_color = true;
    let is_alpha = matches!(color, WebpColor::Rgba8);
    let use_predictor = true;
    let mut w = BitWriter::new(out);
    w.write_bits(0x2f, 8);
    w.write_bits(u64::from(width) - 1, 14);
    w.write_bits(u64::from(height) - 1, 14);
    w.write_bits(u64::from(is_alpha), 1);
    w.write_bits(0x0, 3);
    w.write_bits(0b101, 3);
    if use_predictor {
        w.write_bits(0b111001, 6);
        w.write_bits(0x0, 1);
        write_single_entry_huffman_tree(&mut w, 2);
        for _ in 0..4 {
            write_single_entry_huffman_tree(&mut w, 0);
        }
    }
    w.write_bits(0x0, 1);
    w.write_bits(0x0, 1);
    w.write_bits(0x0, 1);

    let pixels = transform(data, width as usize, height as usize, color);
    let mut frequencies0 = [0u32; 256];
    let mut frequencies1 = [0u32; 280];
    let mut frequencies2 = [0u32; 256];
    let mut frequencies3 = [0u32; 256];
    let mut it = pixels.chunks_exact(4).peekable();
    if is_color && !is_alpha {
        frequencies3[0] = 1;
        while let Some(pixel) = it.next() {
            frequencies0[pixel[0] as usize] += 1;
            frequencies1[pixel[1] as usize] += 1;
            frequencies2[pixel[2] as usize] += 1;
            count_run(pixel, &mut it, &mut frequencies1);
        }
    } else {
        while let Some(pixel) = it.next() {
            frequencies0[pixel[0] as usize] += 1;
            frequencies1[pixel[1] as usize] += 1;
            frequencies2[pixel[2] as usize] += 1;
            frequencies3[pixel[3] as usize] += 1;
            count_run(pixel, &mut it, &mut frequencies1);
        }
    }

    let mut lengths0 = [0u8; 256];
    let mut lengths1 = [0u8; 280];
    let mut lengths2 = [0u8; 256];
    let mut lengths3 = [0u8; 256];
    let mut codes0 = [0u16; 256];
    let mut codes1 = [0u16; 280];
    let mut codes2 = [0u16; 256];
    let mut codes3 = [0u16; 256];
    write_huffman_tree(&mut w, &frequencies1, &mut lengths1, &mut codes1);
    if is_color {
        write_huffman_tree(&mut w, &frequencies0, &mut lengths0, &mut codes0);
        write_huffman_tree(&mut w, &frequencies2, &mut lengths2, &mut codes2);
    } else {
        write_single_entry_huffman_tree(&mut w, 0);
        write_single_entry_huffman_tree(&mut w, 0);
    }
    if is_alpha {
        write_huffman_tree(&mut w, &frequencies3, &mut lengths3, &mut codes3);
    } else if use_predictor {
        write_single_entry_huffman_tree(&mut w, 0);
    } else {
        write_single_entry_huffman_tree(&mut w, 255);
    }
    write_single_entry_huffman_tree(&mut w, 1);

    let mut it = pixels.chunks_exact(4).peekable();
    if !is_alpha {
        while let Some(pixel) = it.next() {
            let len1 = lengths1[pixel[1] as usize];
            let len0 = lengths0[pixel[0] as usize];
            let len2 = lengths2[pixel[2] as usize];
            let code = u64::from(codes1[pixel[1] as usize])
                | (u64::from(codes0[pixel[0] as usize]) << len1)
                | (u64::from(codes2[pixel[2] as usize]) << (len1 + len0));
            w.write_bits(code, len1 + len0 + len2);
            write_run(&mut w, pixel, &mut it, &codes1, &lengths1);
        }
    } else {
        while let Some(pixel) = it.next() {
            let len1 = lengths1[pixel[1] as usize];
            let len0 = lengths0[pixel[0] as usize];
            let len2 = lengths2[pixel[2] as usize];
            let len3 = lengths3[pixel[3] as usize];
            let code = u64::from(codes1[pixel[1] as usize])
                | (u64::from(codes0[pixel[0] as usize]) << len1)
                | (u64::from(codes2[pixel[2] as usize]) << (len1 + len0))
                | (u64::from(codes3[pixel[3] as usize]) << (len1 + len0 + len2));
            w.write_bits(code, len1 + len0 + len2 + len3);
            write_run(&mut w, pixel, &mut it, &codes1, &lengths1);
        }
    }
    w.flush();
    let mut out = w.out;
    let frame_len = out.len() - frame_start;
    if frame_len % 2 == 1 {
        out.push(0);
    }
    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out[frame_start - 4..frame_start].copy_from_slice(&(frame_len as u32).to_le_bytes());
    out
}

pub fn encode(
    data: &[u8],
    width: u32,
    height: u32,
    color: WebpColor,
) -> image::ImageResult<Vec<u8>> {
    let channels = match color {
        WebpColor::Rgb8 => 3,
        WebpColor::Rgba8 | WebpColor::RgbaOpaque => 4,
    };
    if width == 0
        || height == 0
        || width > 16384
        || height > 16384
        || data.len() != width as usize * height as usize * channels
    {
        let mut bytes = Vec::new();
        let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
        let owned;
        let (input, color_type) = match color {
            WebpColor::Rgb8 => (data, image::ExtendedColorType::Rgb8),
            WebpColor::Rgba8 => (data, image::ExtendedColorType::Rgba8),
            WebpColor::RgbaOpaque => {
                owned = crate::codec::rgba_to_rgb(data);
                (owned.as_slice(), image::ExtendedColorType::Rgb8)
            }
        };
        image::ImageEncoder::write_image(encoder, input, width, height, color_type)?;
        return Ok(bytes);
    }
    Ok(encode_into(data, width, height, color))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_encode(data: &[u8], width: u32, height: u32, rgba: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
        image::ImageEncoder::write_image(
            encoder,
            data,
            width,
            height,
            if rgba {
                image::ExtendedColorType::Rgba8
            } else {
                image::ExtendedColorType::Rgb8
            },
        )
        .unwrap();
        bytes
    }

    fn pattern(width: u32, height: u32, channels: usize) -> Vec<u8> {
        let mut state = 0x9e37_79b9u32;
        let mut out = Vec::with_capacity(width as usize * height as usize * channels);
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let band = ((x / 13 + y / 7) % 5) as u8 * 41;
                let px = [
                    band,
                    band.wrapping_add(if (x + y) % 3 == 0 { state as u8 } else { 0 }),
                    (x ^ y) as u8,
                    if channels == 4 {
                        match (x / 11 + y / 9) % 4 {
                            0 => 255,
                            1 => 0,
                            _ => state as u8,
                        }
                    } else {
                        255
                    },
                ];
                out.extend_from_slice(&px[..channels]);
            }
        }
        out
    }

    #[test]
    fn matches_the_image_webp_encoder_byte_for_byte() {
        for (width, height) in [(1u32, 1u32), (2, 3), (7, 5), (16, 16), (33, 17), (100, 73)] {
            for channels in [3usize, 4] {
                let data = pattern(width, height, channels);
                let color = if channels == 3 {
                    WebpColor::Rgb8
                } else {
                    WebpColor::Rgba8
                };
                let expected = image_encode(&data, width, height, channels == 4);
                let actual = encode(&data, width, height, color).unwrap();
                assert_eq!(actual, expected, "{width}x{height} channels {channels}");
            }
        }
    }

    #[test]
    fn opaque_rgba_input_matches_the_rgb_encoder_byte_for_byte() {
        for (width, height) in [(1u32, 1u32), (3, 5), (65, 33), (160, 97)] {
            let rgba = pattern(width, height, 4);
            let rgb: Vec<u8> = rgba
                .chunks_exact(4)
                .flat_map(|px| [px[0], px[1], px[2]])
                .collect();
            let expected = image_encode(&rgb, width, height, false);
            let actual = encode(&rgba, width, height, WebpColor::RgbaOpaque).unwrap();
            assert_eq!(actual, expected, "{width}x{height}");
        }
    }

    #[test]
    fn long_runs_and_flat_images_match_byte_for_byte() {
        for (width, height) in [(1u32, 1u32), (8192, 1), (200, 100), (5000, 2)] {
            for channels in [3usize, 4] {
                let mut data = vec![0u8; width as usize * height as usize * channels];
                for (index, pixel) in data.chunks_exact_mut(channels).enumerate() {
                    if index % 5000 == 0 {
                        pixel[0] = (index % 251) as u8;
                    }
                    if channels == 4 && index % 3 == 0 {
                        pixel[3] = 255;
                    }
                }
                let color = if channels == 3 {
                    WebpColor::Rgb8
                } else {
                    WebpColor::Rgba8
                };
                let expected = image_encode(&data, width, height, channels == 4);
                let actual = encode(&data, width, height, color).unwrap();
                assert_eq!(actual, expected, "{width}x{height} channels {channels}");
            }
        }
    }
}
