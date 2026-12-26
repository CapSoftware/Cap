use std::{mem::MaybeUninit, path::Path};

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
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified above.
            return unsafe { rgba_to_rgb_avx2(rgba) };
        }
        if is_x86_feature_detected!("ssse3") {
            // SAFETY: SSSE3 is verified above.
            return unsafe { rgba_to_rgb_ssse3(rgba) };
        }
    }

    rgba_to_rgb_scalar(rgba)
}

fn rgba_to_rgb_scalar(rgba: &[u8]) -> Vec<u8> {
    let out_len = rgba.len() / 4 * 3;
    if out_len == 0 {
        return Vec::new();
    }
    let mut rgb = Vec::with_capacity(out_len);
    let dst = rgb.spare_capacity_mut();
    for (src, out) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst[..out_len].as_chunks_mut::<3>().0)
    {
        out[0] = MaybeUninit::new(src[0]);
        out[1] = MaybeUninit::new(src[1]);
        out[2] = MaybeUninit::new(src[2]);
    }
    // SAFETY: the loop writes all out_len bytes before set_len.
    unsafe { rgb.set_len(out_len) };
    rgb
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn rgba_to_rgb_avx2(rgba: &[u8]) -> Vec<u8> {
    use std::arch::x86_64::*;

    let pixels = rgba.len() / 4;
    let out_len = pixels * 3;
    if out_len == 0 {
        return Vec::new();
    }
    let mut rgb = Vec::<u8>::with_capacity(out_len);
    let src = rgba.as_ptr();
    let dst: *mut u8 = rgb.as_mut_ptr();
    // vpshufb operates independently per 16-byte lane, so the mask repeats.
    let mask = _mm256_setr_epi8(
        0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1, 0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13,
        14, -1, -1, -1, -1,
    );
    let mut in_off = 0usize;
    let mut out_off = 0usize;
    // SAFETY: out_off = 24k, in_off = 32k, out_len = 3 * pixels. The guard
    // out_off + 28 <= out_len keeps both 16-byte stores (covering [out_off..out_off+28])
    // in bounds and implies pixels >= 8k + 10, so in_off + 32 <= 4 * pixels <= rgba.len().
    // At least 2 pixels remain after the loop, so the tail overwrites the 4 trailing pad bytes.
    unsafe {
        while out_off + 28 <= out_len {
            let v = _mm256_loadu_si256(src.add(in_off).cast());
            let p = _mm256_shuffle_epi8(v, mask);
            _mm_storeu_si128(dst.add(out_off).cast(), _mm256_castsi256_si128(p));
            _mm_storeu_si128(
                dst.add(out_off + 12).cast(),
                _mm256_extracti128_si256::<1>(p),
            );
            in_off += 32;
            out_off += 24;
        }
        while in_off < pixels * 4 {
            *dst.add(out_off) = *src.add(in_off);
            *dst.add(out_off + 1) = *src.add(in_off + 1);
            *dst.add(out_off + 2) = *src.add(in_off + 2);
            in_off += 4;
            out_off += 3;
        }
        rgb.set_len(out_len);
    }
    rgb
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn rgba_to_rgb_ssse3(rgba: &[u8]) -> Vec<u8> {
    use std::arch::x86_64::*;

    let pixels = rgba.len() / 4;
    let out_len = pixels * 3;
    if out_len == 0 {
        return Vec::new();
    }
    let mut rgb = Vec::<u8>::with_capacity(out_len);
    let src = rgba.as_ptr();
    let dst: *mut u8 = rgb.as_mut_ptr();
    let mask = _mm_setr_epi8(0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1);
    let mut in_off = 0usize;
    let mut out_off = 0usize;
    // SAFETY: out_off = 12k, in_off = 16k, out_len = 3 * pixels. The guard
    // out_off + 16 <= out_len keeps the store in bounds and implies pixels >= 4k + 6,
    // so in_off + 16 <= 4 * pixels <= rgba.len(). The tail overwrites the 4 trailing pad bytes.
    unsafe {
        while out_off + 16 <= out_len {
            let v = _mm_loadu_si128(src.add(in_off).cast());
            let p = _mm_shuffle_epi8(v, mask);
            _mm_storeu_si128(dst.add(out_off).cast(), p);
            in_off += 16;
            out_off += 12;
        }
        while in_off < pixels * 4 {
            *dst.add(out_off) = *src.add(in_off);
            *dst.add(out_off + 1) = *src.add(in_off + 1);
            *dst.add(out_off + 2) = *src.add(in_off + 2);
            in_off += 4;
            out_off += 3;
        }
        rgb.set_len(out_len);
    }
    rgb
}

// Rewrites (c * a + 255 * (255 - a) + 127) / 255 as (65_152 - a * (255 - c)) / 255,
// keeping intermediates in u16 (max 65_152 + 1 + 254 = 65_407) with exact / 255.
#[inline(always)]
fn blend_channel_over_white(channel: u8, alpha: u32) -> u8 {
    let num = 65_152 - alpha * (255 - u32::from(channel));
    ((num + 1 + (num >> 8)) >> 8) as u8
}

pub fn flatten_rgba_to_rgb_over_white(rgba: &[u8]) -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified above.
            return unsafe { flatten_rgba_to_rgb_over_white_avx2(rgba) };
        }
        if is_x86_feature_detected!("sse4.1") {
            // SAFETY: SSE4.1 (and SSSE3, which it implies) is verified above.
            return unsafe { flatten_rgba_to_rgb_over_white_sse41(rgba) };
        }
    }

    flatten_rgba_to_rgb_over_white_scalar(rgba)
}

fn flatten_rgba_to_rgb_over_white_scalar(rgba: &[u8]) -> Vec<u8> {
    let out_len = rgba.len() / 4 * 3;
    if out_len == 0 {
        return Vec::new();
    }
    let mut dst = Vec::with_capacity(out_len);
    let spare = dst.spare_capacity_mut();
    for (px, out) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(spare[..out_len].as_chunks_mut::<3>().0)
    {
        let alpha = px[3];
        if alpha == 255 {
            out[0] = MaybeUninit::new(px[0]);
            out[1] = MaybeUninit::new(px[1]);
            out[2] = MaybeUninit::new(px[2]);
        } else if alpha == 0 {
            out[0] = MaybeUninit::new(255);
            out[1] = MaybeUninit::new(255);
            out[2] = MaybeUninit::new(255);
        } else {
            let a = u32::from(alpha);
            out[0] = MaybeUninit::new(blend_channel_over_white(px[0], a));
            out[1] = MaybeUninit::new(blend_channel_over_white(px[1], a));
            out[2] = MaybeUninit::new(blend_channel_over_white(px[2], a));
        }
    }
    // SAFETY: the loop writes all out_len bytes before set_len.
    unsafe { dst.set_len(out_len) };
    dst
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn flatten_rgba_to_rgb_over_white_avx2(rgba: &[u8]) -> Vec<u8> {
    use std::arch::x86_64::*;

    let pixels = rgba.len() / 4;
    let out_len = pixels * 3;
    if out_len == 0 {
        return Vec::new();
    }
    let mut dst = Vec::<u8>::with_capacity(out_len);
    let src_ptr = rgba.as_ptr();
    let dst_ptr: *mut u8 = dst.as_mut_ptr();
    let zero = _mm256_setzero_si256();
    let v255 = _mm256_set1_epi16(255);
    let v65152 = _mm256_set1_epi16(65_152u16 as i16);
    let v1 = _mm256_set1_epi16(1);
    let alpha_mask = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let all_white = _mm_set1_epi8(0xffu8 as i8);
    let pack_mask = _mm256_setr_epi8(
        0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1, 0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13,
        14, -1, -1, -1, -1,
    );
    let mut in_off = 0usize;
    let mut out_off = 0usize;
    // SAFETY: same loop bound proof as rgba_to_rgb_avx2.
    unsafe {
        while out_off + 28 <= out_len {
            let v = _mm256_loadu_si256(src_ptr.add(in_off).cast());
            let alphas = _mm256_and_si256(v, alpha_mask);
            let packed = if _mm256_testc_si256(alphas, alpha_mask) != 0 {
                _mm256_shuffle_epi8(v, pack_mask)
            } else if _mm256_testz_si256(alphas, alpha_mask) != 0 {
                _mm_storeu_si128(dst_ptr.add(out_off).cast(), all_white);
                _mm_storeu_si128(dst_ptr.add(out_off + 12).cast(), all_white);
                in_off += 32;
                out_off += 24;
                continue;
            } else {
                let lo = _mm256_unpacklo_epi8(v, zero);
                let hi = _mm256_unpackhi_epi8(v, zero);
                let lo_a = _mm256_shufflehi_epi16::<0xff>(_mm256_shufflelo_epi16::<0xff>(lo));
                let hi_a = _mm256_shufflehi_epi16::<0xff>(_mm256_shufflelo_epi16::<0xff>(hi));
                let lo_num =
                    _mm256_sub_epi16(v65152, _mm256_mullo_epi16(lo_a, _mm256_sub_epi16(v255, lo)));
                let hi_num =
                    _mm256_sub_epi16(v65152, _mm256_mullo_epi16(hi_a, _mm256_sub_epi16(v255, hi)));
                let lo_out = _mm256_srli_epi16::<8>(_mm256_add_epi16(
                    _mm256_add_epi16(lo_num, v1),
                    _mm256_srli_epi16::<8>(lo_num),
                ));
                let hi_out = _mm256_srli_epi16::<8>(_mm256_add_epi16(
                    _mm256_add_epi16(hi_num, v1),
                    _mm256_srli_epi16::<8>(hi_num),
                ));
                _mm256_shuffle_epi8(_mm256_packus_epi16(lo_out, hi_out), pack_mask)
            };
            _mm_storeu_si128(dst_ptr.add(out_off).cast(), _mm256_castsi256_si128(packed));
            _mm_storeu_si128(
                dst_ptr.add(out_off + 12).cast(),
                _mm256_extracti128_si256::<1>(packed),
            );
            in_off += 32;
            out_off += 24;
        }
        while in_off < pixels * 4 {
            let a = u32::from(*src_ptr.add(in_off + 3));
            *dst_ptr.add(out_off) = blend_channel_over_white(*src_ptr.add(in_off), a);
            *dst_ptr.add(out_off + 1) = blend_channel_over_white(*src_ptr.add(in_off + 1), a);
            *dst_ptr.add(out_off + 2) = blend_channel_over_white(*src_ptr.add(in_off + 2), a);
            in_off += 4;
            out_off += 3;
        }
        dst.set_len(out_len);
    }
    dst
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn flatten_rgba_to_rgb_over_white_sse41(rgba: &[u8]) -> Vec<u8> {
    use std::arch::x86_64::*;

    let pixels = rgba.len() / 4;
    let out_len = pixels * 3;
    if out_len == 0 {
        return Vec::new();
    }
    let mut dst = Vec::<u8>::with_capacity(out_len);
    let src_ptr = rgba.as_ptr();
    let dst_ptr: *mut u8 = dst.as_mut_ptr();
    let zero = _mm_setzero_si128();
    let v255 = _mm_set1_epi16(255);
    let v65152 = _mm_set1_epi16(65_152u16 as i16);
    let v1 = _mm_set1_epi16(1);
    let alpha_mask = _mm_set1_epi32(0xff00_0000u32 as i32);
    let all_white = _mm_set1_epi8(0xffu8 as i8);
    let pack_mask = _mm_setr_epi8(0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1);
    let mut in_off = 0usize;
    let mut out_off = 0usize;
    // SAFETY: same loop bound proof as rgba_to_rgb_ssse3.
    unsafe {
        while out_off + 16 <= out_len {
            let v = _mm_loadu_si128(src_ptr.add(in_off).cast());
            let alphas = _mm_and_si128(v, alpha_mask);
            let packed = if _mm_testc_si128(alphas, alpha_mask) != 0 {
                _mm_shuffle_epi8(v, pack_mask)
            } else if _mm_testz_si128(alphas, alpha_mask) != 0 {
                all_white
            } else {
                let lo = _mm_unpacklo_epi8(v, zero);
                let hi = _mm_unpackhi_epi8(v, zero);
                let lo_a = _mm_shufflehi_epi16::<0xff>(_mm_shufflelo_epi16::<0xff>(lo));
                let hi_a = _mm_shufflehi_epi16::<0xff>(_mm_shufflelo_epi16::<0xff>(hi));
                let lo_num = _mm_sub_epi16(v65152, _mm_mullo_epi16(lo_a, _mm_sub_epi16(v255, lo)));
                let hi_num = _mm_sub_epi16(v65152, _mm_mullo_epi16(hi_a, _mm_sub_epi16(v255, hi)));
                let lo_out = _mm_srli_epi16::<8>(_mm_add_epi16(
                    _mm_add_epi16(lo_num, v1),
                    _mm_srli_epi16::<8>(lo_num),
                ));
                let hi_out = _mm_srli_epi16::<8>(_mm_add_epi16(
                    _mm_add_epi16(hi_num, v1),
                    _mm_srli_epi16::<8>(hi_num),
                ));
                _mm_shuffle_epi8(_mm_packus_epi16(lo_out, hi_out), pack_mask)
            };
            _mm_storeu_si128(dst_ptr.add(out_off).cast(), packed);
            in_off += 16;
            out_off += 12;
        }
        while in_off < pixels * 4 {
            let a = u32::from(*src_ptr.add(in_off + 3));
            *dst_ptr.add(out_off) = blend_channel_over_white(*src_ptr.add(in_off), a);
            *dst_ptr.add(out_off + 1) = blend_channel_over_white(*src_ptr.add(in_off + 1), a);
            *dst_ptr.add(out_off + 2) = blend_channel_over_white(*src_ptr.add(in_off + 2), a);
            in_off += 4;
            out_off += 3;
        }
        dst.set_len(out_len);
    }
    dst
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
    use image::buffer::ConvertBuffer as _;
    let rgb: image::RgbImage = rgba.convert();
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality).encode_image(&rgb)?;
    Ok(encoded)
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
        for rgba in [&opaque[..], &transparent[..], &mixed[..]] {
            assert_eq!(
                flatten_rgba_to_rgb_over_white(rgba),
                extend_flatten_rgba_to_rgb_over_white(rgba)
            );
        }
    }

    #[test]
    fn rgb_kernels_match_reference_across_tails_and_dispatch_paths() {
        let exhaustive: Vec<u8> = (0..=255u8)
            .flat_map(|alpha| {
                (0..=255u8).flat_map(move |channel| {
                    [channel, 255 - channel, channel.wrapping_mul(17), alpha]
                })
            })
            .collect();
        let expected_rgb = rgba_to_rgb_scalar(&exhaustive);
        let expected_flat = extend_flatten_rgba_to_rgb_over_white(&exhaustive);

        assert_eq!(rgba_to_rgb(&exhaustive), expected_rgb);
        assert_eq!(flatten_rgba_to_rgb_over_white(&exhaustive), expected_flat);
        assert_eq!(
            flatten_rgba_to_rgb_over_white_scalar(&exhaustive),
            expected_flat
        );

        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("ssse3") {
                assert_eq!(unsafe { rgba_to_rgb_ssse3(&exhaustive) }, expected_rgb);
            }
            if is_x86_feature_detected!("sse4.1") {
                assert_eq!(
                    unsafe { flatten_rgba_to_rgb_over_white_sse41(&exhaustive) },
                    expected_flat
                );
            }
            if is_x86_feature_detected!("avx2") {
                assert_eq!(unsafe { rgba_to_rgb_avx2(&exhaustive) }, expected_rgb);
                assert_eq!(
                    unsafe { flatten_rgba_to_rgb_over_white_avx2(&exhaustive) },
                    expected_flat
                );
            }
        }

        for len in 0..=67 {
            let slice = &exhaustive[..len];
            let exp_rgb = rgba_to_rgb_scalar(slice);
            let exp_flat = extend_flatten_rgba_to_rgb_over_white(slice);
            assert_eq!(rgba_to_rgb(slice), exp_rgb, "rgba_to_rgb len={len}");
            assert_eq!(
                flatten_rgba_to_rgb_over_white(slice),
                exp_flat,
                "flatten len={len}"
            );
            assert_eq!(
                flatten_rgba_to_rgb_over_white_scalar(slice),
                exp_flat,
                "flatten_scalar len={len}"
            );
            #[cfg(target_arch = "x86_64")]
            {
                if is_x86_feature_detected!("ssse3") {
                    assert_eq!(unsafe { rgba_to_rgb_ssse3(slice) }, exp_rgb);
                }
                if is_x86_feature_detected!("sse4.1") {
                    assert_eq!(
                        unsafe { flatten_rgba_to_rgb_over_white_sse41(slice) },
                        exp_flat
                    );
                }
                if is_x86_feature_detected!("avx2") {
                    assert_eq!(unsafe { rgba_to_rgb_avx2(slice) }, exp_rgb);
                    assert_eq!(
                        unsafe { flatten_rgba_to_rgb_over_white_avx2(slice) },
                        exp_flat
                    );
                }
            }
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
