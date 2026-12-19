struct Uniforms {
    sigma: f32,
    scale: u32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var t_background: texture_2d<f32>;
@group(0) @binding(2) var s_background: sampler;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) tex_coords: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) in_vertex_index: u32) -> VertexOutput {
    var out: VertexOutput;
    let x = f32(i32(in_vertex_index & 1u) * 4 - 1);
    let y = f32(i32(in_vertex_index & 2u) * 2 - 1);
    out.tex_coords = vec2<f32>(x * 0.5 + 0.5, 1.0 - (y * 0.5 + 0.5));
    out.clip_position = vec4<f32>(x, y, 0.0, 1.0);
    return out;
}

fn sample_at(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(t_background, s_background, uv, 0.0);
}

@fragment
fn fs_reduce(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // Keep one clamped texel outside the image so wide blurs repeat the original edge color.
    let size = vec2<f32>(textureDimensions(t_background));
    let uv = (position.xy - 1.0) / ceil(size / f32(u.scale));
    let offset = vec2<f32>(f32(u.scale) * 0.25) / size;
    let diagonal = offset * vec2<f32>(1.0, -1.0);
    return (sample_at(uv + offset) + sample_at(uv - offset)
          + sample_at(uv + diagonal) + sample_at(uv - diagonal)) * 0.25;
}

@fragment
fn fs_upsample(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(t_background));
    return sample_at((uv * (size - 2.0) + 1.0) / size);
}

fn blur(tex_coords: vec2<f32>, axis: vec2<f32>) -> vec4<f32> {
    let sigma = u.sigma;
    let radius = sigma * 3.0;
    let taps = min(24.0, ceil(radius));
    let spacing = radius / taps;
    let step = axis * (vec2<f32>(spacing) / vec2<f32>(textureDimensions(t_background)));

    var color = sample_at(tex_coords);
    var total_weight = 1.0;
    let inv_sigma2 = 1.0 / (2.0 * sigma * sigma);
    let n = i32(taps);

    for (var i = 1; i <= n; i++) {
        let dist = f32(i) * spacing;
        let weight = exp(-dist * dist * inv_sigma2);
        let offset = step * f32(i);
        color += sample_at(tex_coords + offset) * weight;
        color += sample_at(tex_coords - offset) * weight;
        total_weight += 2.0 * weight;
    }

    return color / total_weight;
}

@fragment
fn fs_horizontal(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return blur(uv, vec2<f32>(1.0, 0.0));
}

@fragment
fn fs_vertical(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return blur(uv, vec2<f32>(0.0, 1.0));
}
