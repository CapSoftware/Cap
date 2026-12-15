use std::path::Path;

use ::md5::{Digest as _, Md5};
use image::ImageEncoder as _;

pub fn md5(bytes: &[u8]) -> [u8; 16] {
    let digest = Md5::digest(bytes);
    let mut output = [0; 16];
    output.copy_from_slice(&digest);
    output
}

pub fn read_cursor_events(
    reader: &mut dyn std::io::Read,
) -> Result<cap_project::CursorEvents, String> {
    cap_project::CursorEvents::load_from_reader(std::io::BufReader::new(reader))
}

pub fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let pixels = rgba.len() / 4;
    let len = pixels * 3;
    let mut rgb = Vec::with_capacity(len);
    let written = rgba_to_rgb_into(rgba, rgb.spare_capacity_mut(), pixels);
    unsafe { rgb.set_len(written) };
    rgb
}

fn rgba_to_rgb_into(rgba: &[u8], dst: &mut [std::mem::MaybeUninit<u8>], pixels: usize) -> usize {
    #[cfg(target_arch = "x86_64")]
    let done = if is_x86_feature_detected!("avx2") {
        unsafe { rgba_to_rgb_avx2(rgba.as_ptr(), dst.as_mut_ptr().cast::<u8>(), pixels) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0usize;
    let mut out_idx = done * 3;
    for px in rgba[done * 4..pixels * 4].chunks_exact(4) {
        dst[out_idx].write(px[0]);
        dst[out_idx + 1].write(px[1]);
        dst[out_idx + 2].write(px[2]);
        out_idx += 3;
    }
    pixels * 3
}

pub fn flatten_rgba_to_rgb_over_white(rgba: &[u8]) -> Vec<u8> {
    let pixels = rgba.len() / 4;
    let len = pixels * 3;
    let mut dst = Vec::with_capacity(len);
    let written = flatten_rgba_to_rgb_into(rgba, dst.spare_capacity_mut(), pixels);
    unsafe { dst.set_len(written) };
    dst
}

#[inline(always)]
fn blend_over_white_u8(channel: u8, alpha: u32, inv_white_plus_half: u32) -> u8 {
    let x = u32::from(channel) * alpha + inv_white_plus_half;
    ((x + 1 + (x >> 8)) >> 8) as u8
}

fn flatten_rgba_to_rgb_into(
    rgba: &[u8],
    dst: &mut [std::mem::MaybeUninit<u8>],
    pixels: usize,
) -> usize {
    #[cfg(target_arch = "x86_64")]
    let done = if is_x86_feature_detected!("avx2") {
        unsafe { flatten_rgba_to_rgb_avx2(rgba.as_ptr(), dst.as_mut_ptr().cast::<u8>(), pixels) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0usize;
    let mut out_idx = done * 3;
    for px in rgba[done * 4..pixels * 4].chunks_exact(4) {
        let alpha = px[3];
        if alpha == 255 {
            dst[out_idx].write(px[0]);
            dst[out_idx + 1].write(px[1]);
            dst[out_idx + 2].write(px[2]);
        } else if alpha == 0 {
            dst[out_idx].write(255);
            dst[out_idx + 1].write(255);
            dst[out_idx + 2].write(255);
        } else {
            let a = u32::from(alpha);
            let base = 255 * (255 - a) + 127;
            dst[out_idx].write(blend_over_white_u8(px[0], a, base));
            dst[out_idx + 1].write(blend_over_white_u8(px[1], a, base));
            dst[out_idx + 2].write(blend_over_white_u8(px[2], a, base));
        }
        out_idx += 3;
    }
    pixels * 3
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn store_rgb8(
    v: std::arch::x86_64::__m256i,
    shuf: std::arch::x86_64::__m256i,
    dst: *mut u8,
) {
    use std::arch::x86_64::*;
    let packed = _mm256_shuffle_epi8(v, shuf);
    let lo = _mm256_castsi256_si128(packed);
    let hi = _mm256_extracti128_si256::<1>(packed);
    let out0 = _mm_or_si128(lo, _mm_slli_si128::<12>(hi));
    let out1 = _mm_srli_si128::<4>(hi);
    unsafe {
        _mm_storeu_si128(dst.cast(), out0);
        _mm_storel_epi64(dst.add(16).cast(), out1);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn rgba_to_rgb_avx2(src: *const u8, dst: *mut u8, pixels: usize) -> usize {
    use std::arch::x86_64::*;
    let shuf = _mm256_setr_epi8(
        0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1, 0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13,
        14, -1, -1, -1, -1,
    );
    let chunks = pixels / 8;
    for chunk in 0..chunks {
        unsafe {
            let v = _mm256_loadu_si256(src.add(chunk * 32).cast());
            store_rgb8(v, shuf, dst.add(chunk * 24));
        }
    }
    chunks * 8
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn blend_half_over_white(
    px8: std::arch::x86_64::__m128i,
    c255: std::arch::x86_64::__m256i,
    c127: std::arch::x86_64::__m256i,
    c1: std::arch::x86_64::__m256i,
) -> std::arch::x86_64::__m256i {
    use std::arch::x86_64::*;
    let px16 = _mm256_cvtepu8_epi16(px8);
    let alpha = _mm256_shufflehi_epi16::<0xFF>(_mm256_shufflelo_epi16::<0xFF>(px16));
    let inv = _mm256_sub_epi16(c255, alpha);
    let white = _mm256_sub_epi16(_mm256_slli_epi16::<8>(inv), inv);
    let x = _mm256_add_epi16(
        _mm256_add_epi16(_mm256_mullo_epi16(px16, alpha), white),
        c127,
    );
    let rounded = _mm256_add_epi16(_mm256_add_epi16(x, c1), _mm256_srli_epi16::<8>(x));
    _mm256_srli_epi16::<8>(rounded)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn flatten_rgba_to_rgb_avx2(src: *const u8, dst: *mut u8, pixels: usize) -> usize {
    use std::arch::x86_64::*;
    let shuf = _mm256_setr_epi8(
        0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1, 0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13,
        14, -1, -1, -1, -1,
    );
    let alpha_mask = _mm256_set1_epi32(0xFF00_0000u32 as i32);
    let white128 = _mm_set1_epi8(-1);
    let c255 = _mm256_set1_epi16(255);
    let c127 = _mm256_set1_epi16(127);
    let c1 = _mm256_set1_epi16(1);
    let chunks = pixels / 8;
    for chunk in 0..chunks {
        unsafe {
            let v = _mm256_loadu_si256(src.add(chunk * 32).cast());
            let out = dst.add(chunk * 24);
            if _mm256_testc_si256(v, alpha_mask) != 0 {
                store_rgb8(v, shuf, out);
            } else if _mm256_testz_si256(v, alpha_mask) != 0 {
                _mm_storeu_si128(out.cast(), white128);
                _mm_storel_epi64(out.add(16).cast(), white128);
            } else {
                let lo = blend_half_over_white(_mm256_castsi256_si128(v), c255, c127, c1);
                let hi = blend_half_over_white(_mm256_extracti128_si256::<1>(v), c255, c127, c1);
                let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(lo, hi));
                store_rgb8(packed, shuf, out);
            }
        }
    }
    chunks * 8
}

pub fn encode_png_rgba(rgba: &[u8], width: u32, height: u32) -> image::ImageResult<Vec<u8>> {
    crate::png::encode(rgba, width, height, image::ExtendedColorType::Rgba8)
}

pub fn write_png_file(
    file: std::fs::File,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
    compression: image::codecs::png::CompressionType,
    filter: image::codecs::png::FilterType,
) -> image::ImageResult<()> {
    write_png(
        std::io::BufWriter::new(file),
        data,
        width,
        height,
        color,
        compression,
        filter,
    )
}

pub fn write_png<W: std::io::Write>(
    out: W,
    data: &[u8],
    width: u32,
    height: u32,
    color: image::ExtendedColorType,
    compression: image::codecs::png::CompressionType,
    filter: image::codecs::png::FilterType,
) -> image::ImageResult<()> {
    if compression == image::codecs::png::CompressionType::Default
        && filter == image::codecs::png::FilterType::Adaptive
    {
        return crate::png::write(out, data, width, height, color);
    }
    let encoder = image::codecs::png::PngEncoder::new_with_quality(out, compression, filter);
    encoder.write_image(data, width, height, color)
}

pub fn encode_jpeg_rgb(
    rgb: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> image::ImageResult<Vec<u8>> {
    let mut buffer = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality).encode(
        rgb,
        width,
        height,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(buffer)
}

pub fn encode_jpeg_rgba_as_rgb(
    rgba: &image::RgbaImage,
    quality: u8,
) -> image::ImageResult<Vec<u8>> {
    let rgb = rgba_to_rgb(rgba.as_raw());
    encode_jpeg_rgb(&rgb, rgba.width(), rgba.height(), quality)
}

pub fn save_rgb_image(
    rgb: &image::RgbImage,
    path: &Path,
    format: image::ImageFormat,
) -> image::ImageResult<()> {
    rgb.save_with_format(path, format)
}

pub fn open_image(path: &Path) -> image::ImageResult<image::DynamicImage> {
    image::open(path)
}

pub fn decode_image_file(path: &Path) -> Result<image::DynamicImage, String> {
    image::ImageReader::open(path)
        .map_err(|e| format!("Failed to open image: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Failed to detect image format: {e}"))?
        .decode()
        .map_err(|e| format!("Failed to decode image: {e}"))
}

pub fn inspect_overlay_image(encoded: &[u8]) -> Result<(&'static str, u32, u32), String> {
    use image::ImageDecoder as _;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(encoded))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let extension = match reader.format() {
        Some(image::ImageFormat::Png) => "png",
        Some(image::ImageFormat::Jpeg) => "jpg",
        Some(image::ImageFormat::WebP) => "webp",
        Some(image::ImageFormat::Gif) => "gif",
        Some(image::ImageFormat::Bmp) => "bmp",
        _ => return Err("Choose a PNG, JPEG, WebP, GIF or BMP image".into()),
    };
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|error| {
        format!("Cannot decode image (maximum 32,768 pixels per side): {error}")
    })?;
    let (source_width, source_height) = decoder.dimensions();
    if source_width == 0
        || source_height == 0
        || u64::from(source_width) * u64::from(source_height) > 16_777_216
        || decoder.total_bytes() > 128 * 1024 * 1024
    {
        return Err("Images must have at most 16,777,216 pixels (32,768 per side) and decode to at most 128 MiB".into());
    }
    let orientation = decoder.orientation().map_err(|error| error.to_string())?;
    let decoded = image::DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("Cannot decode image: {error}"))?;
    use image::metadata::Orientation;
    let (width, height) = match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (decoded.height(), decoded.width()),
        _ => (decoded.width(), decoded.height()),
    };
    Ok((extension, width, height))
}

pub fn decode_jpeg_to_bgra(bytes: &[u8]) -> Option<image::RgbaImage> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).ok()?;
    let mut rgba = decoded.into_rgba8();
    crate::frame::swap_red_blue(&mut rgba);
    Some(rgba)
}

pub fn compress_image_jpeg(path: &Path) -> Result<Vec<u8>, String> {
    let img = image::ImageReader::open(path)
        .map_err(|error| format!("Failed to open image: {error}"))?
        .decode()
        .map_err(|error| format!("Failed to decode image: {error}"))?;
    let resized = img.resize(
        img.width() / 2,
        img.height() / 2,
        image::imageops::FilterType::Nearest,
    );
    let mut buffer = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, 30);
    encoder
        .encode(
            resized.as_bytes(),
            resized.width(),
            resized.height(),
            resized.color().into(),
        )
        .map_err(|error| format!("Failed to compress image: {error}"))?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_reference_digest() {
        assert_eq!(
            md5(b""),
            [
                0xd4, 0x1d, 0x8c, 0xd9, 0x8f, 0x00, 0xb2, 0x04, 0xe9, 0x80, 0x09, 0x98, 0xec, 0xf8,
                0x42, 0x7e
            ]
        );
    }

    #[test]
    fn rgba_to_rgb_drops_alpha() {
        assert_eq!(
            rgba_to_rgb(&[1, 2, 3, 4, 5, 6, 7, 8]),
            vec![1, 2, 3, 5, 6, 7]
        );
    }

    #[test]
    fn fused_flatten_to_rgb_matches_two_step() {
        let rgba: Vec<u8> = (0..=255u8)
            .flat_map(|alpha| {
                (0..=255u8).flat_map(move |channel| {
                    [channel, 255 - channel, channel.wrapping_mul(17), alpha]
                })
            })
            .collect();
        assert_eq!(
            flatten_rgba_to_rgb_over_white(&rgba),
            rgba_to_rgb(&crate::screenshot::flatten_onto_white(&rgba))
        );
        assert_eq!(flatten_rgba_to_rgb_over_white(&[]), Vec::<u8>::new());
        let trailing: [u8; 7] = [10, 20, 30, 40, 50, 60, 70];
        assert_eq!(
            flatten_rgba_to_rgb_over_white(&trailing),
            rgba_to_rgb(&crate::screenshot::flatten_onto_white(&trailing))
        );
    }

    fn extend_flatten_rgba_to_rgb_over_white(rgba: &[u8]) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
        for px in rgba.chunks_exact(4) {
            let alpha = px[3];
            if alpha == 255 {
                rgb.extend_from_slice(&[px[0], px[1], px[2]]);
            } else if alpha == 0 {
                rgb.extend_from_slice(&[255, 255, 255]);
            } else {
                let a = u32::from(alpha);
                let inv = 255 - a;
                rgb.extend_from_slice(&[
                    ((u32::from(px[0]) * a + 255 * inv + 127) / 255) as u8,
                    ((u32::from(px[1]) * a + 255 * inv + 127) / 255) as u8,
                    ((u32::from(px[2]) * a + 255 * inv + 127) / 255) as u8,
                ]);
            }
        }
        rgb
    }

    fn rgba_with_alpha(pixels: usize, alpha_of: impl Fn(usize) -> u8) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(pixels * 4);
        for i in 0..pixels {
            rgba.extend_from_slice(&[
                (i & 0xff) as u8,
                ((i >> 4) & 0xff) as u8,
                i.wrapping_mul(17) as u8,
                alpha_of(i),
            ]);
        }
        rgba
    }

    #[test]
    fn flatten_rgba_to_rgb_over_white_matches_extend_formula() {
        assert_eq!(flatten_rgba_to_rgb_over_white(&[1, 2, 3, 255]), [1, 2, 3]);
        assert_eq!(
            flatten_rgba_to_rgb_over_white(&[1, 2, 3, 0]),
            [255, 255, 255]
        );
        assert_eq!(
            flatten_rgba_to_rgb_over_white(&[10, 0, 255, 128]),
            [132, 127, 255]
        );

        let opaque = rgba_with_alpha(256, |_| 255);
        let transparent = rgba_with_alpha(256, |_| 0);
        let mixed = rgba_with_alpha(256, |i| match i % 3 {
            0 => 0,
            1 => 255,
            _ => (i * 17) as u8,
        });
        let every_pair: Vec<u8> = (0..65_536 + 5)
            .flat_map(|i: usize| {
                let c = (i & 0xff) as u8;
                [c, c.wrapping_add(85), c.wrapping_add(170), (i >> 8) as u8]
            })
            .collect();
        for rgba in [&opaque[..], &transparent[..], &mixed[..], &every_pair[..]] {
            assert_eq!(
                flatten_rgba_to_rgb_over_white(rgba),
                extend_flatten_rgba_to_rgb_over_white(rgba)
            );
        }
    }

    #[test]
    fn png_round_trips_rgba() {
        use image::ImageEncoder as _;

        let samples = [
            vec![10, 20, 30, 40, 50, 60, 70, 255],
            (0..=255u8)
                .flat_map(|value| [value, 255 - value, value.wrapping_mul(17), value])
                .collect(),
        ];
        for (rgba, (width, height)) in samples.into_iter().zip([(2, 1), (16, 16)]) {
            let png = encode_png_rgba(&rgba, width, height).unwrap();
            let parallel =
                crate::png::encode(&rgba, width, height, image::ExtendedColorType::Rgba8).unwrap();
            assert_eq!(png, parallel);
            let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (width, height));
            assert_eq!(decoded.as_raw(), &rgba);

            let mut reference = Vec::new();
            image::codecs::png::PngEncoder::new(&mut reference)
                .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
                .unwrap();
            let reference = image::load_from_memory(&reference).unwrap().to_rgba8();
            assert_eq!(decoded.as_raw(), reference.as_raw());
        }
        assert!(encode_png_rgba(&[0, 0, 0, 0], 2, 1).is_err());
    }

    #[test]
    fn jpeg_paths_agree_on_the_same_pixels() {
        let rgba = image::RgbaImage::from_fn(9, 7, |x, y| {
            image::Rgba([(x * 20) as u8, (y * 30) as u8, 90, 128])
        });
        let from_slice = encode_jpeg_rgb(&rgba_to_rgb(rgba.as_raw()), 9, 7, 80).unwrap();
        let from_image = encode_jpeg_rgba_as_rgb(&rgba, 80).unwrap();
        assert_eq!(from_slice, from_image);
        let bgra = decode_jpeg_to_bgra(&from_slice).unwrap();
        assert_eq!(bgra.dimensions(), (9, 7));
    }

    #[test]
    fn reads_cursor_events_and_reports_errors() {
        let events = read_cursor_events(&mut &br#"{"clicks":[],"moves":[]}"#[..]).unwrap();
        assert!(events.clicks.is_empty() && events.moves.is_empty());
        assert!(
            read_cursor_events(&mut &b"{"[..])
                .unwrap_err()
                .starts_with("Failed to parse cursor data: ")
        );
    }
}

#[cfg(test)]
#[path = "codec_overlay_tests.rs"]
mod overlay_inspection_tests;
