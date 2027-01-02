use cap_gpui_kernels::texture::{
    Filter, Overlay, SCENE_ANGLE, SCENE_STOPS, apply_filter, composite_overlay,
    fractal_noise_octaves, gradient_color, gradient_position, preset_preview_bgra, vignette_alpha,
};

#[test]
fn every_preset_matches_every_reference_pixel() {
    for preset in PRESETS {
        for (width, height) in [(0, 0), (1, 13), (13, 1), (21, 9), (216, 122), (432, 244)] {
            assert_eq!(
                reference_preview(preset, width, height),
                render_preview(preset, width, height),
                "{} {width}x{height}",
                preset.name
            );
        }
    }
}

#[test]
fn preview_geometry_matches_for_arbitrary_angles_and_dimensions() {
    for angle in [
        -407., -90., 0., 22.5, 90., 135., 180., 270., 360., 1_000_000.,
    ] {
        for vignette in [-0.2, 0., 0.00049, 0.01, 1.5] {
            for (width, height) in [(0, 7), (7, 0), (1, 1), (3, 19), (31, 2), (37, 23)] {
                let preset = Preset {
                    name: "geometry",
                    filters: &[Filter::Contrast(1.35), Filter::HueRotate(-17.)],
                    overlay: Some(Overlay {
                        angle,
                        from: [0.9, 0.1, 0.8, 0.2],
                        to: [0.1, 0.8, 0.3, 0.7],
                    }),
                    vignette,
                    grain: 0.35,
                };
                assert_eq!(
                    reference_preview(&preset, width, height),
                    render_preview(&preset, width, height),
                    "angle={angle} vignette={vignette} {width}x{height}"
                );
            }
        }
    }
}

#[test]
fn public_filters_keep_the_original_float_results() {
    let values = [-0.5, 0., 1. / 255., 0.25, 0.5, 1., 1.5];
    for amount in [-180., -2., 0., 0.25, 0.5, 1., 1.5, 2., 360.] {
        for filter in [
            Filter::Brightness(amount),
            Filter::Contrast(amount),
            Filter::Saturate(amount),
            Filter::Grayscale(amount),
            Filter::Sepia(amount),
            Filter::HueRotate(amount),
        ] {
            for r in values {
                for g in values {
                    for b in values {
                        let color = [r, g, b];
                        assert_eq!(
                            reference_filter(color, filter).map(f32::to_bits),
                            apply_filter(color, filter).map(f32::to_bits),
                            "{filter:?} {color:?}",
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn extreme_filter_chains_keep_clamping_after_each_filter() {
    for filters in [
        vec![Filter::Brightness(10.), Filter::Brightness(0.1)],
        vec![
            Filter::Contrast(8.),
            Filter::Sepia(1.),
            Filter::Brightness(0.2),
        ],
        vec![
            Filter::Saturate(4.),
            Filter::Grayscale(0.5),
            Filter::HueRotate(147.),
        ],
        vec![Filter::Brightness(-1.), Filter::Contrast(-2.)],
    ] {
        for vignette in [0., 0.01, 1.] {
            for grain in [0., 0.8] {
                let preset = Preset {
                    name: "extreme",
                    filters: &filters,
                    overlay: Some(Overlay {
                        angle: -47.,
                        from: [0.9, 0.1, 0.8, 0.2],
                        to: [0.1, 0.8, 0.3, 0.7],
                    }),
                    vignette,
                    grain,
                };
                assert_eq!(
                    reference_preview(&preset, 39, 17),
                    render_preview(&preset, 39, 17)
                );
            }
        }
    }
}

struct Preset<'a> {
    name: &'static str,
    filters: &'a [Filter],
    overlay: Option<Overlay>,
    vignette: f32,
    grain: f32,
}

const fn overlay(
    angle: f32,
    from: [u8; 3],
    from_alpha: f32,
    to: [u8; 3],
    to_alpha: f32,
) -> Option<Overlay> {
    Some(Overlay {
        angle,
        from: [
            from[0] as f32 / 255.,
            from[1] as f32 / 255.,
            from[2] as f32 / 255.,
            from_alpha,
        ],
        to: [
            to[0] as f32 / 255.,
            to[1] as f32 / 255.,
            to[2] as f32 / 255.,
            to_alpha,
        ],
    })
}

const PRESETS: &[Preset<'static>] = &[
    Preset {
        name: "none",
        filters: &[],
        overlay: None,
        vignette: 0.,
        grain: 0.,
    },
    Preset {
        name: "cinematic",
        filters: &[Filter::Contrast(1.12), Filter::Saturate(1.12)],
        overlay: overlay(135., [13, 148, 136], 0.45, [251, 146, 60], 0.4),
        vignette: 0.18,
        grain: 0.12,
    },
    Preset {
        name: "noir",
        filters: &[
            Filter::Grayscale(1.),
            Filter::Contrast(1.35),
            Filter::Brightness(1.03),
        ],
        overlay: None,
        vignette: 0.32,
        grain: 0.35,
    },
    Preset {
        name: "vintage",
        filters: &[
            Filter::Sepia(0.5),
            Filter::Contrast(0.92),
            Filter::Saturate(0.8),
            Filter::Brightness(1.05),
        ],
        overlay: None,
        vignette: 0.14,
        grain: 0.28,
    },
    Preset {
        name: "frost",
        filters: &[
            Filter::Saturate(0.88),
            Filter::Contrast(1.06),
            Filter::HueRotate(-10.),
        ],
        overlay: overlay(180., [125, 211, 252], 0.5, [59, 130, 246], 0.3),
        vignette: 0.,
        grain: 0.,
    },
    Preset {
        name: "golden",
        filters: &[
            Filter::Sepia(0.3),
            Filter::Saturate(1.2),
            Filter::Contrast(1.05),
            Filter::Brightness(1.06),
        ],
        overlay: overlay(180., [253, 186, 116], 0.4, [251, 113, 36], 0.25),
        vignette: 0.1,
        grain: 0.,
    },
    Preset {
        name: "midnight",
        filters: &[
            Filter::Brightness(0.85),
            Filter::Contrast(1.16),
            Filter::Saturate(0.75),
        ],
        overlay: overlay(180., [15, 23, 42], 0.5, [19, 78, 74], 0.45),
        vignette: 0.28,
        grain: 0.18,
    },
    Preset {
        name: "vivid",
        filters: &[Filter::Saturate(1.45), Filter::Contrast(1.14)],
        overlay: None,
        vignette: 0.,
        grain: 0.,
    },
    Preset {
        name: "dreamy",
        filters: &[
            Filter::Brightness(1.1),
            Filter::Contrast(0.85),
            Filter::Saturate(0.95),
        ],
        overlay: overlay(180., [251, 207, 232], 0.45, [196, 181, 253], 0.35),
        vignette: 0.,
        grain: 0.1,
    },
];

fn reference_preview(preset: &Preset<'_>, width: u32, height: u32) -> image::RgbaImage {
    let (w, h) = (width.max(1), height.max(1));
    let (wf, hf) = (w as f32, h as f32);
    let mut rgba = image::RgbaImage::new(w, h);
    let grain_opacity = (preset.grain * 1.2).min(1.);

    for (x, y, pixel) in rgba.enumerate_pixels_mut() {
        let (xf, yf) = (x as f32 + 0.5, y as f32 + 0.5);
        let scene = gradient_color(gradient_position(xf, yf, wf, hf, SCENE_ANGLE), &SCENE_STOPS);
        let mut color = preset.filters.iter().copied().fold(scene, reference_filter);

        if let Some(overlay) = preset.overlay {
            let position = gradient_position(xf, yf, wf, hf, overlay.angle);
            let source = [
                overlay.from[0] + position * (overlay.to[0] - overlay.from[0]),
                overlay.from[1] + position * (overlay.to[1] - overlay.from[1]),
                overlay.from[2] + position * (overlay.to[2] - overlay.from[2]),
                overlay.from[3] + position * (overlay.to[3] - overlay.from[3]),
            ];
            color = composite_overlay(color, source);
        }

        let shade = 1. - vignette_alpha(xf, yf, wf, hf, preset.vignette);
        color = [color[0] * shade, color[1] * shade, color[2] * shade];

        if grain_opacity > 0. {
            let level = fractal_noise_octaves(xf * 0.9 / 2., yf * 0.9 / 2., 11, 2).clamp(0., 1.);
            color = composite_overlay(color, [level, level, level, grain_opacity]);
        }

        let byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        *pixel = image::Rgba([byte(color[2]), byte(color[1]), byte(color[0]), 255]);
    }

    rgba
}

fn render_preview(preset: &Preset<'_>, width: u32, height: u32) -> image::RgbaImage {
    preset_preview_bgra(
        preset.filters,
        preset.overlay,
        preset.vignette,
        preset.grain,
        width,
        height,
    )
}

fn reference_filter(color: [f32; 3], filter: Filter) -> [f32; 3] {
    let clamp = |value: f32| value.clamp(0., 1.);
    let [r, g, b] = color;
    let out = match filter {
        Filter::Brightness(amount) => [r * amount, g * amount, b * amount],
        Filter::Contrast(amount) => [
            (r - 0.5) * amount + 0.5,
            (g - 0.5) * amount + 0.5,
            (b - 0.5) * amount + 0.5,
        ],
        Filter::Saturate(amount) | Filter::Grayscale(amount) => {
            let amount = if matches!(filter, Filter::Grayscale(_)) {
                1. - amount
            } else {
                amount
            };
            [
                (0.213 + 0.787 * amount) * r
                    + (0.715 - 0.715 * amount) * g
                    + (0.072 - 0.072 * amount) * b,
                (0.213 - 0.213 * amount) * r
                    + (0.715 + 0.285 * amount) * g
                    + (0.072 - 0.072 * amount) * b,
                (0.213 - 0.213 * amount) * r
                    + (0.715 - 0.715 * amount) * g
                    + (0.072 + 0.928 * amount) * b,
            ]
        }
        Filter::Sepia(amount) => {
            let lerp = |identity: f32, sepia: f32| identity + amount * (sepia - identity);
            [
                lerp(1., 0.393) * r + lerp(0., 0.769) * g + lerp(0., 0.189) * b,
                lerp(0., 0.349) * r + lerp(1., 0.686) * g + lerp(0., 0.168) * b,
                lerp(0., 0.272) * r + lerp(0., 0.534) * g + lerp(1., 0.131) * b,
            ]
        }
        Filter::HueRotate(degrees) => {
            let radians = degrees.to_radians();
            let (sin, cos) = (radians.sin(), radians.cos());
            [
                (0.213 + cos * 0.787 - sin * 0.213) * r
                    + (0.715 - cos * 0.715 - sin * 0.715) * g
                    + (0.072 - cos * 0.072 + sin * 0.928) * b,
                (0.213 - cos * 0.213 + sin * 0.143) * r
                    + (0.715 + cos * 0.285 + sin * 0.140) * g
                    + (0.072 - cos * 0.072 - sin * 0.283) * b,
                (0.213 - cos * 0.213 - sin * 0.787) * r
                    + (0.715 - cos * 0.715 + sin * 0.715) * g
                    + (0.072 + cos * 0.928 + sin * 0.072) * b,
            ]
        }
    };
    [clamp(out[0]), clamp(out[1]), clamp(out[2])]
}
