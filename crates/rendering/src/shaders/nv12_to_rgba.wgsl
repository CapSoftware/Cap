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

// textureDimensions can return the wrong size on some Intel D3D12 drivers:
// https://dawn.googlesource.com/dawn/+/39a595af6dc43a505359f27467ebaaa25f257c90
// Stores past the edge are discarded, so no size is needed here.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) global_id: vec3<u32>) {
    convert_pixel(global_id.xy, global_id.xy / 2u);
}

// An odd-sized IOSurface binds its chroma plane one column or row short.
@compute @workgroup_size(8, 8)
fn main_iosurface(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let last = textureDimensions(uv_plane) - vec2<u32>(1u);
    convert_pixel(global_id.xy, min(global_id.xy / 2u, last));
}

fn convert_pixel(coords: vec2<u32>, uv_coords: vec2<u32>) {
    let y_raw = textureLoad(y_plane, coords, 0).r;
    let uv_raw = textureLoad(uv_plane, uv_coords, 0).rg;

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
