// Limited-range Y'CbCr to RGB: luma 16..235, chroma centred on 128. The
// chroma coefficients are pipeline overrides (YuvMatrix::shader_constants):
// BT.601 by default, BT.709 for sources tagged BT.709.
override RV: f32 = 1.596027;
override GU: f32 = 0.391762;
override GV: f32 = 0.812968;
override BU: f32 = 2.017232;

@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var uv_plane: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let coords = global_id.xy;
    let dims = textureDimensions(output);

    if (coords.x >= dims.x || coords.y >= dims.y) {
        return;
    }

    let y_raw = textureLoad(y_plane, coords, 0).r;

    let uv_coords = coords / 2;
    let uv_dims = textureDimensions(uv_plane);
    let uv_clamped = min(uv_coords, uv_dims - vec2<u32>(1, 1));
    let uv_raw = textureLoad(uv_plane, uv_clamped, 0).rg;

    let y = (y_raw - 16.0 / 255.0) * (255.0 / 219.0);
    let u = uv_raw.r - 128.0 / 255.0;
    let v = uv_raw.g - 128.0 / 255.0;

    let r = y + RV * v;
    let g = y - GU * u - GV * v;
    let b = y + BU * u;

    let color = vec4<f32>(
        clamp(r, 0.0, 1.0),
        clamp(g, 0.0, 1.0),
        clamp(b, 0.0, 1.0),
        1.0
    );

    textureStore(output, coords, color);
}

// Editor preview only. `main` stays 1:1 so export is unchanged. This entry
// writes the drawn size and applies the same 4-tap box (shrink <= 2.2) or
// shrink ring (shrink > 2.2) as composite-video-frame.wgsl, so the composite
// then samples about 1:1 and does not filter the frame a second time.
struct PreviewScale {
    src_size: vec2<f32>,
    dst_size: vec2<f32>,
}

@group(0) @binding(3) var<uniform> preview: PreviewScale;

fn load_rgb(px: vec2<i32>) -> vec3<f32> {
    let src = vec2<i32>(preview.src_size);
    let p = clamp(px, vec2<i32>(0), src - vec2<i32>(1));
    let coords = vec2<u32>(p);
    let y_raw = textureLoad(y_plane, coords, 0).r;
    let uv_max = max(vec2<u32>(preview.src_size) / 2u, vec2<u32>(1u)) - vec2<u32>(1u);
    let uv_raw = textureLoad(uv_plane, min(coords / 2u, uv_max), 0).rg;

    let y = (y_raw - 16.0 / 255.0) * (255.0 / 219.0);
    let u = uv_raw.r - 128.0 / 255.0;
    let v = uv_raw.g - 128.0 / 255.0;

    return clamp(
        vec3<f32>(y + RV * v, y - GU * u - GV * v, y + BU * u),
        vec3<f32>(0.0),
        vec3<f32>(1.0)
    );
}

fn bilinear(p: vec2<f32>) -> vec3<f32> {
    let clamped = clamp(p, vec2<f32>(0.5), preview.src_size - vec2<f32>(1.5));
    let base = floor(clamped);
    let fraction = clamped - base;
    let origin = vec2<i32>(base);
    let top = mix(load_rgb(origin), load_rgb(origin + vec2<i32>(1, 0)), fraction.x);
    let bottom = mix(load_rgb(origin + vec2<i32>(0, 1)), load_rgb(origin + vec2<i32>(1, 1)), fraction.x);
    return mix(top, bottom, fraction.y);
}

@compute @workgroup_size(8, 8)
fn main_scaled(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let coords = global_id.xy;
    let dst = preview.dst_size;
    if (f32(coords.x) >= dst.x || f32(coords.y) >= dst.y) {
        return;
    }

    let scale = preview.src_size / dst;
    let ratio = max(scale.x, scale.y);
    let center = (vec2<f32>(coords) + vec2<f32>(0.5)) * scale - vec2<f32>(0.5);
    var color: vec3<f32>;
    if (ratio <= 2.2) {
        let reach = scale * 0.25;
        color = (bilinear(center - reach)
            + bilinear(center + reach)
            + bilinear(center + vec2<f32>(reach.x, -reach.y))
            + bilinear(center + vec2<f32>(-reach.x, reach.y))) * 0.25;
    } else {
        let blend = smoothstep(2.2, 2.8, ratio);
        let angle = radians(45.0 - 23.0 * blend);
        let radius = 0.35355 + 0.09645 * blend;
        let near = scale * (radius * sin(angle));
        let far = scale * (radius * cos(angle));
        let center_weight = 0.15 * blend;
        let taps = bilinear(center + vec2<f32>(near.x, far.y))
            + bilinear(center + vec2<f32>(-far.x, near.y))
            + bilinear(center - vec2<f32>(near.x, far.y))
            + bilinear(center + vec2<f32>(far.x, -near.y));
        color = mix(taps * 0.25, bilinear(center), center_weight);
    }

    textureStore(output, coords, vec4<f32>(color, 1.0));
}
