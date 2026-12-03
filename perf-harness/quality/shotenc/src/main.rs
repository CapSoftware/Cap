//! shotenc <corpus dir> <out dir>: bytes, time and fidelity of every encode Cap does today for a
//! screenshot, next to the candidates for phase 3. One JSON line per (image, encoder) on stdout.
//!
//! `app_png.rs` is Cap's own PNG kernel (`apps/desktop-gpui/kernels/src/png.rs`), copied in by
//! the run script, so the "cap-*" rows are byte-for-byte what the app writes.
mod app_png;

use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::time::Instant;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use serde_json::json;

const EIGHT_MP: u64 = 8_000_000;

struct Src {
    name: String,
    rgba: RgbaImage,
    opaque: bool,
    colours: usize,
}

fn rgb_of(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect()
}

fn flatten_white(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4)
        .flat_map(|p| {
            let a = u32::from(p[3]);
            let inv = 255 - a;
            let f = |c: u8| ((u32::from(c) * a + 255 * inv + 127) / 255) as u8;
            [f(p[0]), f(p[1]), f(p[2])]
        })
        .collect()
}

fn count_colours(rgba: &[u8], cap: usize) -> usize {
    let mut set = std::collections::HashSet::new();
    for p in rgba.chunks_exact(4) {
        set.insert(u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
        if set.len() > cap {
            break;
        }
    }
    set.len()
}

/// What the app does for a capture PNG (`screenshot.rs::write_png` and
/// `screenshot_output/encode.rs` agree): RGB when opaque, Fast past 8 MP, else the kernel.
fn cap_png(s: &Src) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    let big = u64::from(w) * u64::from(h) > EIGHT_MP;
    if s.opaque {
        let rgb = rgb_of(s.rgba.as_raw());
        if big {
            let mut out = Vec::new();
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
                .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                .unwrap();
            out
        } else {
            app_png::encode(&rgb, w, h, ExtendedColorType::Rgb8).unwrap()
        }
    } else {
        app_png::encode(s.rgba.as_raw(), w, h, ExtendedColorType::Rgba8).unwrap()
    }
}

/// The clipboard image (`screenshot_export::encode_rgba_png`): always RGBA.
fn cap_png_rgba(s: &Src) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    app_png::encode(s.rgba.as_raw(), w, h, ExtendedColorType::Rgba8).unwrap()
}

fn image_png(s: &Src, c: CompressionType, f: FilterType) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    let mut out = Vec::new();
    if s.opaque {
        PngEncoder::new_with_quality(&mut out, c, f)
            .write_image(&rgb_of(s.rgba.as_raw()), w, h, ExtendedColorType::Rgb8)
            .unwrap();
    } else {
        PngEncoder::new_with_quality(&mut out, c, f)
            .write_image(s.rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
            .unwrap();
    }
    out
}

fn oxi(png: &[u8], level: u8, zopfli: bool) -> Vec<u8> {
    let mut o = oxipng::Options::from_preset(level);
    o.strip = oxipng::StripChunks::Safe;
    if zopfli {
        o.deflate = oxipng::Deflaters::Zopfli {
            iterations: NonZeroU8::new(15).unwrap(),
        };
    }
    oxipng::optimize_from_memory(png, &o).unwrap()
}

fn cap_jpeg(s: &Src, q: u8) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)
        .encode(&flatten_white(s.rgba.as_raw()), w, h, ExtendedColorType::Rgb8)
        .unwrap();
    out
}

fn moz_jpeg(s: &Src, q: u8, full_chroma: bool) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    let mut c = mozjpeg::Compress::new(mozjpeg::ColorSpace::JCS_RGB);
    c.set_size(w as usize, h as usize);
    c.set_quality(f32::from(q));
    if full_chroma {
        c.set_chroma_sampling_pixel_sizes((1, 1), (1, 1));
    }
    let mut started = c.start_compress(Vec::new()).unwrap();
    started.write_scanlines(&flatten_white(s.rgba.as_raw())).unwrap();
    started.finish().unwrap()
}

fn cap_webp_lossless(s: &Src) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    let mut out = Vec::new();
    let enc = image::codecs::webp::WebPEncoder::new_lossless(&mut out);
    if s.opaque {
        enc.write_image(&rgb_of(s.rgba.as_raw()), w, h, ExtendedColorType::Rgb8)
            .unwrap();
    } else {
        enc.write_image(s.rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
            .unwrap();
    }
    out
}

fn libwebp(s: &Src, lossless: bool, quality: f32, method: i32) -> Vec<u8> {
    libwebp_cfg(s, lossless, quality, method, false)
}

fn libwebp_cfg(s: &Src, lossless: bool, quality: f32, method: i32, sharp: bool) -> Vec<u8> {
    let (w, h) = s.rgba.dimensions();
    let enc = webp::Encoder::from_rgba(s.rgba.as_raw(), w, h);
    let mut cfg = webp::WebPConfig::new().unwrap();
    cfg.lossless = i32::from(lossless);
    cfg.quality = quality;
    cfg.method = method;
    // Keep RGB under fully transparent pixels exactly (lossless must round-trip).
    cfg.exact = i32::from(lossless);
    cfg.use_sharp_yuv = i32::from(sharp);
    enc.encode_advanced(&cfg).unwrap().to_vec()
}

fn decode(bytes: &[u8]) -> RgbaImage {
    image::load_from_memory(bytes).unwrap().to_rgba8()
}

fn luma(rgb: &[u8]) -> Vec<f32> {
    rgb.chunks_exact(3)
        .map(|p| 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]))
        .collect()
}

fn blur(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    let k: Vec<f32> = (-5i32..=5)
        .map(|i| (-(i * i) as f32 / (2.0 * 1.5 * 1.5)).exp())
        .collect();
    let s: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|v| v / s).collect();
    let mut tmp = vec![0f32; w * h];
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.;
            for (j, kv) in k.iter().enumerate() {
                let xx = (x as i32 + j as i32 - 5).clamp(0, w as i32 - 1) as usize;
                acc += kv * src[y * w + xx];
            }
            tmp[y * w + x] = acc;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.;
            for (j, kv) in k.iter().enumerate() {
                let yy = (y as i32 + j as i32 - 5).clamp(0, h as i32 - 1) as usize;
                acc += kv * tmp[yy * w + x];
            }
            out[y * w + x] = acc;
        }
    }
    out
}

/// Mean SSIM on luma, Gaussian 11x11 sigma 1.5, both images flattened over white.
fn ssim(a: &RgbaImage, b: &RgbaImage) -> f64 {
    let (w, h) = (a.width() as usize, a.height() as usize);
    let x = luma(&flatten_white(a.as_raw()));
    let y = luma(&flatten_white(b.as_raw()));
    let xx: Vec<f32> = x.iter().map(|v| v * v).collect();
    let yy: Vec<f32> = y.iter().map(|v| v * v).collect();
    let xy: Vec<f32> = x.iter().zip(&y).map(|(a, b)| a * b).collect();
    let (mx, my) = (blur(&x, w, h), blur(&y, w, h));
    let (sxx, syy, sxy) = (blur(&xx, w, h), blur(&yy, w, h), blur(&xy, w, h));
    let (c1, c2) = ((0.01f32 * 255.).powi(2), (0.03f32 * 255.).powi(2));
    let mut sum = 0f64;
    for i in 0..w * h {
        let (ux, uy) = (mx[i], my[i]);
        let vx = sxx[i] - ux * ux;
        let vy = syy[i] - uy * uy;
        let cxy = sxy[i] - ux * uy;
        sum += f64::from(((2. * ux * uy + c1) * (2. * cxy + c2)) / ((ux * ux + uy * uy + c1) * (vx + vy + c2)));
    }
    sum / (w * h) as f64
}

fn png_colour_type(png: &[u8]) -> Option<u8> {
    (png.len() > 26 && &png[12..16] == b"IHDR").then(|| png[25])
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let corpus = PathBuf::from(&args[1]);
    let out = PathBuf::from(&args[2]);
    std::fs::create_dir_all(&out).unwrap();
    let only = std::env::var("SHOTENC_ONLY").ok();
    let mut files: Vec<_> = std::fs::read_dir(&corpus)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    files.sort();
    for path in files {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        let rgba = image::open(&path).unwrap().to_rgba8();
        let opaque = rgba.pixels().all(|p| p.0[3] == 255);
        let colours = count_colours(rgba.as_raw(), 256);
        let src = Src { name, rgba, opaque, colours };
        run_image(&src, &out);
    }
}

fn timed<F: FnMut() -> Vec<u8>>(mut f: F) -> (Vec<u8>, f64) {
    let t = Instant::now();
    let first = f();
    let one = t.elapsed().as_secs_f64() * 1000.;
    if one > 400. {
        return (first, one);
    }
    let mut times = vec![one];
    for _ in 0..2 {
        let t = Instant::now();
        let _ = f();
        times.push(t.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (first, times[1])
}

fn emit(s: &Src, out: &Path, encoder: &str, family: &str, setting: &str, lossy: bool, bytes: &[u8], ms: f64) {
    let (w, h) = s.rgba.dimensions();
    let ext = match family {
        "png" => "png",
        "jpeg" => "jpg",
        _ => "webp",
    };
    let file = out.join(format!("{}__{}.{}", s.name, encoder, ext));
    std::fs::write(&file, bytes).unwrap();
    let decoded = decode(bytes);
    let (lossless, ssim_v, dec) = if lossy {
        let dec = out.join(format!("{}__{}.dec.png", s.name, encoder));
        decoded.save(&dec).unwrap();
        (None, Some(ssim(&s.rgba, &decoded)), Some(dec))
    } else {
        // JPEG is opaque only; compare what survives (RGB over white) for lossless formats too.
        (Some(decoded.as_raw() == s.rgba.as_raw()), None, None)
    };
    let row = json!({
        "image": s.name, "w": w, "h": h, "alpha": !s.opaque, "colours_le_256": s.colours <= 256,
        "encoder": encoder, "family": family, "setting": setting, "bytes": bytes.len(),
        "bpp": bytes.len() as f64 * 8.0 / f64::from(w * h), "ms": (ms * 10.).round() / 10.,
        "lossless_exact": lossless, "ssim": ssim_v,
        "png_colour_type": if family == "png" { png_colour_type(bytes) } else { None },
        "file": file.file_name().unwrap().to_string_lossy(),
        "decoded": dec.map(|d| d.file_name().unwrap().to_string_lossy().to_string()),
    });
    println!("{row}");
}

fn run_image(s: &Src, out: &Path) {
    // Cap today.
    let (cap, ms) = timed(|| cap_png(s));
    emit(s, out, "cap-png", "png", "app: kernel level 6 strips (Fast past 8 MP)", false, &cap, ms);
    let (b, ms) = timed(|| cap_png_rgba(s));
    emit(s, out, "cap-png-rgba-clipboard", "png", "app: clipboard image, always RGBA", false, &b, ms);
    let (b, ms) = timed(|| cap_webp_lossless(s));
    emit(s, out, "cap-webp-lossless", "webp", "app: image-webp lossless", false, &b, ms);
    if s.opaque {
        for q in [50u8, 60, 70, 75, 80, 85, 90, 93, 95, 97, 100] {
            let (b, ms) = timed(|| cap_jpeg(s, q));
            let tag = if q == 90 { "app default" } else { "app encoder" };
            emit(s, out, &format!("cap-jpeg-q{q}"), "jpeg", tag, true, &b, ms);
        }
    }

    // Lossless PNG candidates.
    for (label, c, f) in [
        ("png-image-default-adaptive", CompressionType::Default, FilterType::Adaptive),
        ("png-image-best-adaptive", CompressionType::Best, FilterType::Adaptive),
        ("png-image-best-paeth", CompressionType::Best, FilterType::Paeth),
        ("png-image-fast-adaptive", CompressionType::Fast, FilterType::Adaptive),
    ] {
        let (b, ms) = timed(|| image_png(s, c, f));
        emit(s, out, label, "png", "image crate", false, &b, ms);
    }
    for level in [1u8, 2, 3, 4, 6] {
        let (b, ms) = timed(|| oxi(&cap, level, false));
        emit(s, out, &format!("oxipng-o{level}"), "png", "oxipng on cap-png, strip safe, reductions incl. palette when exact", false, &b, ms);
    }
    let (w, h) = s.rgba.dimensions();
    if u64::from(w) * u64::from(h) <= 4_200_000 {
        let (b, ms) = timed(|| oxi(&cap, 2, true));
        emit(s, out, "oxipng-o2-zopfli15", "png", "oxipng + zopfli 15 iterations", false, &b, ms);
    }

    // Lossless WebP candidates.
    for m in [0, 4, 6] {
        let (b, ms) = timed(|| libwebp(s, true, 100., m));
        emit(s, out, &format!("libwebp-lossless-m{m}"), "webp", "libwebp lossless q100", false, &b, ms);
    }

    // Lossy candidates (equal-quality search happens in metrics.py).
    for q in [50u8, 60, 70, 75, 80, 85, 90, 93, 95, 97, 100] {
        if s.opaque {
            let (b, ms) = timed(|| moz_jpeg(s, q, false));
            emit(s, out, &format!("mozjpeg-q{q}"), "jpeg", "mozjpeg defaults (4:2:0, progressive, trellis)", true, &b, ms);
            let (b, ms) = timed(|| moz_jpeg(s, q, true));
            emit(s, out, &format!("mozjpeg444-q{q}"), "jpeg", "mozjpeg 4:4:4", true, &b, ms);
        }
        let (b, ms) = timed(|| libwebp(s, false, f32::from(q), 4));
        emit(s, out, &format!("libwebp-q{q}"), "webp", "libwebp lossy method 4", true, &b, ms);
        let (b, ms) = timed(|| libwebp_cfg(s, false, f32::from(q), 4, true));
        emit(s, out, &format!("libwebpsharp-q{q}"), "webp", "libwebp lossy method 4, sharp YUV", true, &b, ms);
    }
}
