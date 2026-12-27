// Stand-ins for the layer filters in composite-video-frame.wgsl, for the
// pipeline exports draw with when none applies. Each section replaces the
// region with the same name there and returns what that code returns when
// its filter has nothing to do: the plain sample, no shrink ring, no detail.
// Without the filters' code the pipeline compiles in about half the time,
// which on a software renderer is a noticeable part of a short export.

// stand-in: sample_texture
fn sample_texture(uv: vec2<f32>, crop_bounds_uv: vec4<f32>) -> vec4<f32> {
    return sample_frame(uv, crop_bounds_uv);
}

// stand-in: shrink_ring_and_detail
struct ShrinkRing {
    enabled: bool,
    near: vec2<f32>,
    far: vec2<f32>,
    center_weight: f32,
};

fn shrink_ring(crop_bounds_uv: vec4<f32>) -> ShrinkRing {
    return ShrinkRing(false, vec2<f32>(0.0), vec2<f32>(0.0), 0.0);
}

fn sample_layer(uv: vec2<f32>, crop_bounds_uv: vec4<f32>, ring: ShrinkRing) -> vec4<f32> {
    return sample_frame(uv, crop_bounds_uv);
}

fn detail_amount(crop_bounds_uv: vec4<f32>) -> f32 {
    return 0.0;
}

fn sample_detail(
    uv: vec2<f32>,
    crop_bounds_uv: vec4<f32>,
    ring: ShrinkRing,
    amount: f32,
) -> vec4<f32> {
    return sample_frame(uv, crop_bounds_uv);
}

const DETAIL_SETTLE_MAX_SMEAR_PX: f32 = 2.0;

fn sample_still_layer(
    sample_target_uv: vec2<f32>,
    crop_bounds_uv: vec4<f32>,
    shrink: ShrinkRing,
    detail: f32,
    shape_coverage: f32,
) -> vec4<f32> {
    var base_color = sample_frame(sample_target_uv, crop_bounds_uv);
    base_color.a = base_color.a * shape_coverage * uniforms.opacity;
    return base_color;
}

fn settle_into_detail(smeared: vec4<f32>, detail: vec3<f32>, smear_uv: vec2<f32>) -> vec4<f32> {
    return smeared;
}

// stand-in: path_kernel
fn path_kernel_on(blur_active: bool) -> bool {
    return false;
}

fn path_shadow(
    p: vec2<f32>,
    center: vec2<f32>,
    size: vec2<f32>,
    shadow_size: f32,
    shadow_blur: f32,
    shadow_opacity: f32,
    target_uv: vec2<f32>,
    blur_mode: f32,
    still: vec4<f32>,
) -> vec4<f32> {
    return still;
}

fn motion_tap_count(zoom: bool, path_kernel: bool) -> i32 {
    return select(MAX_MOTION_TAPS, 13, zoom);
}
