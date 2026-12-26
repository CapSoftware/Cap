const LEVEL: u32 = 6;
const FAST_LEVEL: u32 = 3;
const BATCH_BYTES: usize = 64 * 1024 * 1024;
const WINDOW: usize = 32 * 1024;
const MIN_STRIP_BYTES: usize = 256 * 1024;
const MAX_STRIPS: usize = 8;
const MAX_CHUNK: usize = (u32::MAX >> 1) as usize;

pub fn encode(
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
) -> image::ImageResult<Vec<u8>> {
    let mut png = Vec::new();
    write(&mut png, data, width, height, color)?;
    Ok(png)
}

pub fn write<W: std::io::Write>(
    out: W,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
) -> image::ImageResult<()> {
    write_strips(out, data, width, height, color, Encoding::new(LEVEL))
}

pub fn write_capture<W: std::io::Write>(
    out: W,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
) -> image::ImageResult<()> {
    let rgb;
    let (data, color) = if color == image::ExtendedColorType::Rgba8
        && data.len().is_multiple_of(4)
        && crate::screenshot::is_opaque(data)
    {
        rgb = crate::codec::rgba_to_rgb(data);
        (rgb.as_slice(), image::ExtendedColorType::Rgb8)
    } else {
        (data, color)
    };
    if u64::from(width) * u64::from(height) > 8_000_000 {
        write_fast(out, data, width, height, color)
    } else {
        write(out, data, width, height, color)
    }
}

pub fn write_fast<W: std::io::Write>(
    out: W,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
) -> image::ImageResult<()> {
    write_strips(out, data, width, height, color, Encoding::new(FAST_LEVEL))
}

struct Encoding {
    level: u32,
    strips: Option<usize>,
    max_chunk: usize,
    batch_bytes: usize,
}

impl Encoding {
    fn new(level: u32) -> Self {
        Self {
            level,
            strips: None,
            max_chunk: MAX_CHUNK,
            batch_bytes: BATCH_BYTES,
        }
    }
}

fn write_strips<W: std::io::Write>(
    mut out: W,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
    encoding: Encoding,
) -> image::ImageResult<()> {
    let (bpp, color_type) = match color {
        image::ExtendedColorType::Rgb8 => (3, 2),
        image::ExtendedColorType::Rgba8 => (4, 6),
        _ => return write_single(&mut out, data, width, height, color),
    };
    let rows = height as usize;
    let stride = width as usize * bpp;
    if stride.checked_mul(rows) != Some(data.len()) {
        return Err(image::ImageError::Parameter(
            image::error::ParameterError::from_kind(
                image::error::ParameterErrorKind::DimensionMismatch,
            ),
        ));
    }
    if width == 0 || height == 0 {
        return write_single(&mut out, data, width, height, color);
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(MAX_STRIPS);
    let row_size = stride + 1;
    let batches = rows.div_ceil((encoding.batch_bytes / row_size).max(1));
    let batch_rows = rows.div_ceil(batches);
    let strips = encoding
        .strips
        .unwrap_or_else(|| (batch_rows * row_size / MIN_STRIP_BYTES).clamp(1, threads));
    let per_strip = batch_rows.div_ceil(strips.clamp(1, batch_rows));
    let mut ihdr = [0u8; 13];
    ihdr[..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = color_type;

    out.write_all(b"\x89PNG\r\n\x1a\n")?;
    write_chunk(&mut out, b"IHDR", &[&ihdr], MAX_CHUNK)?;

    let mut adler = simd_adler32::Adler32::new();
    let mut buffer = vec![0u8; batch_rows * row_size];
    for first in (0..rows).step_by(batch_rows) {
        let count = batch_rows.min(rows - first);
        let last = first + count == rows;
        let filtered = &mut buffer[..count * row_size];
        let strip_len = per_strip * row_size;
        let compressed = if count <= per_strip {
            filter_rows(data, stride, bpp, first, filtered);
            adler.write(filtered);
            vec![compress_strip(filtered, &[], last, encoding.level)?]
        } else {
            std::thread::scope(|scope| {
                for (i, strip) in filtered.chunks_mut(strip_len).enumerate() {
                    scope.spawn(move || {
                        filter_rows(data, stride, bpp, first + i * per_strip, strip)
                    });
                }
            });
            let filtered: &[u8] = filtered;
            std::thread::scope(|scope| {
                let handles: Vec<_> = filtered
                    .chunks(strip_len)
                    .enumerate()
                    .map(|(i, strip)| {
                        let from = i * strip_len;
                        let dictionary = &filtered[from.saturating_sub(WINDOW)..from];
                        let finish = last && from + strip.len() == filtered.len();
                        scope.spawn(move || {
                            compress_strip(strip, dictionary, finish, encoding.level)
                        })
                    })
                    .collect();
                adler.write(filtered);
                handles
                    .into_iter()
                    .map(|handle| handle.join().expect("PNG strip encoder panicked"))
                    .collect::<std::io::Result<Vec<_>>>()
            })?
        };
        let checksum = adler.finish().to_be_bytes();
        let mut idat: Vec<&[u8]> = Vec::with_capacity(compressed.len() + 2);
        if first == 0 {
            idat.push(&[0x78, 0x9c]);
        }
        idat.extend(compressed.iter().map(Vec::as_slice));
        if last {
            idat.push(&checksum);
        }
        write_chunk(&mut out, b"IDAT", &idat, encoding.max_chunk)?;
    }
    write_chunk(&mut out, b"IEND", &[], MAX_CHUNK)?;
    out.flush()?;
    Ok(())
}

fn write_single<W: std::io::Write>(
    out: &mut W,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
) -> image::ImageResult<()> {
    use image::ImageEncoder as _;
    image::codecs::png::PngEncoder::new_with_quality(
        &mut *out,
        image::codecs::png::CompressionType::Default,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(data, width, height, color)?;
    out.flush()?;
    Ok(())
}

fn compress_strip(
    strip: &[u8],
    dictionary: &[u8],
    last: bool,
    level: u32,
) -> std::io::Result<Vec<u8>> {
    let mut compress = flate2::Compress::new(flate2::Compression::new(level), false);
    if !dictionary.is_empty() {
        compress
            .set_dictionary(dictionary)
            .map_err(std::io::Error::other)?;
    }
    let flush = if last {
        flate2::FlushCompress::Finish
    } else {
        flate2::FlushCompress::Sync
    };
    let mut out = Vec::with_capacity(strip.len() / 4 + 1024);
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity() / 2 + 1024);
        }
        let consumed = compress.total_in() as usize;
        let status = compress
            .compress_vec(&strip[consumed..], &mut out, flush)
            .map_err(std::io::Error::other)?;
        let drained = compress.total_in() as usize == strip.len() && out.len() < out.capacity();
        if status == flate2::Status::StreamEnd || (!last && drained) {
            return Ok(out);
        }
    }
}

// Writes `parts` back to back as the payload of one chunk, or of several
// consecutive chunks of the same type when it is longer than `max_chunk`.
fn write_chunk<W: std::io::Write>(
    out: &mut W,
    kind: &[u8; 4],
    parts: &[&[u8]],
    max_chunk: usize,
) -> std::io::Result<()> {
    let mut remaining: usize = parts.iter().map(|part| part.len()).sum();
    let mut parts = parts.iter().copied();
    let mut current: &[u8] = &[];
    loop {
        let len = remaining.min(max_chunk);
        let mut crc = crc32fast::Hasher::new();
        crc.update(kind);
        out.write_all(&(len as u32).to_be_bytes())?;
        out.write_all(kind)?;
        let mut left = len;
        while left > 0 {
            while current.is_empty() {
                current = parts.next().expect("chunk parts cover its length");
            }
            let (head, tail) = current.split_at(left.min(current.len()));
            out.write_all(head)?;
            crc.update(head);
            current = tail;
            left -= head.len();
        }
        out.write_all(&crc.finalize().to_be_bytes())?;
        remaining -= len;
        if remaining == 0 {
            return Ok(());
        }
    }
}

fn filter_rows(data: &[u8], stride: usize, bpp: usize, first_row: usize, out: &mut [u8]) {
    let zero = if first_row == 0 {
        vec![0u8; stride]
    } else {
        Vec::new()
    };
    let mut candidate = vec![0u8; stride];
    for (index, row_out) in out.chunks_exact_mut(stride + 1).enumerate() {
        let row = first_row + index;
        let current = &data[row * stride..(row + 1) * stride];
        let previous = match row {
            0 => zero.as_slice(),
            _ => &data[(row - 1) * stride..row * stride],
        };
        let (kind, filtered) = row_out.split_at_mut(1);
        kind[0] = adaptive_filter(bpp, previous, current, filtered, &mut candidate);
    }
}

// The png crate's `Filter::Adaptive`: try Up, Sub, Avg, Paeth and keep the one
// with the smallest sum of absolute signed bytes, later filters winning ties.
fn adaptive_filter(
    bpp: usize,
    previous: &[u8],
    current: &[u8],
    output: &mut [u8],
    candidate: &mut [u8],
) -> u8 {
    if previous == current {
        output.fill(0);
        return 2;
    }

    let width = current.len();
    if width >= 256
        && current[0] == current[bpp]
        && current[bpp..] == current[..width - bpp]
        && previous[bpp..] == previous[..width - bpp]
    {
        // On two solid rows Paeth predicts the left pixel after the first,
        // so it ties or beats Up. Sub can still win immediately at zero.
        let sub = sum_abs(&current[..bpp]);
        let paeth_cost = filter_up(&previous[..bpp], &current[..bpp], &mut output[..bpp]);
        if sub != 0 {
            let limit = sub.min(paeth_cost - 1);
            if filter_avg(bpp, previous, current, candidate, limit).is_some() {
                output.copy_from_slice(candidate);
                return 3;
            }
        }
        output[bpp..].fill(0);
        if sub < paeth_cost {
            output[..bpp].copy_from_slice(&current[..bpp]);
            return 1;
        }
        return 4;
    }
    score_filters(bpp, previous, current, output, candidate)
}

#[inline]
fn score_filters(
    bpp: usize,
    previous: &[u8],
    current: &[u8],
    output: &mut [u8],
    candidate: &mut [u8],
) -> u8 {
    let mut best_in_output = true;
    let mut best = 2u8;
    let mut best_cost = filter_up(previous, current, output);
    if best_cost == 0 {
        return 2;
    }

    let (mut best_buf, mut cand_buf): (&mut [u8], &mut [u8]) = (output, candidate);

    for kind in [1u8, 3, 4] {
        let cost = match kind {
            1 => filter_sub(bpp, current, cand_buf, best_cost),
            3 => filter_avg(bpp, previous, current, cand_buf, best_cost),
            4 => filter_paeth(bpp, previous, current, cand_buf, best_cost),
            _ => unreachable!(),
        };
        if let Some(cost) = cost {
            best_cost = cost;
            best = kind;
            std::mem::swap(&mut best_buf, &mut cand_buf);
            best_in_output = !best_in_output;
            if cost == 0 {
                break;
            }
        }
    }

    if !best_in_output {
        cand_buf.copy_from_slice(best_buf);
    }
    best
}

fn filter_up(previous: &[u8], current: &[u8], out: &mut [u8]) -> u64 {
    let mut cost = 0u64;
    for ((out_chunk, cur_chunk), prev_chunk) in out
        .chunks_mut(256)
        .zip(current.chunks(256))
        .zip(previous.chunks(256))
    {
        let mut chunk_cost = 0u16;
        for ((dst, &cur), &prev) in out_chunk.iter_mut().zip(cur_chunk).zip(prev_chunk) {
            let diff = cur.wrapping_sub(prev);
            *dst = diff;
            chunk_cost += u16::from((diff as i8).unsigned_abs());
        }
        cost += u64::from(chunk_cost);
    }
    cost
}

fn filter_sub(bpp: usize, current: &[u8], out: &mut [u8], limit: u64) -> Option<u64> {
    let mut cost = 0u64;
    for (dst, &cur) in out[..bpp].iter_mut().zip(&current[..bpp]) {
        *dst = cur;
        cost += u64::from((cur as i8).unsigned_abs());
    }
    if cost > limit {
        return None;
    }
    let len = current.len();
    for ((out_chunk, cur_chunk), left_chunk) in out[bpp..]
        .chunks_mut(256)
        .zip(current[bpp..].chunks(256))
        .zip(current[..len - bpp].chunks(256))
    {
        let mut chunk_cost = 0u16;
        for ((dst, &cur), &left) in out_chunk.iter_mut().zip(cur_chunk).zip(left_chunk) {
            let diff = cur.wrapping_sub(left);
            *dst = diff;
            chunk_cost += u16::from((diff as i8).unsigned_abs());
        }
        cost += u64::from(chunk_cost);
        if cost > limit {
            return None;
        }
    }
    Some(cost)
}

fn filter_avg(
    bpp: usize,
    previous: &[u8],
    current: &[u8],
    out: &mut [u8],
    limit: u64,
) -> Option<u64> {
    let mut cost = 0u64;
    for ((dst, &cur), &prev) in out[..bpp]
        .iter_mut()
        .zip(&current[..bpp])
        .zip(&previous[..bpp])
    {
        let diff = cur.wrapping_sub(prev >> 1);
        *dst = diff;
        cost += u64::from((diff as i8).unsigned_abs());
    }
    if cost > limit {
        return None;
    }
    let len = current.len();
    for (((out_chunk, cur_chunk), left_chunk), prev_chunk) in out[bpp..]
        .chunks_mut(256)
        .zip(current[bpp..].chunks(256))
        .zip(current[..len - bpp].chunks(256))
        .zip(previous[bpp..].chunks(256))
    {
        let mut chunk_cost = 0u16;
        for (((dst, &cur), &a), &b) in out_chunk
            .iter_mut()
            .zip(cur_chunk)
            .zip(left_chunk)
            .zip(prev_chunk)
        {
            let diff = cur.wrapping_sub((a & b) + ((a ^ b) >> 1));
            *dst = diff;
            chunk_cost += u16::from((diff as i8).unsigned_abs());
        }
        cost += u64::from(chunk_cost);
        if cost > limit {
            return None;
        }
    }
    Some(cost)
}

fn filter_paeth(
    bpp: usize,
    previous: &[u8],
    current: &[u8],
    out: &mut [u8],
    limit: u64,
) -> Option<u64> {
    let mut cost = 0u64;
    for ((dst, &cur), &prev) in out[..bpp]
        .iter_mut()
        .zip(&current[..bpp])
        .zip(&previous[..bpp])
    {
        let diff = cur.wrapping_sub(prev);
        *dst = diff;
        cost += u64::from((diff as i8).unsigned_abs());
    }
    if cost > limit {
        return None;
    }
    let len = current.len();
    for ((((out_chunk, cur_chunk), left_chunk), prev_chunk), up_left_chunk) in out[bpp..]
        .chunks_mut(256)
        .zip(current[bpp..].chunks(256))
        .zip(current[..len - bpp].chunks(256))
        .zip(previous[bpp..].chunks(256))
        .zip(previous[..len - bpp].chunks(256))
    {
        let mut chunk_cost = 0u16;
        for ((((dst, &cur), &a), &b), &c) in out_chunk
            .iter_mut()
            .zip(cur_chunk)
            .zip(left_chunk)
            .zip(prev_chunk)
            .zip(up_left_chunk)
        {
            let diff = cur.wrapping_sub(paeth(a, b, c));
            *dst = diff;
            chunk_cost += u16::from((diff as i8).unsigned_abs());
        }
        cost += u64::from(chunk_cost);
        if cost > limit {
            return None;
        }
    }
    Some(cost)
}

fn sum_abs(buf: &[u8]) -> u64 {
    // Each chunk sums to at most 256 * 128, keeping the narrow reduction exact.
    buf.chunks(256)
        .map(|chunk| {
            u64::from(
                chunk
                    .iter()
                    .map(|&b| u16::from((b as i8).unsigned_abs()))
                    .sum::<u16>(),
            )
        })
        .sum()
}

#[inline(always)]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a16, b16, c16) = (a as i16, b as i16, c as i16);
    let pa = (b16 - c16).abs();
    let pb = (a16 - c16).abs();
    let pc = (a16 + b16 - 2 * c16).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_filter_cost_matches_wide_reference_across_chunk_boundaries() {
        for len in (0..=1_025).chain([15_360, 65_537, 1_048_577]) {
            for byte in [0, 127, 128, 255] {
                let bytes = vec![byte; len];
                let expected = len as u64 * u64::from((byte as i8).unsigned_abs());
                assert_eq!(sum_abs(&bytes), expected, "byte {byte}, length {len}");
            }

            let mut state = 0x1234_5678_u32;
            let bytes: Vec<_> = (0..len)
                .map(|index| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    if len <= 1_025 {
                        index as u8
                    } else {
                        state as u8
                    }
                })
                .collect();
            let expected = bytes.iter().fold(0u64, |sum, &byte| {
                sum + u64::from((byte as i8).unsigned_abs())
            });
            assert_eq!(sum_abs(&bytes), expected, "length {len}");
        }
    }

    fn screen_like(width: u32, height: u32, channels: usize) -> Vec<u8> {
        let mut state = 0x2545_f491_u32;
        let mut data = Vec::with_capacity(width as usize * height as usize * channels);
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let band = ((x / 37 + y / 23) % 7) as u8 * 30;
                let noise = if (x + y) % 11 == 0 { state as u8 } else { 0 };
                let px = [
                    band,
                    band.wrapping_add(noise),
                    (x ^ y) as u8,
                    (y % 256) as u8,
                ];
                data.extend_from_slice(&px[..channels]);
            }
        }
        data
    }

    fn decode(png: &[u8]) -> image::DynamicImage {
        image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap()
    }

    fn encode_with(
        data: &[u8],
        width: u32,
        height: u32,
        color: image::ExtendedColorType,
        strips: Option<usize>,
        max_chunk: usize,
    ) -> Vec<u8> {
        let mut png = Vec::new();
        write_strips(
            &mut png,
            data,
            width,
            height,
            color,
            Encoding {
                strips,
                max_chunk,
                ..Encoding::new(LEVEL)
            },
        )
        .unwrap();
        png
    }

    fn assert_round_trip(png: &[u8], data: &[u8], width: u32, height: u32, channels: usize) {
        let decoded = decode(png);
        assert_eq!((decoded.width(), decoded.height()), (width, height));
        let pixels = match channels {
            3 => decoded.to_rgb8().into_raw(),
            _ => decoded.to_rgba8().into_raw(),
        };
        assert!(
            pixels == data,
            "{width}x{height}x{channels} did not round-trip"
        );
    }

    #[test]
    fn round_trips_rgb_and_rgba_across_strip_counts() {
        for (width, height) in [(1, 1), (7, 3), (3024, 1964), (1501, 2049), (4000, 300)] {
            for (channels, color) in [
                (3, image::ExtendedColorType::Rgb8),
                (4, image::ExtendedColorType::Rgba8),
            ] {
                let data = screen_like(width, height, channels);
                let png = encode(&data, width, height, color).unwrap();
                assert_round_trip(&png, &data, width, height, channels);
                for strips in [1, 2, 3, 8] {
                    let png = encode_with(&data, width, height, color, Some(strips), MAX_CHUNK);
                    assert_round_trip(&png, &data, width, height, channels);
                }
            }
        }
    }

    #[test]
    fn splits_long_image_data_across_idat_chunks() {
        let (width, height) = (640, 480);
        let data = screen_like(width, height, 4);
        let color = image::ExtendedColorType::Rgba8;
        let whole = encode_with(&data, width, height, color, Some(4), MAX_CHUNK);
        let split = encode_with(&data, width, height, color, Some(4), 1000);
        let idat_chunks = |png: &[u8]| {
            let (mut offset, mut count) = (8, 0);
            while offset < png.len() {
                let len = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap());
                count += usize::from(&png[offset + 4..offset + 8] == b"IDAT");
                offset += 12 + len as usize;
            }
            count
        };
        assert_eq!(idat_chunks(&whole), 1);
        assert!(idat_chunks(&split) > 1);
        assert_round_trip(&whole, &data, width, height, 4);
        assert_round_trip(&split, &data, width, height, 4);
    }

    #[test]
    fn matches_the_single_stream_encoder_size() {
        let (width, height) = (3024, 1964);
        let data = screen_like(width, height, 3);
        let parallel = encode(&data, width, height, image::ExtendedColorType::Rgb8).unwrap();
        let mut single = Vec::new();
        write_single(
            &mut single,
            &data,
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
        let ratio = parallel.len() as f64 / single.len() as f64;
        assert!(
            ratio < 1.005,
            "parallel PNG is {ratio:.4}x the single-stream size"
        );
    }

    #[test]
    fn bounded_batches_keep_one_valid_stream_for_every_layout() {
        for (channels, color) in [
            (3, image::ExtendedColorType::Rgb8),
            (4, image::ExtendedColorType::Rgba8),
        ] {
            let data = screen_like(137, 79, channels);
            for level in [LEVEL, FAST_LEVEL] {
                for strips in [1, 3, 8] {
                    for batch_bytes in [1, 3_000, 20_000] {
                        let mut png = Vec::new();
                        write_strips(
                            &mut png,
                            &data,
                            137,
                            79,
                            color,
                            Encoding {
                                level,
                                strips: Some(strips),
                                max_chunk: 233,
                                batch_bytes,
                            },
                        )
                        .unwrap();
                        assert_round_trip(&png, &data, 137, 79, channels);
                    }
                }
            }
        }
    }

    #[test]
    fn capture_discards_only_a_fully_opaque_alpha_channel() {
        let mut pixels = vec![15, 26, 37, 255, 200, 0, 12, 255, 110, 170, 240, 255];
        for alpha in [255, 254, 128, 1, 0] {
            pixels[11] = alpha;
            let mut bytes = Vec::new();
            write_capture(&mut bytes, &pixels, 3, 1, image::ExtendedColorType::Rgba8).unwrap();
            assert_eq!(bytes[25], if alpha == 255 { 2 } else { 6 });
            assert_eq!(decode(&bytes).into_rgba8().into_raw(), pixels);
        }
    }

    #[test]
    fn falls_back_for_other_layouts() {
        let gray = vec![128u8; 64 * 32];
        let png = encode(&gray, 64, 32, image::ExtendedColorType::L8).unwrap();
        assert_eq!(decode(&png).to_luma8().into_raw(), gray);
        assert!(encode(&gray, 64, 32, image::ExtendedColorType::Rgb8).is_err());
    }

    #[test]
    fn fused_adaptive_filter_matches_unfused_reference_byte_for_byte() {
        fn ref_apply(kind: u8, bpp: usize, previous: &[u8], current: &[u8], out: &mut [u8]) {
            let len = current.len();
            match kind {
                1 => {
                    out[..bpp].copy_from_slice(&current[..bpp]);
                    for i in bpp..len {
                        out[i] = current[i].wrapping_sub(current[i - bpp]);
                    }
                }
                2 => {
                    for i in 0..len {
                        out[i] = current[i].wrapping_sub(previous[i]);
                    }
                }
                3 => {
                    for i in 0..bpp {
                        out[i] = current[i].wrapping_sub(previous[i] / 2);
                    }
                    for i in bpp..len {
                        let (a, b) = (current[i - bpp], previous[i]);
                        out[i] = current[i].wrapping_sub((a & b) + ((a ^ b) >> 1));
                    }
                }
                4 => {
                    for i in 0..bpp {
                        out[i] = current[i].wrapping_sub(previous[i]);
                    }
                    for i in bpp..len {
                        out[i] = current[i].wrapping_sub(paeth(
                            current[i - bpp],
                            previous[i],
                            previous[i - bpp],
                        ));
                    }
                }
                _ => out.copy_from_slice(current),
            }
        }

        fn ref_adaptive(bpp: usize, previous: &[u8], current: &[u8]) -> (u8, Vec<u8>) {
            if previous == current {
                return (2, vec![0u8; current.len()]);
            }
            let mut best_cost = u64::MAX;
            let mut best_kind = 0u8;
            let mut best = vec![0u8; current.len()];
            let mut cand = vec![0u8; current.len()];
            for kind in [2u8, 1, 3, 4] {
                ref_apply(kind, bpp, previous, current, &mut cand);
                let cost = sum_abs(&cand);
                if cost <= best_cost {
                    best_cost = cost;
                    best_kind = kind;
                    best.copy_from_slice(&cand);
                    if cost == 0 {
                        break;
                    }
                }
            }
            (best_kind, best)
        }

        let mut state = 0x51a7_9b3d_u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };

        for bpp in [3usize, 4] {
            for width in [1usize, 3, 17, 64, 257] {
                let stride = width * bpp;
                let cases: Vec<(Vec<u8>, Vec<u8>)> = vec![
                    (vec![0; stride], vec![0; stride]),
                    (vec![42; stride], vec![42; stride]),
                    (
                        vec![0; stride],
                        (0..stride).map(|i| (i as u8).wrapping_mul(7)).collect(),
                    ),
                    (
                        (0..stride).map(|i| i as u8).collect(),
                        (0..stride).map(|i| (i as u8).wrapping_add(13)).collect(),
                    ),
                    (
                        (0..stride).map(|_| next()).collect(),
                        (0..stride).map(|_| next()).collect(),
                    ),
                ];
                for (prev, curr) in cases {
                    let (ref_kind, ref_row) = ref_adaptive(bpp, &prev, &curr);
                    let mut out = vec![0xaa; stride];
                    let mut cand = vec![0x55; stride];
                    let got_kind = adaptive_filter(bpp, &prev, &curr, &mut out, &mut cand);
                    assert_eq!(got_kind, ref_kind, "kind mismatch bpp={bpp} width={width}");
                    assert_eq!(out, ref_row, "row mismatch bpp={bpp} width={width}");
                }
            }
        }
    }
}

#[cfg(test)]
mod speed_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    #[test]
    fn solid_rows_match_all_filters_including_ties() {
        let mut seed = 22u32;
        for bpp in [3, 4] {
            for width in [13, 86, 1024] {
                for step in 0..512 {
                    let mut pixel = || {
                        (0..bpp)
                            .map(|_| {
                                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                                (seed >> 24) as u8
                            })
                            .collect::<Vec<_>>()
                    };
                    let prev = pixel();
                    let cur = match step % 5 {
                        0 => vec![0; bpp],
                        1 => prev.iter().map(|v| v.saturating_sub(1)).collect(),
                        2 => prev.iter().map(|v| v >> 1).collect(),
                        _ => pixel(),
                    };
                    if prev == cur {
                        continue;
                    }
                    let previous = prev.repeat(width);
                    let current = cur.repeat(width);
                    let mut out = vec![33; current.len()];
                    let mut reference = vec![11; current.len()];
                    let mut scratch = vec![7; current.len()];
                    assert_eq!(
                        adaptive_filter(bpp, &previous, &current, &mut out, &mut scratch),
                        score_filters(bpp, &previous, &current, &mut reference, &mut scratch)
                    );
                    assert_eq!(out, reference);
                }
            }
        }
    }
    #[test]
    #[ignore = "optimized benchmark"]
    fn bench_gradient_filtering() {
        fn previous(
            bpp: usize,
            above: &[u8],
            row: &[u8],
            out: &mut [u8],
            scratch: &mut [u8],
        ) -> u8 {
            if above == row {
                out.fill(0);
                return 2;
            }
            score_filters(bpp, above, row, out, scratch)
        }
        let mut out = vec![0; 3840 * 4];
        let mut scratch = out.clone();
        for gradient in [true, false] {
            let pixels: Vec<_> = (0..256)
                .flat_map(|y| {
                    (0..3840).flat_map(move |x| {
                        let tone = if gradient { y } else { x * 97 + y * 23 };
                        [tone as u8, (tone * 7) as u8, 130, 255]
                    })
                })
                .collect();
            let mut times = [[std::time::Duration::ZERO; 2]; 15];
            for (i, pair) in times.iter_mut().enumerate() {
                for j in 0..2 {
                    let n = (i + j) % 2;
                    let run = [previous, adaptive_filter][n];
                    let start = Instant::now();
                    let rows = pixels.as_chunks::<{ 3840 * 4 }>().0;
                    for pair in rows.windows(2) {
                        black_box(run(
                            4,
                            black_box(&pair[0]),
                            black_box(&pair[1]),
                            &mut out,
                            &mut scratch,
                        ));
                        black_box(&out);
                    }
                    pair[n] = start.elapsed();
                }
            }
            for (i, name) in ["previous", "current"].iter().enumerate() {
                let mut samples = times.map(|pair| pair[i]);
                samples.sort_unstable();
                eprintln!("solid={gradient} {name} {:?}", samples[7]);
            }
        }
    }
}
