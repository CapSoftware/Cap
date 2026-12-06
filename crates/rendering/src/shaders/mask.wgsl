struct Uniforms {
    rect_center: vec2<f32>,
    rect_size: vec2<f32>,
    feather: f32,
    opacity: f32,
    effect_size: f32,
    darkness: f32,
    mode: u32,
    padding0: u32,
    output_size: vec2<f32>,
    padding1: vec2<f32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var source_texture: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;

const MODE_PIXELATE: u32 = 0u;
const MODE_HIGHLIGHT: u32 = 1u;
const MODE_BLUR_HORIZONTAL: u32 = 2u;
const MODE_BLUR_VERTICAL: u32 = 3u;
const MODE_SOLID: u32 = 4u;
const MODE_REDUCE: u32 = 5u;
const MODE_BLUR_COMPOSITE: u32 = 6u;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );

    let pos = positions[vertex_index];
    var out: VertexOutput;
    out.position = vec4<f32>(pos, 0.0, 1.0);
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, 1.0 - (pos.y * 0.5 + 0.5));
    return out;
}

fn rect_mask(uv: vec2<f32>) -> f32 {
    let half_size = uniforms.rect_size * 0.5;
    let delta = abs(uv - uniforms.rect_center) - half_size;
    let outside = max(delta, vec2<f32>(0.0));
    let outside_dist = length(outside);
    let inside_dist = min(max(delta.x, delta.y), 0.0);
    let sdf = outside_dist + inside_dist;
    let edge = max(uniforms.feather, 1e-4);
    return clamp(smoothstep(0.0, edge, -sdf), 0.0, 1.0);
}

fn source_texel() -> vec2<f32> {
    return 1.0 / vec2<f32>(textureDimensions(source_texture));
}

// Four taps a fraction of a source texel out on the diagonals. At 0.75 they
// weigh the 4x4 texels around a half-size texel 1-3-3-1 per axis; at 0.5 they
// enlarge a reduced copy without the creases of a single bilinear tap.
fn diagonal_average(uv: vec2<f32>, texels: f32) -> vec4<f32> {
    let offset = texels * source_texel();
    return 0.25 * (
        textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(-offset.x, -offset.y), 0.0)
            + textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(offset.x, -offset.y), 0.0)
            + textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(-offset.x, offset.y), 0.0)
            + textureSampleLevel(source_texture, source_sampler, uv + offset, 0.0)
    );
}

// The mean of the output-pixel cell `uv` falls in, read from a reduced copy
// whose texels are at most a quarter of the cell.
fn cell_average(uv: vec2<f32>) -> vec4<f32> {
    let cell = max(uniforms.effect_size, 1.0) / uniforms.output_size;
    let origin = floor(uv / cell) * cell;
    var color = vec4<f32>(0.0);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let at = (vec2<f32>(f32(x), f32(y)) + 0.5) * 0.25;
            color += textureSampleLevel(source_texture, source_sampler, origin + at * cell, 0.0);
        }
    }
    return color / 16.0;
}

// `effect_size` is the reach in source texels; the layer picks a reduced copy
// on which the taps sit no more than a texel apart.
fn blur_sample(uv: vec2<f32>, direction: vec2<f32>) -> vec4<f32> {
    let radius = max(uniforms.effect_size, 1.0);
    let sample_step = direction * radius * source_texel() / 12.0;
    var color = vec4<f32>(0.0);
    var weight_sum = 0.0;

    for (var index = -12; index <= 12; index++) {
        let distance = f32(index) / 4.0;
        let weight = exp(-0.5 * distance * distance);
        color += textureSampleLevel(
            source_texture,
            source_sampler,
            uv + f32(index) * sample_step,
            0.0,
        ) * weight;
        weight_sum += weight;
    }

    return color / weight_sum;
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    if uniforms.mode == MODE_REDUCE {
        return diagonal_average(uv, 0.75);
    }

    if uniforms.mode == MODE_BLUR_HORIZONTAL {
        return blur_sample(uv, vec2<f32>(1.0, 0.0));
    }

    if uniforms.mode == MODE_BLUR_VERTICAL {
        return blur_sample(uv, vec2<f32>(0.0, 1.0));
    }

    let mask = rect_mask(uv);

    if uniforms.mode == MODE_HIGHLIGHT {
        let base = textureSample(source_texture, source_sampler, uv);
        let darkness = clamp(uniforms.darkness * uniforms.opacity, 0.0, 1.0);
        let outside = vec4<f32>(base.rgb * (1.0 - darkness), base.a);
        return mix(outside, base, mask);
    }

    if mask <= 0.0 {
        discard;
    }

    if uniforms.mode == MODE_PIXELATE {
        return vec4<f32>(cell_average(uv).rgb, mask);
    }

    if uniforms.mode == MODE_BLUR_COMPOSITE {
        return vec4<f32>(diagonal_average(uv, 0.5).rgb, mask);
    }

    return vec4<f32>(0.0, 0.0, 0.0, mask);
}
