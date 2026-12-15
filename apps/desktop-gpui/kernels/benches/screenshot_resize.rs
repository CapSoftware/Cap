use image::{DynamicImage, GenericImageView as _, RgbImage, Rgba, RgbaImage};
use std::{hint::black_box, time::Instant};

const WARMUP: usize = 3;
const SAMPLES: usize = 21;

fn rgba(width: u32, height: u32, translucent: bool) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        Rgba([
            (x * 17 + y * 3) as u8,
            (x * 5 + y * 11) as u8,
            (x.wrapping_mul(3) ^ y.wrapping_mul(7)) as u8,
            if translucent {
                (x.wrapping_add(y * 13) & 0xff) as u8
            } else {
                255
            },
        ])
    })
}

fn time_once(f: impl FnOnce()) -> u128 {
    let start = Instant::now();
    f();
    start.elapsed().as_nanos()
}

fn report(
    name: &str,
    width: u32,
    height: u32,
    mut before: impl FnMut() -> u128,
    mut after: impl FnMut() -> u128,
) {
    for _ in 0..WARMUP {
        black_box(before());
        black_box(after());
    }
    for sample in 0..SAMPLES {
        let (before_ns, after_ns) = if sample % 2 == 0 {
            (before(), after())
        } else {
            let after_ns = after();
            (before(), after_ns)
        };
        println!("{name},{width},{height},{sample},{before_ns},{after_ns}");
    }
}

fn main() {
    println!("workload,width,height,sample,before_ns,after_ns");

    let lanczos = rgba(5120, 2880, false);
    let lanczos_baseline =
        image::imageops::resize(&lanczos, 2560, 1440, image::imageops::FilterType::Lanczos3)
            .into_raw();
    let lanczos_candidate = cap_gpui_kernels::thumbnail::resize_lanczos3(
        lanczos.as_raw(),
        lanczos.dimensions(),
        (2560, 1440),
    );
    assert_eq!(lanczos_baseline, lanczos_candidate);
    report(
        "lanczos3-5k-to-1440p",
        5120,
        2880,
        || {
            time_once(|| {
                black_box(image::imageops::resize(
                    black_box(&lanczos),
                    2560,
                    1440,
                    image::imageops::FilterType::Lanczos3,
                ));
            })
        },
        || {
            time_once(|| {
                black_box(cap_gpui_kernels::thumbnail::resize_lanczos3(
                    black_box(lanczos.as_raw()),
                    black_box(lanczos.dimensions()),
                    (2560, 1440),
                ));
            })
        },
    );

    let triangle_source = rgba(8192, 4096, false);
    let triangle_baseline = image::imageops::resize(
        &triangle_source,
        4096,
        2048,
        image::imageops::FilterType::Triangle,
    )
    .into_raw();
    let triangle_candidate = cap_gpui_kernels::screenshot::resize_triangle(
        triangle_source.as_raw(),
        triangle_source.dimensions(),
        (4096, 2048),
    );
    assert_eq!(triangle_baseline, triangle_candidate);
    report(
        "triangle-8k-to-4k",
        8192,
        4096,
        || {
            time_once(|| {
                black_box(image::imageops::resize(
                    black_box(&triangle_source),
                    4096,
                    2048,
                    image::imageops::FilterType::Triangle,
                ));
            })
        },
        || {
            time_once(|| {
                black_box(cap_gpui_kernels::screenshot::resize_triangle(
                    black_box(triangle_source.as_raw()),
                    black_box(triangle_source.dimensions()),
                    (4096, 2048),
                ));
            })
        },
    );

    let card_source = DynamicImage::ImageRgba8(rgba(5120, 2880, false));
    let (card_x, card_y, card_w, card_h) = (192u32, 0u32, 4736u32, 2880u32);
    let card_baseline = image::imageops::resize(
        &*card_source.view(card_x, card_y, card_w, card_h),
        296,
        180,
        image::imageops::FilterType::Triangle,
    )
    .into_raw();
    let card_candidate = cap_gpui_kernels::screenshot::resize_triangle_region(
        card_source.as_bytes(),
        card_source.dimensions(),
        4,
        (card_x, card_y, card_w, card_h),
        (296, 180),
    );
    assert_eq!(card_baseline, card_candidate);
    report(
        "card-tile-subview",
        5120,
        2880,
        || {
            time_once(|| {
                black_box(image::imageops::resize(
                    &*card_source.view(card_x, card_y, card_w, card_h),
                    296,
                    180,
                    image::imageops::FilterType::Triangle,
                ));
            })
        },
        || {
            time_once(|| {
                black_box(cap_gpui_kernels::screenshot::resize_triangle_region(
                    black_box(card_source.as_bytes()),
                    black_box(card_source.dimensions()),
                    4,
                    (card_x, card_y, card_w, card_h),
                    (296, 180),
                ));
            })
        },
    );

    let card_rgb_source = DynamicImage::ImageRgb8(RgbImage::from_fn(5120, 2880, |x, y| {
        image::Rgb([
            (x * 17 + y * 3) as u8,
            (x * 5 + y * 11) as u8,
            (x.wrapping_mul(3) ^ y.wrapping_mul(7)) as u8,
        ])
    }));
    let (actual_x, actual_y, actual_w, actual_h) = (511u32, 0u32, 4098u32, 2880u32);
    let card_rgb_baseline = image::imageops::resize(
        &*card_rgb_source.view(actual_x, actual_y, actual_w, actual_h),
        370,
        260,
        image::imageops::FilterType::Triangle,
    )
    .into_raw();
    let card_rgb_candidate = cap_gpui_kernels::screenshot::resize_triangle_region(
        card_rgb_source.as_bytes(),
        card_rgb_source.dimensions(),
        3,
        (actual_x, actual_y, actual_w, actual_h),
        (370, 260),
    );
    assert_eq!(card_rgb_baseline, card_rgb_candidate);
    report(
        "card-tile-subview-rgb-370x260",
        5120,
        2880,
        || {
            time_once(|| {
                black_box(image::imageops::resize(
                    &*card_rgb_source.view(actual_x, actual_y, actual_w, actual_h),
                    370,
                    260,
                    image::imageops::FilterType::Triangle,
                ));
            })
        },
        || {
            time_once(|| {
                black_box(cap_gpui_kernels::screenshot::resize_triangle_region(
                    black_box(card_rgb_source.as_bytes()),
                    black_box(card_rgb_source.dimensions()),
                    3,
                    (actual_x, actual_y, actual_w, actual_h),
                    (370, 260),
                ));
            })
        },
    );

    for (name, translucent) in [("overlay-opaque", false), ("overlay-translucent", true)] {
        let top = rgba(2560, 1440, translucent);
        let bottom = rgba(3840, 2160, false);
        let mut before = bottom.clone();
        let mut after = bottom.clone();
        image::imageops::overlay(&mut before, &top, 640, 360);
        let after_dims = after.dimensions();
        cap_gpui_kernels::screenshot::blit_over_offset(
            after.as_mut(),
            after_dims,
            top.as_raw(),
            top.dimensions(),
            (640, 360),
        );
        let max_delta = before
            .as_raw()
            .iter()
            .zip(after.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(max_delta <= 1, "{name} max delta {max_delta}");
        report(
            name,
            2560,
            1440,
            || {
                before.copy_from_slice(bottom.as_raw());
                time_once(|| {
                    image::imageops::overlay(&mut before, black_box(&top), 640, 360);
                    black_box(&before);
                })
            },
            || {
                after.copy_from_slice(bottom.as_raw());
                time_once(|| {
                    let after_dims = after.dimensions();
                    cap_gpui_kernels::screenshot::blit_over_offset(
                        after.as_mut(),
                        after_dims,
                        black_box(top.as_raw()),
                        black_box(top.dimensions()),
                        (640, 360),
                    );
                    black_box(&after);
                })
            },
        );
    }
}
