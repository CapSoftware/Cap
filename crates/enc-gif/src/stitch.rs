use crate::{GifEncodingError, MIN_FRAME_DELAY_CS};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

pub struct GifChunk<'a> {
    pub bytes: &'a [u8],
    pub target_duration_cs: Option<u64>,
}

pub struct GifChunkReader<R> {
    pub reader: R,
    pub target_duration_cs: Option<u64>,
}

struct GifHeader {
    signature: [u8; 6],
    lsd: [u8; 7],
    width: u16,
    height: u16,
    gct: Option<Vec<u8>>,
    gct_size_bits: u8,
    gct_sort_flag: bool,
}

#[derive(Clone)]
struct RawExtension {
    label: u8,
    sub_blocks: Vec<u8>,
}

#[derive(Clone)]
struct RawFrame {
    gce: Option<[u8; 8]>,
    image_descriptor: [u8; 10],
    lct: Option<Vec<u8>>,
    lzw_min_code_size: u8,
    lzw_sub_blocks: Vec<u8>,
    trailing_extensions: Vec<RawExtension>,
}

const DISPOSE_TO_PREVIOUS: u8 = 3;

impl RawFrame {
    fn delay_cs(&self) -> u16 {
        self.gce
            .map_or(0, |gce| u16::from_le_bytes([gce[4], gce[5]]))
    }

    fn has_transparency(&self) -> bool {
        self.gce.is_some_and(|gce| (gce[3] & 0x01) != 0)
    }

    fn covers_canvas(&self, width: u16, height: u16) -> bool {
        let left = u16::from_le_bytes([self.image_descriptor[1], self.image_descriptor[2]]);
        let top = u16::from_le_bytes([self.image_descriptor[3], self.image_descriptor[4]]);
        let frame_w = u16::from_le_bytes([self.image_descriptor[5], self.image_descriptor[6]]);
        let frame_h = u16::from_le_bytes([self.image_descriptor[7], self.image_descriptor[8]]);
        left == 0 && top == 0 && frame_w == width && frame_h == height
    }

    fn requires_clean_canvas(&self, width: u16, height: u16) -> bool {
        self.has_transparency() || !self.covers_canvas(width, height)
    }

    fn set_delay_cs(&mut self, delay: u16) {
        let [lo, hi] = delay.to_le_bytes();
        let gce = self
            .gce
            .get_or_insert([0x21, 0xF9, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00]);
        gce[4] = lo;
        gce[5] = hi;
    }

    fn disposal(&self) -> u8 {
        self.gce.map_or(0, |gce| (gce[3] >> 2) & 0x07)
    }

    fn set_disposal(&mut self, disposal: u8) {
        let gce = self
            .gce
            .get_or_insert([0x21, 0xF9, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00]);
        // Disposal method lives in bits 4..=2 of GCE packed byte.
        gce[3] = (gce[3] & !0x1C) | ((disposal & 0x07) << 2);
    }

    fn set_disposal_restore_background(&mut self) {
        self.set_disposal(2);
    }

    fn write_to(&self, out: &mut impl Write) -> std::io::Result<()> {
        if let Some(gce) = &self.gce {
            out.write_all(gce)?;
        }
        out.write_all(&self.image_descriptor)?;
        if let Some(lct) = &self.lct {
            out.write_all(lct)?;
        }
        out.write_all(&[self.lzw_min_code_size])?;
        out.write_all(&self.lzw_sub_blocks)?;
        for ext in &self.trailing_extensions {
            out.write_all(&[0x21, ext.label])?;
            out.write_all(&ext.sub_blocks)?;
        }
        Ok(())
    }
}

enum ParsedBlock {
    Extension(RawExtension),
    Frame(RawFrame),
    Trailer,
}

fn read_exact_gif(
    reader: &mut impl Read,
    buf: &mut [u8],
    context: &str,
) -> Result<(), GifEncodingError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Err(
            GifEncodingError::InvalidGif(format!("truncated GIF stream while reading {context}")),
        ),
        Err(err) => Err(GifEncodingError::Io(err)),
    }
}

fn read_u8_gif(reader: &mut impl Read, context: &str) -> Result<u8, GifEncodingError> {
    let mut byte = [0u8; 1];
    read_exact_gif(reader, &mut byte, context)?;
    Ok(byte[0])
}

fn read_sub_blocks(reader: &mut impl Read, context: &str) -> Result<Vec<u8>, GifEncodingError> {
    let mut data = Vec::new();
    loop {
        let len = read_u8_gif(reader, context)?;
        data.push(len);
        if len == 0 {
            return Ok(data);
        }
        let start = data.len();
        data.resize(start + usize::from(len), 0);
        read_exact_gif(reader, &mut data[start..], context)?;
    }
}

fn read_header(reader: &mut impl Read) -> Result<GifHeader, GifEncodingError> {
    let mut signature = [0u8; 6];
    read_exact_gif(reader, &mut signature, "GIF header")?;
    if &signature != b"GIF89a" && &signature != b"GIF87a" {
        return Err(GifEncodingError::InvalidGif(
            "invalid GIF signature".to_string(),
        ));
    }

    let mut lsd = [0u8; 7];
    read_exact_gif(reader, &mut lsd, "logical screen descriptor")?;
    let width = u16::from_le_bytes([lsd[0], lsd[1]]);
    let height = u16::from_le_bytes([lsd[2], lsd[3]]);
    if width == 0 || height == 0 {
        return Err(GifEncodingError::InvalidGif(
            "GIF logical screen dimensions must be non-zero".to_string(),
        ));
    }

    let packed = lsd[4];
    let has_gct = (packed & 0x80) != 0;
    let gct_sort_flag = (packed & 0x08) != 0;
    let gct_size_bits = packed & 0x07;
    let gct = if has_gct {
        let byte_len = 3usize * (1usize << (usize::from(gct_size_bits) + 1));
        let mut table = vec![0u8; byte_len];
        read_exact_gif(reader, &mut table, "global color table")?;
        Some(table)
    } else {
        None
    };

    Ok(GifHeader {
        signature,
        lsd,
        width,
        height,
        gct,
        gct_size_bits,
        gct_sort_flag,
    })
}

struct ChunkParser<R> {
    reader: R,
    pending_gce: Option<[u8; 8]>,
}

impl<R: BufRead> ChunkParser<R> {
    fn new(mut reader: R) -> Result<(GifHeader, Self), GifEncodingError> {
        let header = read_header(&mut reader)?;
        Ok((
            header,
            Self {
                reader,
                pending_gce: None,
            },
        ))
    }

    fn next_block(&mut self) -> Result<ParsedBlock, GifEncodingError> {
        loop {
            let introducer = read_u8_gif(&mut self.reader, "block introducer")?;
            match introducer {
                0x3B => return Ok(ParsedBlock::Trailer),
                0x21 => {
                    let label = read_u8_gif(&mut self.reader, "extension label")?;
                    if label == 0xF9 {
                        let mut rest = [0u8; 6];
                        read_exact_gif(&mut self.reader, &mut rest, "graphic control extension")?;
                        if rest[0] != 0x04 || rest[5] != 0x00 {
                            return Err(GifEncodingError::InvalidGif(
                                "malformed graphic control extension".to_string(),
                            ));
                        }
                        self.pending_gce = Some([
                            0x21, 0xF9, rest[0], rest[1], rest[2], rest[3], rest[4], rest[5],
                        ]);
                        continue;
                    }
                    // Plain Text Extension consumes a preceding GCE if present.
                    if label == 0x01 {
                        self.pending_gce = None;
                    }
                    let sub_blocks = read_sub_blocks(&mut self.reader, "extension sub-blocks")?;
                    return Ok(ParsedBlock::Extension(RawExtension { label, sub_blocks }));
                }
                0x2C => {
                    let mut desc = [0u8; 10];
                    desc[0] = 0x2C;
                    read_exact_gif(&mut self.reader, &mut desc[1..], "image descriptor")?;
                    let frame_w = u16::from_le_bytes([desc[5], desc[6]]);
                    let frame_h = u16::from_le_bytes([desc[7], desc[8]]);
                    if frame_w == 0 || frame_h == 0 {
                        return Err(GifEncodingError::InvalidGif(
                            "GIF frame dimensions must be non-zero".to_string(),
                        ));
                    }
                    let packed = desc[9];
                    let lct = if (packed & 0x80) != 0 {
                        let size_bits = packed & 0x07;
                        let byte_len = 3usize * (1usize << (usize::from(size_bits) + 1));
                        let mut table = vec![0u8; byte_len];
                        read_exact_gif(&mut self.reader, &mut table, "local color table")?;
                        Some(table)
                    } else {
                        None
                    };
                    let lzw_min_code_size = read_u8_gif(&mut self.reader, "LZW minimum code size")?;
                    if !(2..=11).contains(&lzw_min_code_size) {
                        return Err(GifEncodingError::InvalidGif(format!(
                            "invalid LZW minimum code size: {lzw_min_code_size}"
                        )));
                    }
                    let lzw_sub_blocks =
                        read_sub_blocks(&mut self.reader, "image data sub-blocks")?;
                    let gce = self.pending_gce.take();
                    return Ok(ParsedBlock::Frame(RawFrame {
                        gce,
                        image_descriptor: desc,
                        lct,
                        lzw_min_code_size,
                        lzw_sub_blocks,
                        trailing_extensions: Vec::new(),
                    }));
                }
                other => {
                    return Err(GifEncodingError::InvalidGif(format!(
                        "unexpected GIF block introducer 0x{other:02x}"
                    )));
                }
            }
        }
    }
}

pub fn stitch_gif_chunks<W: Write>(
    chunks: &[GifChunk<'_>],
    output: W,
) -> Result<(), GifEncodingError> {
    let readers = chunks
        .iter()
        .map(|chunk| GifChunkReader {
            reader: chunk.bytes,
            target_duration_cs: chunk.target_duration_cs,
        })
        .collect();
    stitch_gif_readers(readers, output)
}

pub fn stitch_gif_chunk_files<P: AsRef<Path>, O: AsRef<Path>>(
    chunks: &[(P, Option<u64>)],
    output: O,
) -> Result<(), GifEncodingError> {
    let mut readers = Vec::with_capacity(chunks.len());
    for (path, target_duration_cs) in chunks {
        let file = File::open(path).map_err(GifEncodingError::Io)?;
        readers.push(GifChunkReader {
            reader: BufReader::with_capacity(256 * 1024, file),
            target_duration_cs: *target_duration_cs,
        });
    }
    let out_file = File::create(output).map_err(GifEncodingError::Io)?;
    stitch_gif_readers(readers, BufWriter::with_capacity(256 * 1024, out_file))
}

pub fn stitch_gif_readers<R: BufRead, W: Write>(
    chunks: Vec<GifChunkReader<R>>,
    mut output: W,
) -> Result<(), GifEncodingError> {
    let chunk_count = chunks.len();
    if chunk_count == 0 {
        return Err(GifEncodingError::InvalidGif(
            "no GIF chunks to stitch".to_string(),
        ));
    }

    let mut width_0 = 0u16;
    let mut height_0 = 0u16;
    let mut first_frame_needs_clear = false;
    let mut pending_prev_chunk_last: Option<RawFrame> = None;
    let mut cumulative_target_cs = 0u64;
    let mut cumulative_emitted_cs = 0u64;

    for (chunk_idx, chunk) in chunks.into_iter().enumerate() {
        let (header, mut parser) = ChunkParser::new(chunk.reader)?;

        if chunk_idx == 0 {
            width_0 = header.width;
            height_0 = header.height;
            let signature = if chunk_count == 1 && chunk.target_duration_cs.is_none() {
                &header.signature
            } else {
                b"GIF89a"
            };
            output.write_all(signature).map_err(GifEncodingError::Io)?;
            output
                .write_all(&header.lsd)
                .map_err(GifEncodingError::Io)?;
            if let Some(gct) = &header.gct {
                output.write_all(gct).map_err(GifEncodingError::Io)?;
            }
        } else if header.width != width_0 || header.height != height_0 {
            return Err(GifEncodingError::InvalidGif(format!(
                "GIF chunk {chunk_idx} dimensions {}x{} do not match chunk 0 dimensions {}x{}",
                header.width, header.height, width_0, height_0
            )));
        }

        let mut chunk_pending_frame: Option<RawFrame> = None;
        let mut chunk_prefix_cs = 0u64;
        let mut is_first_frame_of_chunk = true;

        loop {
            match parser.next_block()? {
                ParsedBlock::Trailer => break,
                ParsedBlock::Extension(ext) => {
                    if chunk_idx == 0 {
                        if let Some(frame) = chunk_pending_frame.as_mut() {
                            frame.trailing_extensions.push(ext);
                        } else {
                            output
                                .write_all(&[0x21, ext.label])
                                .map_err(GifEncodingError::Io)?;
                            output
                                .write_all(&ext.sub_blocks)
                                .map_err(GifEncodingError::Io)?;
                        }
                    }
                }
                ParsedBlock::Frame(mut frame) => {
                    if frame.lct.is_none() {
                        if chunk_idx > 0 {
                            // Promote chunk k's GCT into a per-frame LCT so color indices
                            // remain lossless when chunk k has a different palette from chunk 0.
                            let Some(gct) = header.gct.as_ref() else {
                                return Err(GifEncodingError::InvalidGif(
                                    "frame has neither local nor global color table".to_string(),
                                ));
                            };
                            let interlace = frame.image_descriptor[9] & 0x40;
                            let sort = if header.gct_sort_flag { 0x20 } else { 0x00 };
                            frame.image_descriptor[9] =
                                0x80 | interlace | sort | header.gct_size_bits;
                            frame.lct = Some(gct.clone());
                        } else if header.gct.is_none() {
                            return Err(GifEncodingError::InvalidGif(
                                "frame has neither local nor global color table".to_string(),
                            ));
                        }
                    }

                    if is_first_frame_of_chunk {
                        is_first_frame_of_chunk = false;
                        let needs_clear = frame.requires_clean_canvas(width_0, height_0);
                        if chunk_idx == 0 {
                            first_frame_needs_clear = needs_clear;
                        } else if let Some(mut prev_last) = pending_prev_chunk_last.take() {
                            // Chunk k's frame 0 was encoded against a fresh canvas. If it has
                            // transparency or does not cover the full screen, force the previous
                            // chunk's last frame to restore to background so nothing bleeds across.
                            if needs_clear {
                                if !prev_last.covers_canvas(width_0, height_0) {
                                    return Err(GifEncodingError::InvalidGif(
                                        "cannot seamlessly clear a cropped frame before a transparent or partial chunk start".to_string(),
                                    ));
                                }
                                prev_last.set_disposal_restore_background();
                            }
                            prev_last
                                .write_to(&mut output)
                                .map_err(GifEncodingError::Io)?;
                        }
                    }

                    if let Some(prev_in_chunk) = chunk_pending_frame.replace(frame) {
                        chunk_prefix_cs += u64::from(prev_in_chunk.delay_cs());
                        prev_in_chunk
                            .write_to(&mut output)
                            .map_err(GifEncodingError::Io)?;
                    }
                }
            }
        }

        let Some(mut last_frame) = chunk_pending_frame.take() else {
            return Err(GifEncodingError::InvalidGif(format!(
                "GIF chunk {chunk_idx} contains no frames"
            )));
        };

        if let Some(target_cs) = chunk.target_duration_cs {
            cumulative_target_cs += target_cs;
            let mut before_last_cs = cumulative_emitted_cs + chunk_prefix_cs;
            let mut remaining_cs = cumulative_target_cs
                .saturating_sub(before_last_cs)
                .max(MIN_FRAME_DELAY_CS);
            while remaining_cs > u64::from(u16::MAX) {
                let step = if remaining_cs - u64::from(u16::MAX) < MIN_FRAME_DELAY_CS {
                    u64::from(u16::MAX) - MIN_FRAME_DELAY_CS
                } else {
                    u64::from(u16::MAX)
                };
                let mut hold = last_frame.clone();
                // Redrawing after `Previous` starts from the canvas it restores;
                // keeping that disposal leaves the loop start unchanged.
                if hold.disposal() != DISPOSE_TO_PREVIOUS {
                    hold.set_disposal(1);
                }
                hold.set_delay_cs(step as u16);
                hold.write_to(&mut output).map_err(GifEncodingError::Io)?;
                before_last_cs += step;
                remaining_cs -= step;
            }
            let desired = remaining_cs as u16;
            if last_frame.delay_cs() != desired {
                last_frame.set_delay_cs(desired);
            }
            cumulative_emitted_cs = before_last_cs + u64::from(desired);
        } else {
            let orig = last_frame.delay_cs();
            cumulative_emitted_cs += chunk_prefix_cs + u64::from(orig);
            cumulative_target_cs = cumulative_emitted_cs;
        }

        pending_prev_chunk_last = Some(last_frame);
    }

    if let Some(mut final_frame) = pending_prev_chunk_last.take() {
        if chunk_count > 1 && first_frame_needs_clear {
            if !final_frame.covers_canvas(width_0, height_0) {
                return Err(GifEncodingError::InvalidGif(
                    "cannot seamlessly clear a cropped final frame before a transparent or partial loop start".to_string(),
                ));
            }
            final_frame.set_disposal_restore_background();
        }
        final_frame
            .write_to(&mut output)
            .map_err(GifEncodingError::Io)?;
    }

    output.write_all(&[0x3B]).map_err(GifEncodingError::Io)?;
    output.flush().map_err(GifEncodingError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GifEncoderWrapper, GifQuality};

    fn decode_gif_rgba(bytes: &[u8]) -> (u16, u16, Vec<(u16, Vec<u8>)>) {
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = opts.read_info(bytes).unwrap();
        let width = decoder.width();
        let height = decoder.height();
        let mut canvas = vec![0u8; usize::from(width) * usize::from(height) * 4];
        let mut frames = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            let saved = if frame.dispose == gif::DisposalMethod::Previous {
                Some(canvas.clone())
            } else {
                None
            };
            let fw = usize::from(frame.width);
            let fh = usize::from(frame.height);
            let left = usize::from(frame.left);
            let top = usize::from(frame.top);
            let cw = usize::from(width);
            for y in 0..fh {
                for x in 0..fw {
                    let src = (y * fw + x) * 4;
                    if frame.buffer[src + 3] > 0 {
                        let dst = ((top + y) * cw + (left + x)) * 4;
                        canvas[dst..dst + 4].copy_from_slice(&frame.buffer[src..src + 4]);
                    }
                }
            }
            frames.push((frame.delay, canvas.clone()));
            match frame.dispose {
                gif::DisposalMethod::Background => {
                    for y in 0..fh {
                        for x in 0..fw {
                            let dst = ((top + y) * cw + (left + x)) * 4;
                            canvas[dst..dst + 4].fill(0);
                        }
                    }
                }
                gif::DisposalMethod::Previous => {
                    if let Some(prev) = saved {
                        canvas = prev;
                    }
                }
                _ => {}
            }
        }
        (width, height, frames)
    }

    fn count_netscape_extensions(bytes: &[u8]) -> usize {
        bytes
            .windows(11)
            .filter(|window| *window == b"NETSCAPE2.0")
            .count()
    }

    fn make_gct_only_gif(
        width: u16,
        height: u16,
        palette: &[u8],
        indices: &[u8],
        delay: u16,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut out, width, height, palette).unwrap();
            enc.set_repeat(gif::Repeat::Infinite).unwrap();
            let frame = gif::Frame {
                width,
                height,
                delay,
                buffer: indices.to_vec().into(),
                ..Default::default()
            };
            enc.write_frame(&frame).unwrap();
        }
        out
    }

    fn encode_solid_chunk(
        colors: &[[u8; 4]],
        width: u32,
        height: u32,
        fps: u32,
        start_frame: u32,
    ) -> Vec<u8> {
        let path = std::env::temp_dir().join(format!(
            "cap-stitch-chunk-{}-{}-{}.gif",
            std::process::id(),
            start_frame,
            colors[0][0]
        ));
        let mut enc = GifEncoderWrapper::new_chunk_with_quality(
            &path,
            width,
            height,
            fps,
            GifQuality::default(),
            start_frame,
        )
        .unwrap();
        for color in colors {
            let mut buf = Vec::with_capacity((width * height * 4) as usize);
            for _ in 0..(width * height) {
                buf.extend_from_slice(color);
            }
            enc.add_frame_owned(buf, (width * 4) as usize).unwrap();
        }
        enc.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        bytes
    }

    #[test]
    fn single_chunk_passthrough_is_byte_identical() {
        let chunk = encode_solid_chunk(
            &[[200, 40, 20, 255], [20, 200, 40, 255], [20, 40, 200, 255]],
            16,
            16,
            30,
            0,
        );
        let mut stitched = Vec::new();
        stitch_gif_chunks(
            &[GifChunk {
                bytes: &chunk,
                target_duration_cs: None,
            }],
            &mut stitched,
        )
        .unwrap();
        assert_eq!(stitched, chunk);
    }

    #[test]
    fn gct_only_chunks_promote_gct_to_lct_losslessly_and_deduplicate_netscape() {
        let chunk0 = make_gct_only_gif(4, 4, &[255, 0, 0, 0, 255, 0], &[0; 16], 10);
        let chunk1 = make_gct_only_gif(4, 4, &[0, 0, 255, 255, 255, 0], &[0; 16], 15);
        assert_eq!(count_netscape_extensions(&chunk0), 1);
        assert_eq!(count_netscape_extensions(&chunk1), 1);

        let mut stitched = Vec::new();
        stitch_gif_chunks(
            &[
                GifChunk {
                    bytes: &chunk0,
                    target_duration_cs: Some(10),
                },
                GifChunk {
                    bytes: &chunk1,
                    target_duration_cs: Some(15),
                },
            ],
            &mut stitched,
        )
        .unwrap();

        assert_eq!(count_netscape_extensions(&stitched), 1);
        let (w, h, frames) = decode_gif_rgba(&stitched);
        assert_eq!((w, h), (4, 4));
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].0, 10);
        assert_eq!(frames[1].0, 15);
        assert_eq!(&frames[0].1[0..4], &[255, 0, 0, 255]);
        assert_eq!(&frames[1].1[0..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn transparent_seam_clears_previous_chunk_last_frame() {
        let chunk0 = encode_solid_chunk(&[[255, 0, 0, 255], [0, 255, 0, 255]], 8, 8, 10, 0);
        let mut transparent_frame = vec![0u8; 8 * 8 * 4];
        transparent_frame[0..4].copy_from_slice(&[0, 0, 255, 255]);
        let path =
            std::env::temp_dir().join(format!("cap-stitch-transparent-{}.gif", std::process::id()));
        let mut enc = GifEncoderWrapper::new(&path, 8, 8, 10).unwrap();
        enc.add_frame_owned(transparent_frame, 8 * 4).unwrap();
        enc.finish().unwrap();
        let chunk1 = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        let mut stitched = Vec::new();
        stitch_gif_chunks(
            &[
                GifChunk {
                    bytes: &chunk0,
                    target_duration_cs: Some(20),
                },
                GifChunk {
                    bytes: &chunk1,
                    target_duration_cs: Some(10),
                },
            ],
            &mut stitched,
        )
        .unwrap();

        let (_, _, frames) = decode_gif_rgba(&stitched);
        assert_eq!(frames.len(), 3);
        assert_eq!(&frames[2].1[0..4], &[0, 0, 255, 255]);
        assert_eq!(&frames[2].1[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn centisecond_seam_alignment_eliminates_cumulative_drift() {
        let c0 = make_gct_only_gif(2, 2, &[255, 0, 0, 0, 0, 0], &[0; 4], 2);
        let c1 = make_gct_only_gif(2, 2, &[0, 255, 0, 0, 0, 0], &[0; 4], 2);
        let c2 = make_gct_only_gif(2, 2, &[0, 0, 255, 0, 0, 0], &[0; 4], 2);

        let mut stitched = Vec::new();
        stitch_gif_chunks(
            &[
                GifChunk {
                    bytes: &c0,
                    target_duration_cs: Some(113),
                },
                GifChunk {
                    bytes: &c1,
                    target_duration_cs: Some(110),
                },
                GifChunk {
                    bytes: &c2,
                    target_duration_cs: Some(110),
                },
            ],
            &mut stitched,
        )
        .unwrap();

        let (_, _, frames) = decode_gif_rgba(&stitched);
        let delays: Vec<u16> = frames.iter().map(|(d, _)| *d).collect();
        assert_eq!(delays, vec![113, 110, 110]);
        assert_eq!(delays.iter().map(|&d| u64::from(d)).sum::<u64>(), 333);
    }

    #[test]
    fn malformed_and_truncated_inputs_return_errors_without_panicking() {
        let mut out = Vec::new();
        assert!(matches!(
            stitch_gif_chunks(&[], &mut out),
            Err(GifEncodingError::InvalidGif(_))
        ));

        for bad in [
            &b""[..],
            &b"PNG89a"[..],
            &b"GIF89a\x01\x00"[..],
            &b"GIF89a\x00\x00\x01\x00\x00\x00\x00\x3B"[..],
            &b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00"[..],
            &b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x3B"[..],
            &b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x99"[..],
            &b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x21\xF9\x03\x00\x00\x00\x00\x3B"[..],
        ] {
            out.clear();
            assert!(
                matches!(
                    stitch_gif_chunks(
                        &[GifChunk {
                            bytes: bad,
                            target_duration_cs: None,
                        }],
                        &mut out,
                    ),
                    Err(GifEncodingError::InvalidGif(_))
                ),
                "expected InvalidGif for {bad:?}"
            );
        }

        let c0 = make_gct_only_gif(4, 4, &[255, 0, 0, 0, 0, 0], &[0; 16], 10);
        let c1 = make_gct_only_gif(8, 4, &[0, 255, 0, 0, 0, 0], &[0; 32], 10);
        out.clear();
        assert!(matches!(
            stitch_gif_chunks(
                &[
                    GifChunk {
                        bytes: &c0,
                        target_duration_cs: None,
                    },
                    GifChunk {
                        bytes: &c1,
                        target_duration_cs: None,
                    },
                ],
                &mut out,
            ),
            Err(GifEncodingError::InvalidGif(_))
        ));
    }

    #[test]
    fn cropped_final_frame_before_transparent_seam_is_rejected() {
        let mut chunk0 = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut chunk0, 4, 4, &[255, 0, 0, 0, 255, 0]).unwrap();
            let mut full = gif::Frame::from_indexed_pixels(4, 4, vec![0; 16], None);
            full.delay = 10;
            enc.write_frame(&full).unwrap();
            let mut cropped = gif::Frame::from_indexed_pixels(2, 2, vec![1; 4], None);
            cropped.left = 1;
            cropped.top = 1;
            cropped.delay = 10;
            enc.write_frame(&cropped).unwrap();
        }

        let mut chunk1 = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut chunk1, 4, 4, &[0, 0, 255, 0, 0, 0]).unwrap();
            let mut transparent = gif::Frame::from_indexed_pixels(4, 4, vec![1; 16], Some(1));
            transparent.delay = 10;
            enc.write_frame(&transparent).unwrap();
        }

        let mut out = Vec::new();
        assert!(matches!(
            stitch_gif_chunks(
                &[
                    GifChunk {
                        bytes: &chunk0,
                        target_duration_cs: None,
                    },
                    GifChunk {
                        bytes: &chunk1,
                        target_duration_cs: None,
                    },
                ],
                &mut out,
            ),
            Err(GifEncodingError::InvalidGif(_))
        ));

        out.clear();
        assert!(matches!(
            stitch_gif_chunks(
                &[
                    GifChunk {
                        bytes: &chunk1,
                        target_duration_cs: None,
                    },
                    GifChunk {
                        bytes: &chunk0,
                        target_duration_cs: None,
                    },
                ],
                &mut out,
            ),
            Err(GifEncodingError::InvalidGif(_))
        ));
    }

    #[test]
    fn a_long_hold_keeps_the_canvas_that_a_previous_disposal_restores() {
        let mut chunk = Vec::new();
        {
            let palette = [255, 0, 0, 0, 0, 255];
            let mut encoder = gif::Encoder::new(&mut chunk, 4, 4, &palette).unwrap();
            for (index, size, dispose) in [
                (0, 4, gif::DisposalMethod::Keep),
                (1, 2, gif::DisposalMethod::Previous),
            ] {
                encoder
                    .write_frame(&gif::Frame {
                        width: size,
                        height: size,
                        delay: 10,
                        dispose,
                        buffer: vec![index; usize::from(size * size)].into(),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        let mut stitched = Vec::new();
        stitch_gif_chunks(
            &[GifChunk {
                bytes: &chunk,
                target_duration_cs: Some(70_000),
            }],
            &mut stitched,
        )
        .unwrap();

        let (_, _, frames) = decode_gif_rgba(&stitched);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1].1, frames[2].1);
        assert_eq!(frames.iter().map(|f| u32::from(f.0)).sum::<u32>(), 70_000);
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(stitched.as_slice()).unwrap();
        decoder.read_next_frame().unwrap();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            assert_eq!(frame.dispose, gif::DisposalMethod::Previous);
        }
    }

    #[test]
    fn stitched_chunk_target_duration_exceeding_u16_max_preserves_full_time() {
        let c0 = make_gct_only_gif(4, 4, &[255, 0, 0, 0, 0, 0], &[0; 16], 10);
        let c1 = make_gct_only_gif(4, 4, &[0, 255, 0, 0, 0, 0], &[0; 16], 10);
        let mut out = Vec::new();
        stitch_gif_chunks(
            &[
                GifChunk {
                    bytes: &c0,
                    target_duration_cs: Some(70_000),
                },
                GifChunk {
                    bytes: &c1,
                    target_duration_cs: Some(25),
                },
            ],
            &mut out,
        )
        .unwrap();

        let (_, _, frames) = decode_gif_rgba(&out);
        let total_cs: u64 = frames.iter().map(|(d, _)| u64::from(*d)).sum();
        assert_eq!(total_cs, 70_025);
    }
}
