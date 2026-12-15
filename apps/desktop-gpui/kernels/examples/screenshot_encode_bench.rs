use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use cap_gpui_kernels::image_meta::{self, Colour, ImageMeta};
use cap_gpui_kernels::{codec, png, screenshot, thumbnail};
use image::{Rgba, RgbaImage};

struct CountingAlloc;
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static ALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[cfg(unix)]
fn cpu_ns() -> u64 {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) != 0 {
            return 0;
        }
        let user =
            usage.ru_utime.tv_sec as u64 * 1_000_000_000 + usage.ru_utime.tv_usec as u64 * 1000;
        let sys =
            usage.ru_stime.tv_sec as u64 * 1_000_000_000 + usage.ru_stime.tv_usec as u64 * 1000;
        user + sys
    }
}

#[cfg(not(unix))]
fn cpu_ns() -> u64 {
    0
}

struct Measured {
    bytes: u64,
    hash: String,
}

fn measure<T>(
    operation: &str,
    size: &str,
    variant: &str,
    samples: usize,
    warmups: usize,
    f: impl Fn() -> T,
    inspect: impl Fn(&T) -> (u64, String),
) -> Measured {
    for _ in 0..warmups {
        black_box(f());
    }
    let mut walls = Vec::new();
    let mut cpus = Vec::new();
    let mut alloc_bytes = 0;
    let mut alloc_calls = 0;
    let mut bytes = 0;
    let mut hash = String::new();
    for _ in 0..samples {
        ALLOC_BYTES.store(0, Ordering::Relaxed);
        ALLOC_CALLS.store(0, Ordering::Relaxed);
        COUNTING.store(true, Ordering::SeqCst);
        let cpu0 = cpu_ns();
        let start = Instant::now();
        let out = f();
        let wall = start.elapsed().as_nanos() as f64 / 1e6;
        let cpu = cpu_ns().saturating_sub(cpu0) as f64 / 1e6;
        COUNTING.store(false, Ordering::SeqCst);
        (bytes, hash) = inspect(&out);
        black_box(&out);
        walls.push(wall);
        cpus.push(cpu);
        alloc_bytes = ALLOC_BYTES.load(Ordering::Relaxed);
        alloc_calls = ALLOC_CALLS.load(Ordering::Relaxed);
    }
    walls.sort_by(f64::total_cmp);
    cpus.sort_by(f64::total_cmp);
    let wall_ms = walls[walls.len() / 2];
    let cpu_ms = cpus[cpus.len() / 2];
    println!(
        "RESULT,{operation},{size},{variant},{wall_ms:.2},{cpu_ms:.2},{alloc_bytes},{alloc_calls},{bytes},{hash}"
    );
    Measured { bytes, hash }
}

fn assert_same(label: &str, before: &Measured, after: &Measured) {
    assert_eq!(
        (before.bytes, &before.hash),
        (after.bytes, &after.hash),
        "{label} output changed"
    );
}

fn screen_like(width: u32, height: u32, alpha: bool) -> RgbaImage {
    let mut state = 0x2545_f491_u32;
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let band = ((x / 37 + y / 23) % 7) as u8 * 30;
            let noise = if (x + y) % 11 == 0 { state as u8 } else { 0 };
            let a = if alpha {
                if x < 80 || y < 48 {
                    0
                } else if x < 200 {
                    128
                } else {
                    255
                }
            } else {
                255
            };
            data.extend_from_slice(&[band, band.wrapping_add(noise), (x ^ y) as u8, a]);
        }
    }
    RgbaImage::from_raw(width, height, data).unwrap()
}

fn scaled_size(width: u32, height: u32, scale: f64) -> (u32, u32) {
    if !(scale.is_finite() && scale > 1.0) {
        return (width, height);
    }
    (
        ((f64::from(width) / scale).round() as u32).max(1),
        ((f64::from(height) / scale).round() as u32).max(1),
    )
}

fn before_scale(image: &RgbaImage, scale: f64) -> RgbaImage {
    let (width, height) = scaled_size(image.width(), image.height(), scale);
    if (width, height) == image.dimensions() {
        return image.clone();
    }
    image::imageops::resize(image, width, height, image::imageops::FilterType::Lanczos3)
}

fn after_scale(image: &RgbaImage, scale: f64) -> RgbaImage {
    let (width, height) = scaled_size(image.width(), image.height(), scale);
    if (width, height) == image.dimensions() {
        return image.clone();
    }
    let raw = thumbnail::resize_lanczos3(image.as_raw(), image.dimensions(), (width, height));
    RgbaImage::from_raw(width, height, raw).unwrap()
}

fn before_border(image: &RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    let mut out = RgbaImage::from_pixel(width + 2, height + 2, Rgba([0, 0, 0, 38]));
    image::imageops::replace(&mut out, image, 1, 1);
    out
}

fn after_border(image: &RgbaImage) -> RgbaImage {
    const BORDER: [u8; 4] = [0, 0, 0, 38];
    let (width, height) = image.dimensions();
    let out_width = width + 2;
    let out_height = height + 2;
    let stride = out_width as usize * 4;
    let mut raw = vec![0u8; stride * out_height as usize];
    let last_row = (out_height as usize - 1) * stride;
    for x in 0..out_width as usize {
        raw[x * 4..x * 4 + 4].copy_from_slice(&BORDER);
        raw[last_row + x * 4..last_row + x * 4 + 4].copy_from_slice(&BORDER);
    }
    let source_stride = width as usize * 4;
    let last_column = (out_width as usize - 1) * 4;
    for y in 1..out_height as usize - 1 {
        let row = y * stride;
        raw[row..row + 4].copy_from_slice(&BORDER);
        raw[row + last_column..row + last_column + 4].copy_from_slice(&BORDER);
        if source_stride > 0 {
            let source = (y - 1) * source_stride;
            raw[row + 4..row + 4 + source_stride]
                .copy_from_slice(&image.as_raw()[source..source + source_stride]);
        }
    }
    RgbaImage::from_raw(out_width, out_height, raw).unwrap()
}

fn before_rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = vec![0u8; rgba.len() / 4 * 3];
    for (src, dst) in rgba.chunks_exact(4).zip(rgb.chunks_exact_mut(3)) {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
    }
    rgb
}

fn before_flatten(rgba: &[u8]) -> Vec<u8> {
    let mut dst = vec![0u8; rgba.len() / 4 * 3];
    let mut i = 0;
    for px in rgba.chunks_exact(4) {
        let alpha = px[3];
        let out = &mut dst[i..i + 3];
        if alpha == 255 {
            out[0] = px[0];
            out[1] = px[1];
            out[2] = px[2];
        } else if alpha == 0 {
            out[0] = 255;
            out[1] = 255;
            out[2] = 255;
        } else {
            let a = u32::from(alpha);
            let inv = 255 - a;
            out[0] = ((u32::from(px[0]) * a + 255 * inv + 127) / 255) as u8;
            out[1] = ((u32::from(px[1]) * a + 255 * inv + 127) / 255) as u8;
            out[2] = ((u32::from(px[2]) * a + 255 * inv + 127) / 255) as u8;
        }
        i += 3;
    }
    dst
}

fn before_clipboard_png(image: &RgbaImage, meta: &ImageMeta) -> Vec<u8> {
    let raw = image.as_raw();
    let (width, height) = image.dimensions();
    let mut bytes = Vec::new();
    if screenshot::is_opaque(raw) {
        let rgb = before_rgba_to_rgb(raw);
        if u64::from(width) * u64::from(height) > 8_000_000 {
            png::write_fast(
                &mut bytes,
                &rgb,
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        } else {
            png::write(
                &mut bytes,
                &rgb,
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        }
    } else if u64::from(width) * u64::from(height) > 8_000_000 {
        png::write_fast(
            &mut bytes,
            raw,
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    } else {
        png::write(
            &mut bytes,
            raw,
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
    image_meta::tag_png(bytes, meta)
}

fn after_clipboard_png(image: &RgbaImage, meta: &ImageMeta) -> Vec<u8> {
    let chunks = image_meta::png_chunks(meta);
    let mut bytes = Vec::with_capacity(image.as_raw().len() / 8 + chunks.len() + 1024);
    if chunks.is_empty() {
        png::write_capture(
            &mut bytes,
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    } else {
        let mut writer = image_meta::PngChunkWriter::new(&mut bytes, chunks);
        png::write_capture(
            &mut writer,
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
    bytes
}

fn before_jpeg(image: &RgbaImage, quality: u8, meta: &ImageMeta) -> Vec<u8> {
    let rgb = before_flatten(image.as_raw());
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode(
            &rgb,
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    image_meta::tag_jpeg(jpeg, meta)
}

fn after_jpeg(image: &RgbaImage, quality: u8, meta: &ImageMeta) -> Vec<u8> {
    let jpeg =
        codec::encode_jpeg_rgba_over_white(image.as_raw(), image.width(), image.height(), quality)
            .unwrap();
    image_meta::tag_jpeg(jpeg, meta)
}

fn before_webp(image: &RgbaImage, meta: &ImageMeta) -> Vec<u8> {
    let (width, height) = image.dimensions();
    let mut bytes = Vec::new();
    let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
    if screenshot::is_opaque(image.as_raw()) {
        let rgb = before_rgba_to_rgb(image.as_raw());
        image::ImageEncoder::write_image(
            encoder,
            &rgb,
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    } else {
        image::ImageEncoder::write_image(
            encoder,
            image.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
    image_meta::tag_webp(bytes, meta)
}

fn after_webp(image: &RgbaImage, meta: &ImageMeta) -> Vec<u8> {
    let bytes = codec::encode_webp_lossless_rgba(
        image.as_raw(),
        image.width(),
        image.height(),
        screenshot::is_opaque(image.as_raw()),
    )
    .unwrap();
    image_meta::tag_webp(bytes, meta)
}

fn bytes_info(bytes: &[u8]) -> (u64, String) {
    (bytes.len() as u64, hex(&codec::md5(bytes)))
}

fn pixels_info(image: &RgbaImage) -> (u64, String) {
    (
        image.as_raw().len() as u64,
        hex(&codec::md5(image.as_raw())),
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pair<T>(
    label: &str,
    size: &str,
    variant: &str,
    samples: usize,
    before: impl Fn() -> T,
    after: impl Fn() -> T,
    inspect: impl Fn(&T) -> (u64, String),
) {
    let b = measure(
        &format!("before_{label}"),
        size,
        variant,
        samples,
        1,
        &before,
        &inspect,
    );
    let a = measure(
        &format!("after_{label}"),
        size,
        variant,
        samples,
        1,
        &after,
        &inspect,
    );
    assert_same(label, &b, &a);
}

fn main() {
    println!(
        "RESULT,operation,size,variant,wall_ms,cpu_ms,alloc_bytes,alloc_calls,out_bytes,out_md5"
    );
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fixtures: Vec<(&str, u32, u32)> = if let Some(pos) = args.iter().position(|a| a == "--size")
    {
        match args[pos + 1].as_str() {
            "4k" => vec![("4k", 3840, 2160)],
            "5k" => vec![("5k", 5120, 2880)],
            other => panic!("unknown size {other}"),
        }
    } else {
        vec![("4k", 3840, 2160), ("5k", 5120, 2880)]
    };
    let meta_tagged = ImageMeta {
        dpi: Some(144.),
        colour: Colour::Srgb,
    };
    for (size, width, height) in fixtures {
        for alpha in [false, true] {
            let variant = if alpha { "transparent" } else { "opaque" };
            let image = screen_like(width, height, alpha);
            let raw = image.as_raw().as_slice();

            pair(
                "rgba_to_rgb",
                size,
                variant,
                9,
                || before_rgba_to_rgb(black_box(raw)),
                || codec::rgba_to_rgb(black_box(raw)),
                |v| bytes_info(v),
            );
            pair(
                "flatten_over_white",
                size,
                variant,
                9,
                || before_flatten(black_box(raw)),
                || codec::flatten_rgba_to_rgb_over_white(black_box(raw)),
                |v| bytes_info(v),
            );
            pair(
                "scale_to_1x_lanczos3",
                size,
                variant,
                3,
                || before_scale(black_box(&image), 2.0),
                || after_scale(black_box(&image), 2.0),
                pixels_info,
            );
            pair(
                "add_border",
                size,
                variant,
                5,
                || before_border(black_box(&image)),
                || after_border(black_box(&image)),
                pixels_info,
            );
            pair(
                "encode_png",
                size,
                variant,
                4,
                || before_clipboard_png(black_box(&image), &ImageMeta::default()),
                || after_clipboard_png(black_box(&image), &ImageMeta::default()),
                |v| bytes_info(v),
            );
            pair(
                "clipboard_png_tagged",
                size,
                variant,
                4,
                || before_clipboard_png(black_box(&image), &meta_tagged),
                || after_clipboard_png(black_box(&image), &meta_tagged),
                |v| bytes_info(v),
            );
            pair(
                "encode_jpeg_q90",
                size,
                variant,
                3,
                || before_jpeg(black_box(&image), 90, &ImageMeta::default()),
                || after_jpeg(black_box(&image), 90, &ImageMeta::default()),
                |v| bytes_info(v),
            );
            pair(
                "encode_webp_lossless",
                size,
                variant,
                3,
                || before_webp(black_box(&image), &ImageMeta::default()),
                || after_webp(black_box(&image), &ImageMeta::default()),
                |v| bytes_info(v),
            );
            pair(
                "end_to_end_png",
                size,
                variant,
                2,
                || {
                    let scaled = before_scale(&image, 2.0);
                    let bordered = before_border(&scaled);
                    before_clipboard_png(&bordered, &meta_tagged)
                },
                || {
                    let scaled = after_scale(&image, 2.0);
                    let bordered = after_border(&scaled);
                    after_clipboard_png(&bordered, &meta_tagged)
                },
                |v| bytes_info(v),
            );
        }
    }
}
