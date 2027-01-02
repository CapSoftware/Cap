//! A saved screenshot's resolution and colour profile, written around the
//! encoded bytes (PNG chunks, JPEG segments, WebP chunks) so the pixel data
//! itself is never touched.

use std::io::{Read as _, Write};
use std::sync::{Arc, OnceLock};

/// Pixels per inch at a scale of 1: macOS lays out in 72 dpi points, Windows
/// and Linux in 96 dpi units, so a capture there reads at its true size.
pub const POINT_DPI: f64 = if cfg!(target_os = "macos") { 72. } else { 96. };
/// Largest colour profile read back from a file.
const MAX_PROFILE: usize = 4 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Colour {
    /// Untagged: viewers assume sRGB.
    #[default]
    Untagged,
    Srgb,
    /// An ICC profile, uncompressed.
    Profile(Arc<[u8]>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageMeta {
    /// Pixels per inch; `None` writes no resolution.
    pub dpi: Option<f64>,
    pub colour: Colour,
}

impl ImageMeta {
    /// The resolution for a capture taken at `scale` pixels per point.
    pub fn dpi_for_scale(scale: f64) -> Option<f64> {
        (scale.is_finite() && scale > 0.).then(|| POINT_DPI * scale)
    }

    pub fn is_empty(&self) -> bool {
        self.dpi.is_none() && self.colour == Colour::Untagged
    }
}

/// The sRGB profile, for formats that have no compact sRGB marker.
pub fn srgb_profile() -> Option<Arc<[u8]>> {
    static PROFILE: OnceLock<Option<Arc<[u8]>>> = OnceLock::new();
    PROFILE
        .get_or_init(|| {
            moxcms::ColorProfile::new_srgb()
                .encode()
                .ok()
                .map(Arc::from)
        })
        .clone()
}

fn profile_bytes(colour: &Colour) -> Option<Arc<[u8]>> {
    match colour {
        Colour::Untagged => None,
        Colour::Srgb => srgb_profile(),
        Colour::Profile(bytes) => Some(bytes.clone()),
    }
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The signature and the IHDR chunk, which always comes first.
const PNG_HEAD: usize = 8 + 4 + 4 + 13 + 4;

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = crc32fast::Hasher::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}

/// The chunks that go right after IHDR: the colour (`sRGB` or `iCCP`), then
/// the resolution (`pHYs`, pixels per metre).
pub fn png_chunks(meta: &ImageMeta) -> Vec<u8> {
    let mut out = Vec::new();
    match &meta.colour {
        Colour::Untagged => {}
        // Perceptual intent, the marker the sRGB option has always written.
        Colour::Srgb => png_chunk(&mut out, b"sRGB", &[0]),
        Colour::Profile(profile) => {
            // Name, its terminator, then compression method 0 (zlib).
            let mut zlib = flate2::write::ZlibEncoder::new(
                b"ICC Profile\0\0".to_vec(),
                flate2::Compression::default(),
            );
            if zlib.write_all(profile).is_ok()
                && let Ok(data) = zlib.finish()
            {
                png_chunk(&mut out, b"iCCP", &data);
            }
        }
    }
    if let Some(dpi) = meta.dpi {
        let per_metre = (dpi / 0.0254).round() as u32;
        let mut data = Vec::with_capacity(9);
        data.extend_from_slice(&per_metre.to_be_bytes());
        data.extend_from_slice(&per_metre.to_be_bytes());
        data.push(1);
        png_chunk(&mut out, b"pHYs", &data);
    }
    out
}

/// Each chunk before the image data: (type, data range).
fn png_header_chunks(png: &[u8]) -> Vec<([u8; 4], std::ops::Range<usize>)> {
    let mut chunks = Vec::new();
    if !png.starts_with(PNG_SIGNATURE) {
        return chunks;
    }
    let mut at = PNG_SIGNATURE.len();
    while at + 12 <= png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = png[at + 4..at + 8].try_into().unwrap();
        let Some(end) = (at + 12)
            .checked_add(length)
            .filter(|end| *end <= png.len())
        else {
            break;
        };
        if &kind == b"IDAT" || &kind == b"IEND" {
            break;
        }
        chunks.push((kind, at + 8..at + 8 + length));
        at = end;
    }
    chunks
}

fn has_valid_png_ihdr(png: &[u8]) -> bool {
    png.len() >= PNG_HEAD
        && png.starts_with(PNG_SIGNATURE)
        && &png[8..16] == b"\x00\x00\x00\x0dIHDR"
}

/// `png` with `meta` after its IHDR, replacing any resolution or colour
/// chunks it had. Anything that is not a PNG comes back as it was.
pub fn tag_png(png: Vec<u8>, meta: &ImageMeta) -> Vec<u8> {
    if !has_valid_png_ihdr(&png) {
        return png;
    }
    let replaced: Vec<std::ops::Range<usize>> = png_header_chunks(&png)
        .into_iter()
        .filter(|(kind, _)| matches!(kind, b"pHYs" | b"sRGB" | b"iCCP"))
        .map(|(_, data)| data.start - 8..data.end + 4)
        .filter(|range| range.start >= PNG_HEAD)
        .collect();
    let chunks = png_chunks(meta);
    if chunks.is_empty() && replaced.is_empty() {
        return png;
    }
    let mut out = Vec::with_capacity(png.len() + chunks.len());
    out.extend_from_slice(&png[..PNG_HEAD]);
    out.extend_from_slice(&chunks);
    let mut at = PNG_HEAD;
    for range in replaced {
        out.extend_from_slice(&png[at..range.start]);
        at = range.end;
    }
    out.extend_from_slice(&png[at..]);
    out
}

pub fn read_png(png: &[u8]) -> ImageMeta {
    let mut meta = ImageMeta::default();
    for (kind, range) in png_header_chunks(png) {
        let data = &png[range];
        match &kind {
            b"pHYs" if data.len() == 9 && data[8] == 1 => {
                let per_metre = u32::from_be_bytes(data[..4].try_into().unwrap());
                if per_metre > 0 {
                    meta.dpi = Some(f64::from(per_metre) * 0.0254);
                }
            }
            b"sRGB" => meta.colour = Colour::Srgb,
            b"iCCP" => {
                let Some(name_end) = data.iter().position(|byte| *byte == 0) else {
                    continue;
                };
                let Some(compressed) = data.get(name_end + 2..) else {
                    continue;
                };
                let mut profile = Vec::new();
                let read = flate2::read::ZlibDecoder::new(compressed)
                    .take(MAX_PROFILE as u64 + 1)
                    .read_to_end(&mut profile);
                if read.is_ok() && profile.len() <= MAX_PROFILE && !profile.is_empty() {
                    meta.colour = Colour::Profile(profile.into());
                }
            }
            _ => {}
        }
    }
    meta
}

/// `png` with a `tEXt` chunk (`keyword`, `text`) right after its IHDR,
/// replacing one with the same keyword. Anything that is not a PNG comes back
/// as it was.
pub fn with_text(png: Vec<u8>, keyword: &str, text: &str) -> Vec<u8> {
    if !has_valid_png_ihdr(&png) {
        return png;
    }
    let mut data = keyword.as_bytes().to_vec();
    data.push(0);
    data.extend_from_slice(text.as_bytes());
    let mut chunk = Vec::new();
    png_chunk(&mut chunk, b"tEXt", &data);
    let replaced: Vec<std::ops::Range<usize>> = png_header_chunks(&png)
        .into_iter()
        .filter(|(kind, range)| {
            kind == b"tEXt"
                && png[range.clone()].split(|byte| *byte == 0).next() == Some(keyword.as_bytes())
        })
        .map(|(_, data)| data.start - 8..data.end + 4)
        .filter(|range| range.start >= PNG_HEAD)
        .collect();
    let mut out = Vec::with_capacity(png.len() + chunk.len());
    out.extend_from_slice(&png[..PNG_HEAD]);
    out.extend_from_slice(&chunk);
    let mut at = PNG_HEAD;
    for range in replaced {
        out.extend_from_slice(&png[at..range.start]);
        at = range.end;
    }
    out.extend_from_slice(&png[at..]);
    out
}

/// The text a PNG's `tEXt` chunk holds for `keyword`, before its image data.
pub fn read_text(png: &[u8], keyword: &str) -> Option<String> {
    png_header_chunks(png)
        .into_iter()
        .find_map(|(kind, range)| {
            let data = &png[range];
            let split = data.iter().position(|byte| *byte == 0)?;
            (&kind == b"tEXt" && &data[..split] == keyword.as_bytes())
                .then(|| String::from_utf8_lossy(&data[split + 1..]).into_owned())
        })
}

/// Passes a PNG through to `inner`, adding `chunks` right after its IHDR, so
/// an encoder can stream straight to a file.
pub struct PngChunkWriter<W: Write> {
    inner: W,
    head: Vec<u8>,
    chunks: Vec<u8>,
    passed: bool,
}

impl<W: Write> PngChunkWriter<W> {
    pub fn new(inner: W, chunks: Vec<u8>) -> Self {
        Self {
            inner,
            head: Vec::with_capacity(PNG_HEAD),
            passed: chunks.is_empty(),
            chunks,
        }
    }

    fn release_head(&mut self) -> std::io::Result<()> {
        self.passed = true;
        self.inner.write_all(&self.head)?;
        if self.head.len() == PNG_HEAD && &self.head[12..16] == b"IHDR" {
            self.inner.write_all(&self.chunks)?;
        }
        Ok(())
    }
}

impl<W: Write> Write for PngChunkWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.passed {
            return self.inner.write(buf);
        }
        let take = (PNG_HEAD - self.head.len()).min(buf.len());
        self.head.extend_from_slice(&buf[..take]);
        if self.head.len() == PNG_HEAD {
            self.release_head()?;
        }
        Ok(take)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.passed {
            self.release_head()?;
        }
        self.inner.flush()
    }
}

// ---------------------------------------------------------------------------
// JPEG
// ---------------------------------------------------------------------------

const ICC_MARKER: &[u8] = b"ICC_PROFILE\0";
/// A segment's length field counts itself, so its payload tops out at
/// 65533 bytes; the ICC header takes 14 of them.
const ICC_PER_SEGMENT: usize = 65533 - ICC_MARKER.len() - 2;

/// `jpeg` with its JFIF density set to `meta.dpi` and `meta`'s profile in
/// APP2 segments after the JFIF header. Anything that is not a JPEG with a
/// JFIF header first comes back as it was.
pub fn tag_jpeg(jpeg: Vec<u8>, meta: &ImageMeta) -> Vec<u8> {
    // SOI, then APP0 "JFIF\0" with version, units, x and y density.
    if jpeg.len() < 20 || jpeg[..4] != [0xFF, 0xD8, 0xFF, 0xE0] || &jpeg[6..11] != b"JFIF\0" {
        return jpeg;
    }
    let app0_end = 4 + usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
    if app0_end > jpeg.len() || app0_end < 18 {
        return jpeg;
    }
    let mut out = jpeg;
    if let Some(dpi) = meta.dpi {
        let density = dpi.round().clamp(1., f64::from(u16::MAX)) as u16;
        out[13] = 1;
        out[14..16].copy_from_slice(&density.to_be_bytes());
        out[16..18].copy_from_slice(&density.to_be_bytes());
    }
    let Some(profile) = profile_bytes(&meta.colour) else {
        return out;
    };
    let parts: Vec<&[u8]> = profile.chunks(ICC_PER_SEGMENT).collect();
    if parts.is_empty() || parts.len() > 255 {
        return out;
    }
    let mut segments = Vec::with_capacity(profile.len() + parts.len() * 18);
    for (index, part) in parts.iter().enumerate() {
        segments.extend_from_slice(&[0xFF, 0xE2]);
        let length = (2 + ICC_MARKER.len() + 2 + part.len()) as u16;
        segments.extend_from_slice(&length.to_be_bytes());
        segments.extend_from_slice(ICC_MARKER);
        segments.push(index as u8 + 1);
        segments.push(parts.len() as u8);
        segments.extend_from_slice(part);
    }
    out.reserve_exact(segments.len());
    out.splice(app0_end..app0_end, segments);
    out
}

// ---------------------------------------------------------------------------
// WebP
// ---------------------------------------------------------------------------

fn riff_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(kind);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

/// EXIF holding only the resolution: a big-endian TIFF header and one IFD
/// with XResolution, YResolution (rationals) and ResolutionUnit (inches).
fn resolution_exif(dpi: f64) -> Vec<u8> {
    let numerator = (dpi * 1000.).round().clamp(1., f64::from(u32::MAX)) as u32;
    let mut out = b"MM\0\x2a\0\0\0\x08".to_vec();
    out.extend_from_slice(&3u16.to_be_bytes());
    // Entries are 12 bytes; the rationals live after the IFD's next-IFD offset.
    let values = 8 + 2 + 3 * 12 + 4;
    for (tag, kind, count, value) in [
        (0x011A_u16, 5_u16, 1_u32, values as u32),
        (0x011B, 5, 1, values as u32 + 8),
        (0x0128, 3, 1, 2 << 16),
    ] {
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&0u32.to_be_bytes());
    for _ in 0..2 {
        out.extend_from_slice(&numerator.to_be_bytes());
        out.extend_from_slice(&1000u32.to_be_bytes());
    }
    out
}

/// A simple-format lossless WebP (`VP8L` alone) turned into the extended
/// format with `meta`'s profile (`ICCP`) and resolution (`EXIF`). Anything
/// else comes back as it was.
pub fn tag_webp(webp: Vec<u8>, meta: &ImageMeta) -> Vec<u8> {
    if meta.is_empty()
        || webp.len() < 30
        || &webp[..4] != b"RIFF"
        || &webp[8..12] != b"WEBP"
        || &webp[12..16] != b"VP8L"
        || webp[20] != 0x2F
    {
        return webp;
    }
    let length = u32::from_le_bytes(webp[16..20].try_into().unwrap()) as usize;
    let Some(image_end) = 20usize
        .checked_add(length + length % 2)
        .filter(|end| *end <= webp.len())
    else {
        return webp;
    };
    // VP8L header: 14 bits width - 1, 14 bits height - 1, 1 bit alpha used.
    let bits = u32::from_le_bytes(webp[21..25].try_into().unwrap());
    let width_minus_one = bits & 0x3FFF;
    let height_minus_one = (bits >> 14) & 0x3FFF;
    let alpha = (bits >> 28) & 1 == 1;

    let profile = profile_bytes(&meta.colour);
    let exif = meta.dpi.map(resolution_exif);
    let mut flags = 0u8;
    if profile.is_some() {
        flags |= 0x20;
    }
    if alpha {
        flags |= 0x10;
    }
    if exif.is_some() {
        flags |= 0x08;
    }
    let mut vp8x = vec![flags, 0, 0, 0];
    vp8x.extend_from_slice(&width_minus_one.to_le_bytes()[..3]);
    vp8x.extend_from_slice(&height_minus_one.to_le_bytes()[..3]);

    let mut body = b"WEBP".to_vec();
    riff_chunk(&mut body, b"VP8X", &vp8x);
    if let Some(profile) = &profile {
        riff_chunk(&mut body, b"ICCP", profile);
    }
    body.extend_from_slice(&webp[12..image_end]);
    if let Some(exif) = &exif {
        riff_chunk(&mut body, b"EXIF", exif);
    }
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let rgb: Vec<u8> = (0..width * height * 3)
            .map(|i| (i * 7 % 251) as u8)
            .collect();
        crate::png::encode(&rgb, width, height, image::ExtendedColorType::Rgb8).unwrap()
    }

    fn decoded(bytes: &[u8]) -> image::RgbaImage {
        image::load_from_memory(bytes).unwrap().to_rgba8()
    }

    fn idat(png: &[u8]) -> &[u8] {
        let start = png_header_chunks(png)
            .last()
            .map_or(PNG_SIGNATURE.len(), |(_, r)| r.end + 4);
        &png[start..]
    }

    #[test]
    fn a_tagged_png_keeps_its_pixel_data_byte_for_byte_and_reads_back() {
        let plain = png(13, 7);
        let profile: Arc<[u8]> = vec![9u8; 3000].into();
        let meta = ImageMeta {
            dpi: Some(144.),
            colour: Colour::Profile(profile.clone()),
        };
        let tagged = tag_png(plain.clone(), &meta);
        assert_eq!(idat(&tagged), idat(&plain));
        assert_eq!(&tagged[..PNG_HEAD], &plain[..PNG_HEAD]);
        assert_eq!(decoded(&tagged), decoded(&plain));
        let read = read_png(&tagged);
        assert_eq!(read.colour, Colour::Profile(profile));
        // 144 dpi is 5669 pixels per metre, which reads back within a hundredth.
        assert!((read.dpi.unwrap() - 144.).abs() < 0.01);
        assert!(tagged.windows(4).any(|w| w == b"pHYs"));
    }

    #[test]
    fn retagging_replaces_the_old_chunks_instead_of_adding_more() {
        let plain = png(4, 4);
        let first = tag_png(
            plain.clone(),
            &ImageMeta {
                dpi: Some(144.),
                colour: Colour::Profile(vec![1u8; 64].into()),
            },
        );
        let srgb = ImageMeta {
            dpi: Some(72.),
            colour: Colour::Srgb,
        };
        let second = tag_png(first, &srgb);
        assert_eq!(second, tag_png(plain.clone(), &srgb));
        let kinds: Vec<[u8; 4]> = png_header_chunks(&second)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(kinds, [*b"IHDR", *b"sRGB", *b"pHYs"]);
        assert_eq!(tag_png(second, &ImageMeta::default()), plain);
    }

    #[test]
    fn the_streaming_writer_matches_tagging_after_the_fact() {
        let plain = png(31, 9);
        let meta = ImageMeta {
            dpi: Some(216.),
            colour: Colour::Srgb,
        };
        let mut streamed = Vec::new();
        {
            let mut writer = PngChunkWriter::new(&mut streamed, png_chunks(&meta));
            for byte in plain.chunks(5) {
                writer.write_all(byte).unwrap();
            }
            writer.flush().unwrap();
        }
        assert_eq!(streamed, tag_png(plain.clone(), &meta));
        let mut untouched = Vec::new();
        let mut writer = PngChunkWriter::new(&mut untouched, Vec::new());
        writer.write_all(&plain).unwrap();
        writer.flush().unwrap();
        assert_eq!(untouched, plain);
    }

    #[test]
    fn a_tagged_jpeg_has_its_density_and_profile_and_the_same_scan() {
        let rgb: Vec<u8> = (0..20 * 10 * 3).map(|i| (i * 13 % 251) as u8).collect();
        let plain = crate::codec::encode_jpeg_rgb(&rgb, 20, 10, 90).unwrap();
        let profile: Arc<[u8]> = (0..150_000u32)
            .map(|i| (i % 253) as u8)
            .collect::<Vec<_>>()
            .into();
        let tagged = tag_jpeg(
            plain.clone(),
            &ImageMeta {
                dpi: Some(144.),
                colour: Colour::Profile(profile.clone()),
            },
        );
        assert_eq!(tagged[13], 1);
        assert_eq!(u16::from_be_bytes([tagged[14], tagged[15]]), 144);
        assert_eq!(u16::from_be_bytes([tagged[16], tagged[17]]), 144);
        assert!(tagged.ends_with(&plain[20..]));
        assert_eq!(decoded(&tagged), decoded(&plain));
        let mut decoder =
            image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&tagged)).unwrap();
        use image::ImageDecoder as _;
        assert_eq!(
            decoder.icc_profile().unwrap().as_deref(),
            Some(&profile[..])
        );
    }

    #[test]
    fn a_tagged_webp_decodes_to_the_same_pixels_with_its_profile() {
        let rgba: Vec<u8> = (0..9 * 5 * 4).map(|i| (i * 29 % 256) as u8).collect();
        let mut plain = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::webp::WebPEncoder::new_lossless(&mut plain),
            &rgba,
            9,
            5,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        let tagged = tag_webp(
            plain.clone(),
            &ImageMeta {
                dpi: Some(144.),
                colour: Colour::Srgb,
            },
        );
        assert_eq!(&tagged[12..16], b"VP8X");
        assert_eq!(decoded(&tagged), decoded(&plain));
        let mut decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&tagged)).unwrap();
        use image::ImageDecoder as _;
        let exif = decoder.exif_metadata().unwrap().unwrap();
        assert_eq!(tiff_rational(&exif, 0x011A), Some(144.));
        assert_eq!(tiff_rational(&exif, 0x011B), Some(144.));
        assert_eq!(tiff_short(&exif, 0x0128), Some(2));
        assert_eq!(
            decoder.icc_profile().unwrap().as_deref(),
            srgb_profile().as_deref()
        );
        assert_eq!(tag_webp(plain.clone(), &ImageMeta::default()), plain);
    }

    /// A TIFF directory entry by tag: (type, count, value field), walking IFD0
    /// from the header in whichever byte order it declares.
    fn tiff_entry(tiff: &[u8], tag: u16) -> Option<(u16, u32, [u8; 4], bool)> {
        let big = match &tiff[..2] {
            b"MM" => true,
            b"II" => false,
            _ => return None,
        };
        let u16_at = |at: usize| {
            let bytes = [tiff[at], tiff[at + 1]];
            if big {
                u16::from_be_bytes(bytes)
            } else {
                u16::from_le_bytes(bytes)
            }
        };
        let u32_at = |at: usize| {
            let bytes: [u8; 4] = tiff[at..at + 4].try_into().unwrap();
            if big {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        let ifd = u32_at(4) as usize;
        (0..u16_at(ifd) as usize)
            .map(|index| ifd + 2 + index * 12)
            .find(|at| u16_at(*at) == tag)
            .map(|at| {
                (
                    u16_at(at + 2),
                    u32_at(at + 4),
                    tiff[at + 8..at + 12].try_into().unwrap(),
                    big,
                )
            })
    }

    fn tiff_rational(tiff: &[u8], tag: u16) -> Option<f64> {
        let (kind, count, value, big) = tiff_entry(tiff, tag)?;
        if kind != 5 || count != 1 {
            return None;
        }
        let read = |at: usize| {
            let bytes: [u8; 4] = tiff[at..at + 4].try_into().unwrap();
            f64::from(if big {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            })
        };
        let at = if big {
            u32::from_be_bytes(value)
        } else {
            u32::from_le_bytes(value)
        } as usize;
        Some(read(at) / read(at + 4))
    }

    fn tiff_short(tiff: &[u8], tag: u16) -> Option<u16> {
        let (kind, count, value, big) = tiff_entry(tiff, tag)?;
        (kind == 3 && count == 1).then(|| {
            let bytes = [value[0], value[1]];
            if big {
                u16::from_be_bytes(bytes)
            } else {
                u16::from_le_bytes(bytes)
            }
        })
    }

    #[test]
    fn the_srgb_profile_is_a_real_icc_profile() {
        let profile = srgb_profile().unwrap();
        assert_eq!(&profile[36..40], b"acsp");
        assert_eq!(
            u32::from_be_bytes(profile[..4].try_into().unwrap()) as usize,
            profile.len()
        );
    }

    #[test]
    fn a_text_chunk_reads_back_survives_retagging_and_keeps_the_pixels() {
        let plain = png(6, 3);
        let marked = with_text(plain.clone(), "Cap render", "2");
        assert_eq!(read_text(&marked, "Cap render").as_deref(), Some("2"));
        assert_eq!(read_text(&plain, "Cap render"), None);
        assert_eq!(idat(&marked), idat(&plain));
        assert_eq!(decoded(&marked), decoded(&plain));
        let retagged = tag_png(
            marked.clone(),
            &ImageMeta {
                dpi: Some(144.),
                colour: Colour::Srgb,
            },
        );
        assert_eq!(read_text(&retagged, "Cap render").as_deref(), Some("2"));
        let again = with_text(marked, "Cap render", "3");
        assert_eq!(read_text(&again, "Cap render").as_deref(), Some("3"));
        assert_eq!(again.len(), with_text(plain, "Cap render", "3").len());
    }

    #[test]
    fn non_images_pass_through() {
        let meta = ImageMeta {
            dpi: Some(144.),
            colour: Colour::Srgb,
        };
        assert_eq!(tag_png(b"nope".to_vec(), &meta), b"nope");
        assert_eq!(tag_jpeg(b"nope".to_vec(), &meta), b"nope");
        assert_eq!(tag_webp(b"nope".to_vec(), &meta), b"nope");
        assert_eq!(read_png(b"nope"), ImageMeta::default());
    }

    #[test]
    fn malformed_short_ihdr_png_does_not_panic() {
        let mut bad = PNG_SIGNATURE.to_vec();
        png_chunk(&mut bad, b"IHDR", &[0, 0, 0, 1]);
        png_chunk(&mut bad, b"sRGB", &[0]);
        png_chunk(&mut bad, b"tEXt", b"Cap render\x001");
        let meta = ImageMeta {
            dpi: Some(144.),
            colour: Colour::Srgb,
        };
        assert_eq!(tag_png(bad.clone(), &meta), bad);
        assert_eq!(with_text(bad.clone(), "Cap render", "2"), bad);
    }
}

#[cfg(test)]
mod jpeg_profile {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    fn fixture() -> Vec<u8> {
        let mut jpeg = vec![0; 4 * 1024 * 1024];
        jpeg[..11].copy_from_slice(b"\xff\xd8\xff\xe0\x00\x10JFIF\0");
        jpeg
    }

    #[test]
    fn split_profile_preserves_scan_and_density() {
        let jpeg = fixture();
        let profile = vec![42u8; ICC_PER_SEGMENT + 1];
        let result = tag_jpeg(
            jpeg.clone(),
            &ImageMeta {
                dpi: Some(144.),
                colour: Colour::Profile(profile.clone().into()),
            },
        );
        assert_eq!(&result[13..18], &[1, 0, 144, 0, 144]);
        let mut offset = 20;
        for (index, part) in profile.chunks(ICC_PER_SEGMENT).enumerate() {
            assert_eq!(&result[offset..offset + 2], &[255, 226]);
            assert_eq!(&result[offset + 4..offset + 16], ICC_MARKER);
            assert_eq!(&result[offset + 16..offset + 18], &[index as u8 + 1, 2]);
            offset += 18;
            assert_eq!(&result[offset..offset + part.len()], part);
            offset += part.len();
        }
        assert_eq!(&result[offset..], &jpeg[20..]);
    }

    #[test]
    #[ignore = "release benchmark"]
    fn benchmark_jpeg_profile() {
        let jpeg = fixture();
        let meta = ImageMeta {
            dpi: None,
            colour: Colour::Profile(vec![42; 4096].into()),
        };
        let start = Instant::now();
        let tagged = tag_jpeg(black_box(jpeg), &meta);
        eprintln!(
            "{} bytes, capacity {} in {:?}",
            tagged.len(),
            tagged.capacity(),
            start.elapsed()
        );
    }
}
