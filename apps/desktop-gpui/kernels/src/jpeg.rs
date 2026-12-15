//! Byte-identical baseline JPEG encoding, specialized for packed RGB/RGBA.
//!
//! The FDCT below is the integer IJG jfdctint algorithm (Independent JPEG
//! Group, libjpeg 9a), matching the `image` crate's encoder math exactly. The
//! entropy writer is specialized for `Vec<u8>` and the independent 8x8 block
//! transforms run on a small worker band pipeline; the Huffman bitstream is
//! still emitted serially in scan order, so the bytes are unchanged.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

const STD_LUMA_QTABLE: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const STD_CHROMA_QTABLE: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

const UNZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const CONST_BITS: i32 = 13;
const PASS1_BITS: i32 = 2;
const FIX_0_298631336: i32 = 2446;
const FIX_0_390180644: i32 = 3196;
const FIX_0_541196100: i32 = 4433;
const FIX_0_765366865: i32 = 6270;
const FIX_0_899976223: i32 = 7373;
const FIX_1_175875602: i32 = 9633;
const FIX_1_501321110: i32 = 12299;
const FIX_1_847759065: i32 = 15137;
const FIX_1_961570560: i32 = 16069;
const FIX_2_053119869: i32 = 16819;
const FIX_2_562915447: i32 = 20995;
const FIX_3_072711026: i32 = 25172;

fn fdct(samples: &[u8; 64], coeffs: &mut [i32; 64]) {
    for y in 0usize..8 {
        let y0 = y * 8;
        let t0 = i32::from(samples[y0]) + i32::from(samples[y0 + 7]);
        let t1 = i32::from(samples[y0 + 1]) + i32::from(samples[y0 + 6]);
        let t2 = i32::from(samples[y0 + 2]) + i32::from(samples[y0 + 5]);
        let t3 = i32::from(samples[y0 + 3]) + i32::from(samples[y0 + 4]);
        let t10 = t0 + t3;
        let t12 = t0 - t3;
        let t11 = t1 + t2;
        let t13 = t1 - t2;
        let t0 = i32::from(samples[y0]) - i32::from(samples[y0 + 7]);
        let t1 = i32::from(samples[y0 + 1]) - i32::from(samples[y0 + 6]);
        let t2 = i32::from(samples[y0 + 2]) - i32::from(samples[y0 + 5]);
        let t3 = i32::from(samples[y0 + 3]) - i32::from(samples[y0 + 4]);
        coeffs[y0] = (t10 + t11 - 8 * 128) << PASS1_BITS;
        coeffs[y0 + 4] = (t10 - t11) << PASS1_BITS;
        let mut z1 = (t12 + t13) * FIX_0_541196100;
        z1 += 1 << (CONST_BITS - PASS1_BITS - 1);
        coeffs[y0 + 2] = (z1 + t12 * FIX_0_765366865) >> (CONST_BITS - PASS1_BITS);
        coeffs[y0 + 6] = (z1 - t13 * FIX_1_847759065) >> (CONST_BITS - PASS1_BITS);
        let t12 = t0 + t2;
        let t13 = t1 + t3;
        let mut z1 = (t12 + t13) * FIX_1_175875602;
        z1 += 1 << (CONST_BITS - PASS1_BITS - 1);
        let mut t12 = t12 * (-FIX_0_390180644);
        let mut t13 = t13 * (-FIX_1_961570560);
        t12 += z1;
        t13 += z1;
        let z1 = (t0 + t3) * (-FIX_0_899976223);
        let mut t0 = t0 * FIX_1_501321110;
        let mut t3 = t3 * FIX_0_298631336;
        t0 += z1 + t12;
        t3 += z1 + t13;
        let z1 = (t1 + t2) * (-FIX_2_562915447);
        let mut t1 = t1 * FIX_3_072711026;
        let mut t2 = t2 * FIX_2_053119869;
        t1 += z1 + t13;
        t2 += z1 + t12;
        coeffs[y0 + 1] = t0 >> (CONST_BITS - PASS1_BITS);
        coeffs[y0 + 3] = t1 >> (CONST_BITS - PASS1_BITS);
        coeffs[y0 + 5] = t2 >> (CONST_BITS - PASS1_BITS);
        coeffs[y0 + 7] = t3 >> (CONST_BITS - PASS1_BITS);
    }
    for x in (0usize..8).rev() {
        let t0 = coeffs[x] + coeffs[x + 8 * 7];
        let t1 = coeffs[x + 8] + coeffs[x + 8 * 6];
        let t2 = coeffs[x + 8 * 2] + coeffs[x + 8 * 5];
        let t3 = coeffs[x + 8 * 3] + coeffs[x + 8 * 4];
        let t10 = t0 + t3 + (1 << (PASS1_BITS - 1));
        let t12 = t0 - t3;
        let t11 = t1 + t2;
        let t13 = t1 - t2;
        let t0 = coeffs[x] - coeffs[x + 8 * 7];
        let t1 = coeffs[x + 8] - coeffs[x + 8 * 6];
        let t2 = coeffs[x + 8 * 2] - coeffs[x + 8 * 5];
        let t3 = coeffs[x + 8 * 3] - coeffs[x + 8 * 4];
        coeffs[x] = (t10 + t11) >> PASS1_BITS;
        coeffs[x + 8 * 4] = (t10 - t11) >> PASS1_BITS;
        let mut z1 = (t12 + t13) * FIX_0_541196100;
        z1 += 1 << (CONST_BITS + PASS1_BITS - 1);
        coeffs[x + 8 * 2] = (z1 + t12 * FIX_0_765366865) >> (CONST_BITS + PASS1_BITS);
        coeffs[x + 8 * 6] = (z1 - t13 * FIX_1_847759065) >> (CONST_BITS + PASS1_BITS);
        let t12 = t0 + t2;
        let t13 = t1 + t3;
        let mut z1 = (t12 + t13) * FIX_1_175875602;
        z1 += 1 << (CONST_BITS - PASS1_BITS - 1);
        let mut t12 = t12 * (-FIX_0_390180644);
        let mut t13 = t13 * (-FIX_1_961570560);
        t12 += z1;
        t13 += z1;
        let z1 = (t0 + t3) * (-FIX_0_899976223);
        let mut t0 = t0 * FIX_1_501321110;
        let mut t3 = t3 * FIX_0_298631336;
        t0 += z1 + t12;
        t3 += z1 + t13;
        let z1 = (t1 + t2) * (-FIX_2_562915447);
        let mut t1 = t1 * FIX_3_072711026;
        let mut t2 = t2 * FIX_2_053119869;
        t1 += z1 + t13;
        t2 += z1 + t12;
        coeffs[x + 8] = t0 >> (CONST_BITS + PASS1_BITS);
        coeffs[x + 8 * 3] = t1 >> (CONST_BITS + PASS1_BITS);
        coeffs[x + 8 * 5] = t2 >> (CONST_BITS + PASS1_BITS);
        coeffs[x + 8 * 7] = t3 >> (CONST_BITS + PASS1_BITS);
    }
}

type HuffTable = [(u8, u16); 256];

struct Header {
    bytes: Vec<u8>,
    sof0: usize,
    luma_dc: HuffTable,
    luma_ac: HuffTable,
    chroma_dc: HuffTable,
    chroma_ac: HuffTable,
}

fn derive_codes_and_sizes(bits: &[u8; 16]) -> ([u8; 256], [u16; 256]) {
    let mut huffsize = [0u8; 256];
    let mut huffcode = [0u16; 256];
    let mut k = 0;
    for (i, &count) in bits.iter().enumerate() {
        for _ in 0..count {
            huffsize[k] = i as u8 + 1;
            k += 1;
        }
    }
    huffsize[k] = 0;
    k = 0;
    let mut code = 0u16;
    let mut size = huffsize[0];
    while huffsize[k] != 0 {
        huffcode[k] = code;
        code += 1;
        k += 1;
        if huffsize[k] == size {
            continue;
        }
        let diff = huffsize[k].wrapping_sub(size);
        code = if diff < 16 { code << diff } else { 0 };
        size = size.wrapping_add(diff);
    }
    (huffsize, huffcode)
}

fn build_lut(bits: &[u8; 16], values: &[u8]) -> HuffTable {
    let mut lut = [(17u8, 0u16); 256];
    let (sizes, codes) = derive_codes_and_sizes(bits);
    for (i, &value) in values.iter().enumerate() {
        lut[value as usize] = (sizes[i], codes[i]);
    }
    lut
}

fn build_header(quality: u8) -> Header {
    let mut encoded = Vec::with_capacity(1024);
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality);
    encoder
        .encode(&[0u8; 3], 1, 1, image::ExtendedColorType::Rgb8)
        .expect("1x1 JPEG header");
    let mut luma_dc = [(17u8, 0u16); 256];
    let mut luma_ac = luma_dc;
    let mut chroma_dc = luma_dc;
    let mut chroma_ac = luma_dc;
    let mut sof0 = 0;
    let mut pos = 2;
    while pos + 4 <= encoded.len() {
        assert_eq!(encoded[pos], 0xFF, "JPEG marker expected");
        let marker = encoded[pos + 1];
        let len = usize::from(u16::from_be_bytes([encoded[pos + 2], encoded[pos + 3]]));
        let end = pos + 2 + len;
        if marker == 0xDA {
            encoded.truncate(end);
            break;
        }
        if marker == 0xC0 {
            sof0 = pos;
        }
        if marker == 0xC4 {
            let payload = &encoded[pos + 4..end];
            let class = payload[0] >> 4;
            let destination = payload[0] & 0x0F;
            let bits: [u8; 16] = payload[1..17].try_into().unwrap();
            let values = &payload[17..];
            let lut = build_lut(&bits, values);
            match (class, destination) {
                (0, 0) => luma_dc = lut,
                (1, 0) => luma_ac = lut,
                (0, 1) => chroma_dc = lut,
                (1, 1) => chroma_ac = lut,
                _ => {}
            }
        }
        pos = end;
    }
    Header {
        bytes: encoded,
        sof0,
        luma_dc,
        luma_ac,
        chroma_dc,
        chroma_ac,
    }
}

fn header(quality: u8) -> Arc<Header> {
    static CACHE: OnceLock<Mutex<HashMap<u8, Arc<Header>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(header) = guard.get(&quality) {
        return header.clone();
    }
    let built = Arc::new(build_header(quality));
    guard.insert(quality, built.clone());
    built
}

fn quant_tables(quality: u8) -> ([u8; 64], [u8; 64]) {
    let scale = u32::from(quality.clamp(1, 100));
    let scale = if scale < 50 {
        5000 / scale
    } else {
        200 - scale * 2
    };
    let scale_table = |table: &[u8; 64]| {
        let mut out = [0u8; 64];
        for (dst, &src) in out.iter_mut().zip(table) {
            *dst = ((u32::from(src) * scale + 50) / 100).clamp(1, u32::from(u8::MAX)) as u8;
        }
        out
    };
    (
        scale_table(&STD_LUMA_QTABLE),
        scale_table(&STD_CHROMA_QTABLE),
    )
}

trait Source: Sync {
    const STRIDE: usize;
    fn data(&self) -> &[u8];
    fn width(&self) -> usize;
    fn height(&self) -> usize;
    fn decode(px: &[u8]) -> (i32, i32, i32);
}

struct RgbSource<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

impl Source for RgbSource<'_> {
    const STRIDE: usize = 3;
    fn data(&self) -> &[u8] {
        self.data
    }
    fn width(&self) -> usize {
        self.width
    }
    fn height(&self) -> usize {
        self.height
    }
    #[inline(always)]
    fn decode(px: &[u8]) -> (i32, i32, i32) {
        (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]))
    }
}

struct RgbaOpaqueSource<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

impl Source for RgbaOpaqueSource<'_> {
    const STRIDE: usize = 4;
    fn data(&self) -> &[u8] {
        self.data
    }
    fn width(&self) -> usize {
        self.width
    }
    fn height(&self) -> usize {
        self.height
    }
    #[inline(always)]
    fn decode(px: &[u8]) -> (i32, i32, i32) {
        (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]))
    }
}

struct RgbaOverWhiteSource<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

impl Source for RgbaOverWhiteSource<'_> {
    const STRIDE: usize = 4;
    fn data(&self) -> &[u8] {
        self.data
    }
    fn width(&self) -> usize {
        self.width
    }
    fn height(&self) -> usize {
        self.height
    }
    #[inline(always)]
    fn decode(px: &[u8]) -> (i32, i32, i32) {
        let alpha = u32::from(px[3]);
        if alpha == 255 {
            return (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
        }
        let inv = 255 - alpha;
        let blend = |channel: u8| ((u32::from(channel) * alpha + 255 * inv + 127) / 255) as i32;
        (blend(px[0]), blend(px[1]), blend(px[2]))
    }
}

#[inline(always)]
fn ycbcr(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    const C_YR: i32 = 19595;
    const C_YG: i32 = 38469;
    const C_YB: i32 = 7471;
    const Y_ROUNDING: i32 = (1 << 15) - 1;
    const C_UR: i32 = 11059;
    const C_UG: i32 = 21709;
    const C_UB: i32 = 32768;
    const UV_BIAS_ROUNDING: i32 = (128 * (1 << 16)) + ((1 << 15) - 1);
    const C_VR: i32 = C_UB;
    const C_VG: i32 = 27439;
    const C_VB: i32 = 5329;
    let y = (C_YR * r + C_YG * g + C_YB * b + Y_ROUNDING) >> 16;
    let cb = (-C_UR * r - C_UG * g + C_UB * b + UV_BIAS_ROUNDING) >> 16;
    let cr = (C_VR * r - C_VG * g - C_VB * b + UV_BIAS_ROUNDING) >> 16;
    (y as u8, cb as u8, cr as u8)
}

#[inline(always)]
fn quantize(dct: &[i32; 64], table: &[u8; 64], out: &mut [i16]) -> i16 {
    let mut natural = [0i16; 64];
    for i in 0..64 {
        natural[i] = (((dct[i] / 8) as f32 / f32::from(table[i])).round() as i32) as i16;
    }
    let mut last = 0i16;
    for k in 0..64 {
        let value = natural[UNZIGZAG[k] as usize];
        out[k] = value;
        if value != 0 {
            last = k as i16;
        }
    }
    last
}

fn compute_mcu<S: Source>(
    source: &S,
    x0: usize,
    y0: usize,
    luma_table: &[u8; 64],
    chroma_table: &[u8; 64],
    out: &mut [i16; 195],
) {
    let width = source.width();
    let height = source.height();
    let data = source.data();
    let mut yblock = [0u8; 64];
    let mut cbblock = [0u8; 64];
    let mut crblock = [0u8; 64];
    if x0 + 8 <= width && y0 + 8 <= height {
        for row in 0..8 {
            let base = ((y0 + row) * width + x0) * S::STRIDE;
            let pixels = &data[base..base + 8 * S::STRIDE];
            for col in 0..8 {
                let (r, g, b) = S::decode(&pixels[col * S::STRIDE..]);
                let (y, cb, cr) = ycbcr(r, g, b);
                yblock[row * 8 + col] = y;
                cbblock[row * 8 + col] = cb;
                crblock[row * 8 + col] = cr;
            }
        }
    } else {
        for row in 0..8 {
            let sy = (y0 + row).min(height - 1);
            for col in 0..8 {
                let sx = (x0 + col).min(width - 1);
                let base = (sy * width + sx) * S::STRIDE;
                let (r, g, b) = S::decode(&data[base..]);
                let (y, cb, cr) = ycbcr(r, g, b);
                yblock[row * 8 + col] = y;
                cbblock[row * 8 + col] = cb;
                crblock[row * 8 + col] = cr;
            }
        }
    }
    let mut dct = [0i32; 64];
    fdct(&yblock, &mut dct);
    let luma_last = quantize(&dct, luma_table, &mut out[0..64]);
    fdct(&cbblock, &mut dct);
    let cb_last = quantize(&dct, chroma_table, &mut out[64..128]);
    fdct(&crblock, &mut dct);
    let cr_last = quantize(&dct, chroma_table, &mut out[128..192]);
    out[192] = luma_last;
    out[193] = cb_last;
    out[194] = cr_last;
}

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    nbits: u32,
}

impl BitWriter {
    fn new(out: Vec<u8>) -> Self {
        Self {
            out,
            acc: 0,
            nbits: 0,
        }
    }

    #[inline(always)]
    fn write_bits(&mut self, bits: u64, size: u32) {
        if size == 0 {
            return;
        }
        self.acc |= (bits & ((1u64 << size) - 1)) << (64 - self.nbits - size);
        self.nbits += size;
        while self.nbits >= 8 {
            let byte = (self.acc >> 56) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
            self.acc <<= 8;
            self.nbits -= 8;
        }
    }

    #[inline(always)]
    fn write_pair(&mut self, code: u16, code_size: u8, value: u16, value_size: u8) {
        let size = u32::from(code_size) + u32::from(value_size);
        let bits = (u64::from(code) << u32::from(value_size))
            | u64::from(value & ((1u16 << value_size.min(16)) - 1));
        self.write_bits(bits, size);
    }

    fn finish(mut self) -> Vec<u8> {
        self.write_bits(0x7F, 7);
        self.out.extend_from_slice(&[0xFF, 0xD9]);
        self.out
    }
}

#[inline(always)]
fn coefficient(coefficient: i32) -> (u8, u16) {
    let magnitude = coefficient.unsigned_abs();
    let num_bits = (32 - magnitude.leading_zeros()) as u8;
    let mask = (1u32 << num_bits) - 1;
    let val = if coefficient < 0 {
        (coefficient - 1) as u32 & mask
    } else {
        coefficient as u32 & mask
    };
    (num_bits, val as u16)
}

fn write_block(
    writer: &mut BitWriter,
    block: &[i16],
    last: usize,
    prevdc: i32,
    dctable: &HuffTable,
    actable: &HuffTable,
) -> i32 {
    let dcval = i32::from(block[0]);
    let diff = dcval - prevdc;
    let (size, value) = coefficient(diff);
    let (code_size, code) = dctable[size as usize];
    writer.write_pair(code, code_size, value, size);
    let mut zero_run = 0u32;
    let mut k = 1;
    while k <= last {
        let value = i32::from(block[k]);
        if value == 0 {
            zero_run += 1;
        } else {
            while zero_run > 15 {
                let (code_size, code) = actable[0xF0];
                writer.write_bits(u64::from(code), u32::from(code_size));
                zero_run -= 16;
            }
            let (size, bits) = coefficient(value);
            let symbol = ((zero_run << 4) | u32::from(size)) as usize;
            let (code_size, code) = actable[symbol];
            writer.write_pair(code, code_size, bits, size);
            zero_run = 0;
        }
        k += 1;
    }
    if last < 63 {
        let (code_size, code) = actable[0x00];
        writer.write_bits(u64::from(code), u32::from(code_size));
    }
    dcval
}

fn write_band(writer: &mut BitWriter, band: &[[i16; 195]], header: &Header, dc: &mut [i32; 3]) {
    for block in band {
        dc[0] = write_block(
            writer,
            &block[0..64],
            block[192] as usize,
            dc[0],
            &header.luma_dc,
            &header.luma_ac,
        );
        dc[1] = write_block(
            writer,
            &block[64..128],
            block[193] as usize,
            dc[1],
            &header.chroma_dc,
            &header.chroma_ac,
        );
        dc[2] = write_block(
            writer,
            &block[128..192],
            block[194] as usize,
            dc[2],
            &header.chroma_dc,
            &header.chroma_ac,
        );
    }
}

fn encode_with<S: Source>(source: &S, quality: u8) -> Vec<u8> {
    let quality = quality.clamp(1, 100);
    let (luma_table, chroma_table) = quant_tables(quality);
    let header = header(quality);
    let mcu_w = source.width().div_ceil(8);
    let mcu_h = source.height().div_ceil(8);
    let pixels = source.width() * source.height();
    let mut bytes = Vec::with_capacity(header.bytes.len() + pixels + pixels / 4 + 1024);
    bytes.extend_from_slice(&header.bytes);
    let sof = header.sof0;
    bytes[sof + 5..sof + 7].copy_from_slice(&(source.height() as u16).to_be_bytes());
    bytes[sof + 7..sof + 9].copy_from_slice(&(source.width() as u16).to_be_bytes());
    let mut writer = BitWriter::new(bytes);
    let mut dc = [0i32; 3];
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8);
    if threads <= 1 || pixels < 256 * 256 {
        let mut slot = [0i16; 195];
        for my in 0..mcu_h {
            for mx in 0..mcu_w {
                compute_mcu(
                    source,
                    mx * 8,
                    my * 8,
                    &luma_table,
                    &chroma_table,
                    &mut slot,
                );
                dc[0] = write_block(
                    &mut writer,
                    &slot[0..64],
                    slot[192] as usize,
                    dc[0],
                    &header.luma_dc,
                    &header.luma_ac,
                );
                dc[1] = write_block(
                    &mut writer,
                    &slot[64..128],
                    slot[193] as usize,
                    dc[1],
                    &header.chroma_dc,
                    &header.chroma_ac,
                );
                dc[2] = write_block(
                    &mut writer,
                    &slot[128..192],
                    slot[194] as usize,
                    dc[2],
                    &header.chroma_dc,
                    &header.chroma_ac,
                );
            }
        }
        return writer.finish();
    }

    let target_bands = threads * 4;
    let band_rows = mcu_h.div_ceil(target_bands).clamp(1, 16);
    let bands = mcu_h.div_ceil(band_rows);
    let next_band = AtomicUsize::new(0);
    let (sender, receiver) = mpsc::sync_channel::<(usize, Vec<[i16; 195]>)>(threads * 2);
    let mut pending: BTreeMap<usize, Vec<[i16; 195]>> = BTreeMap::new();
    let mut expected = 0usize;
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let sender = sender.clone();
            let next_band = &next_band;
            scope.spawn(move || {
                loop {
                    let band = next_band.fetch_add(1, Ordering::Relaxed);
                    if band >= bands {
                        break;
                    }
                    let first_row = band * band_rows;
                    let last_row = (first_row + band_rows).min(mcu_h);
                    let mut blocks = Vec::with_capacity((last_row - first_row) * mcu_w);
                    for my in first_row..last_row {
                        for mx in 0..mcu_w {
                            let mut block = [0i16; 195];
                            compute_mcu(
                                source,
                                mx * 8,
                                my * 8,
                                &luma_table,
                                &chroma_table,
                                &mut block,
                            );
                            blocks.push(block);
                        }
                    }
                    if sender.send((band, blocks)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        while expected < bands {
            let Ok((index, blocks)) = receiver.recv() else {
                break;
            };
            pending.insert(index, blocks);
            while let Some(blocks) = pending.remove(&expected) {
                write_band(&mut writer, &blocks, &header, &mut dc);
                expected += 1;
            }
        }
    });
    writer.finish()
}

pub fn encode_rgb(rgb: &[u8], width: u32, height: u32, quality: u8) -> image::ImageResult<Vec<u8>> {
    if rgb.len() != width as usize * height as usize * 3
        || width == 0
        || height == 0
        || width > u16::MAX as u32
        || height > u16::MAX as u32
    {
        let mut buffer = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality).encode(
            rgb,
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )?;
        return Ok(buffer);
    }
    let source = RgbSource {
        data: rgb,
        width: width as usize,
        height: height as usize,
    };
    Ok(encode_with(&source, quality))
}

pub fn encode_rgba_over_white(
    rgba: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> image::ImageResult<Vec<u8>> {
    if rgba.len() != width as usize * height as usize * 4
        || width == 0
        || height == 0
        || width > u16::MAX as u32
        || height > u16::MAX as u32
    {
        let rgb = crate::codec::flatten_rgba_to_rgb_over_white(rgba);
        let mut buffer = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality).encode(
            &rgb,
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )?;
        return Ok(buffer);
    }
    if crate::screenshot::is_opaque(rgba) {
        let source = RgbaOpaqueSource {
            data: rgba,
            width: width as usize,
            height: height as usize,
        };
        Ok(encode_with(&source, quality))
    } else {
        let source = RgbaOverWhiteSource {
            data: rgba,
            width: width as usize,
            height: height as usize,
        };
        Ok(encode_with(&source, quality))
    }
}

#[cfg(test)]
fn encode_rgba_reference(rgba: &[u8], width: u32, height: u32, quality: u8) -> Vec<u8> {
    let rgb = crate::codec::flatten_rgba_to_rgb_over_white(rgba);
    crate::codec::encode_jpeg_rgb_reference(&rgb, width, height, quality).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_encode_rgb(rgb: &[u8], width: u32, height: u32, quality: u8) -> Vec<u8> {
        let mut buffer = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality)
            .encode(rgb, width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        buffer
    }

    fn pattern(width: u32, height: u32) -> Vec<u8> {
        let mut state = 0x1234_5678u32;
        let mut out = Vec::with_capacity(width as usize * height as usize * 3);
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let band = ((x / 7 + y / 5) % 9) as u8 * 23;
                let noise = if (x + y) % 13 == 0 { state as u8 } else { 0 };
                out.extend_from_slice(&[band, band.wrapping_add(noise), (x ^ y) as u8]);
            }
        }
        out
    }

    #[test]
    fn rgb_matches_the_image_encoder_byte_for_byte_across_sizes_and_qualities() {
        for (width, height) in [
            (1, 1),
            (2, 3),
            (7, 9),
            (8, 8),
            (15, 17),
            (64, 48),
            (127, 65),
            (257, 193),
        ] {
            let rgb = pattern(width, height);
            for quality in [1, 20, 50, 75, 90, 95, 100] {
                let expected = image_encode_rgb(&rgb, width, height, quality);
                let actual = encode_rgb(&rgb, width, height, quality).unwrap();
                assert_eq!(actual, expected, "{width}x{height} q{quality}");
            }
        }
    }

    #[test]
    fn parallel_band_path_matches_the_image_encoder_byte_for_byte() {
        for (width, height) in [(513u32, 321u32), (1024, 768)] {
            let rgb = pattern(width, height);
            let expected = image_encode_rgb(&rgb, width, height, 90);
            let actual = encode_rgb(&rgb, width, height, 90).unwrap();
            assert_eq!(actual, expected, "{width}x{height}");
        }
    }

    #[test]
    fn rgba_over_white_matches_the_image_encoder_byte_for_byte() {
        for (width, height) in [
            (1u32, 1u32),
            (5, 7),
            (17, 16),
            (65, 33),
            (200, 150),
            (300, 200),
        ] {
            let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
            let mut state = 0x51a7_9b3du32;
            for y in 0..height {
                for x in 0..width {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    let alpha = match (x + y) % 5 {
                        0 => 0,
                        1 => 255,
                        _ => (state % 254 + 1) as u8,
                    };
                    rgba.extend_from_slice(&[
                        state as u8,
                        (state >> 8) as u8,
                        (x.wrapping_mul(31) ^ y.wrapping_mul(17)) as u8,
                        alpha,
                    ]);
                }
            }
            for quality in [20, 75, 90, 100] {
                let expected = encode_rgba_reference(&rgba, width, height, quality);
                let actual = encode_rgba_over_white(&rgba, width, height, quality).unwrap();
                assert_eq!(actual, expected, "{width}x{height} q{quality}");
            }
        }
    }

    #[test]
    fn transparent_and_opaque_paths_agree_with_flattening() {
        for (width, height) in [(32u32, 32u32), (321, 197)] {
            let mut opaque = Vec::with_capacity(width as usize * height as usize * 4);
            let rgb = pattern(width, height);
            for pixel in rgb.chunks_exact(3) {
                opaque.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            let mut translucent = opaque.clone();
            for (index, pixel) in translucent.chunks_exact_mut(4).enumerate() {
                if index % 7 == 0 {
                    pixel[3] = (index % 256) as u8;
                }
            }
            for image in [opaque, translucent] {
                let expected = encode_rgba_reference(&image, width, height, 90);
                let actual = encode_rgba_over_white(&image, width, height, 90).unwrap();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn quantized_coefficients_fit_the_compact_band_storage() {
        for pattern in [
            vec![0u8; 8 * 8 * 3],
            vec![255u8; 8 * 8 * 3],
            (0..8 * 8 * 3)
                .map(|i| if (i / 3 + i / 24) % 2 == 0 { 255 } else { 0 })
                .collect::<Vec<_>>(),
        ] {
            let rgb = pattern;
            let mut reference = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut reference, 100)
                .encode(&rgb, 8, 8, image::ExtendedColorType::Rgb8)
                .unwrap();
            assert_eq!(encode_rgb(&rgb, 8, 8, 100).unwrap(), reference);
        }
    }
}
