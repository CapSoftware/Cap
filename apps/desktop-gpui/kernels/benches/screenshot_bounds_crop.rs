use cap_gpui_kernels::screenshot as candidate;
use image::{Rgba, RgbaImage};
use std::{hint::black_box, time::Instant};

const DIFF_THRESHOLD: u8 = 24;

fn make_padded_window(
    w: u32,
    h: u32,
    left: u32,
    top: u32,
    right_margin: u32,
    bottom_margin: u32,
) -> RgbaImage {
    let bg = Rgba([24, 28, 36, 255]);
    let mut img = RgbaImage::from_pixel(w, h, bg);
    for y in top..(h - bottom_margin) {
        for x in left..(w - right_margin) {
            img.put_pixel(x, y, Rgba([((x + y) & 0xff) as u8, 180, 210, 255]));
        }
    }
    img
}

fn main() {
    let bg = [24u8, 28, 36, 255];
    let s1080 = make_padded_window(1920, 1080, 120, 80, 320, 160);
    let s4k = make_padded_window(3840, 2160, 240, 160, 640, 320);
    let s4k_modal = make_padded_window(3840, 2160, 1520, 880, 1520, 880);
    let s4k_uniform = RgbaImage::from_pixel(3840, 2160, Rgba(bg));

    println!("workload,sample,before_ns,after_ns");

    for (name, img) in [
        ("content_bounds-1080p-padded", &s1080),
        ("content_bounds-4k-padded", &s4k),
        ("content_bounds-4k-modal", &s4k_modal),
        ("content_bounds-4k-uniform", &s4k_uniform),
    ] {
        let before = baseline::content_bounds(img, Rgba(bg));
        let after = candidate::content_bounds(img.as_raw(), img.dimensions(), bg, DIFF_THRESHOLD);
        assert_eq!(before, after, "{name}");

        for sample in 0..25 {
            let run_before = || {
                let start = Instant::now();
                black_box(baseline::content_bounds(
                    black_box(img),
                    black_box(Rgba(bg)),
                ));
                start.elapsed().as_nanos()
            };
            let run_after = || {
                let start = Instant::now();
                black_box(candidate::content_bounds(
                    black_box(img.as_raw()),
                    black_box(img.dimensions()),
                    black_box(bg),
                    black_box(DIFF_THRESHOLD),
                ));
                start.elapsed().as_nanos()
            };
            let (old, new) = if sample % 2 == 0 {
                let old = run_before();
                (old, run_after())
            } else {
                let new = run_after();
                (run_before(), new)
            };
            if sample >= 5 {
                println!("{name},{},{old},{new}", sample - 5);
            }
        }
    }

    for (name, img, rect, fill) in [
        (
            "crop_or_expand-1080p-crop",
            &s1080,
            (120, 80, 1480, 840),
            bg,
        ),
        ("crop_or_expand-4k-crop", &s4k, (200, 150, 3000, 1800), bg),
        (
            "crop_or_expand-4k-inset-opaque",
            &s4k,
            (-80, -80, 4000, 2320),
            bg,
        ),
        (
            "crop_or_expand-4k-inset-transparent",
            &s4k,
            (-80, -80, 4000, 2320),
            [0, 0, 0, 0],
        ),
    ] {
        let before = baseline::crop_or_expand(img, rect, Rgba(fill));
        let (aw, ah, abuf) = candidate::crop_or_expand(img.as_raw(), img.dimensions(), rect, fill);
        assert_eq!(before.dimensions(), (aw, ah), "{name} dims");
        assert_eq!(before.as_raw(), &abuf, "{name} pixels");

        for sample in 0..25 {
            let run_before = || {
                let start = Instant::now();
                black_box(baseline::crop_or_expand(
                    black_box(img),
                    black_box(rect),
                    black_box(Rgba(fill)),
                ));
                start.elapsed().as_nanos()
            };
            let run_after = || {
                let start = Instant::now();
                black_box(candidate::crop_or_expand(
                    black_box(img.as_raw()),
                    black_box(img.dimensions()),
                    black_box(rect),
                    black_box(fill),
                ));
                start.elapsed().as_nanos()
            };
            let (old, new) = if sample % 2 == 0 {
                let old = run_before();
                (old, run_after())
            } else {
                let new = run_after();
                (run_before(), new)
            };
            if sample >= 5 {
                println!("{name},{},{old},{new}", sample - 5);
            }
        }
    }
}

// Preserved from 6dda0f6 (main) so both paths use the same build and inputs.
mod baseline {
    use image::{Rgba, RgbaImage, imageops};

    fn differs(a: &Rgba<u8>, b: &Rgba<u8>) -> bool {
        a.0.iter().zip(b.0.iter()).any(|(x, y)| x.abs_diff(*y) > 24)
    }

    pub fn crop_or_expand(
        image: &RgbaImage,
        (x, y, width, height): (i64, i64, u32, u32),
        fill: Rgba<u8>,
    ) -> RgbaImage {
        let mut out = RgbaImage::from_pixel(width.max(1), height.max(1), fill);
        imageops::replace(&mut out, image, -x, -y);
        out
    }

    pub fn content_bounds(image: &RgbaImage, background: Rgba<u8>) -> Option<(u32, u32, u32, u32)> {
        let (w, h) = image.dimensions();
        let (mut left, mut top, mut right, mut bottom) = (w, h, 0u32, 0u32);
        for (x, y, pixel) in image.enumerate_pixels() {
            if differs(pixel, &background) {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
        (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
    }
}
