struct Uniforms {
    key_color: vec4<f32>,
    // (tolerance, softness, spill, unused).
    levels: vec4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var source_texture: texture_2d<f32>;

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    return vec4<f32>(positions[vertex_index], 0.0, 1.0);
}

// BT.709 (Cb, Cr) of gamma-encoded RGB. Luma drops out, so a darker or
// brighter patch of the same screen moves along the key's own direction.
fn chroma(rgb: vec3<f32>) -> vec2<f32> {
    let y = dot(rgb, LUMA);
    return vec2<f32>((rgb.b - y) / 1.8556, (rgb.r - y) / 1.5748);
}

fn rgb_from(y: f32, c: vec2<f32>) -> vec3<f32> {
    let r = y + 1.5748 * c.y;
    let b = y + 1.8556 * c.x;
    let g = (y - LUMA.r * r - LUMA.b * b) / LUMA.g;
    return vec3<f32>(r, g, b);
}

@fragment
fn fs_main(@builtin(position) frag_coord: vec4<f32>) -> @location(0) vec4<f32> {
    let color = textureLoad(source_texture, vec2<i32>(frag_coord.xy), 0);
    let tolerance = uniforms.levels.x;
    let softness = max(uniforms.levels.y, 1.0 / 255.0);
    let spill = uniforms.levels.z;

    let key = chroma(uniforms.key_color.rgb);
    let key_strength = length(key);
    let key_length = max(key_strength, 0.01);
    let key_direction = key / key_length;
    let pixel = chroma(color.rgb);

    // Lighting can strengthen a weak screen tint without changing its hue.
    // Measure the perpendicular change separately so that tolerance for
    // saturation noise does not also remove nearby foreground colours.
    let delta = key - pixel;
    let across = vec2<f32>(-key_direction.y, key_direction.x);
    // Near grey, a few levels of sensor noise can rotate the sampled hue.
    // As the tint becomes reliable, narrow the allowance across that hue.
    let confidence = smoothstep(0.01, 0.018, key_strength);
    let hue_error = abs(dot(delta, across));
    let hue_change = hue_error / max(key_strength, mix(0.027, 0.02, confidence));
    let along = dot(delta, key_direction);
    let tint_loss = along / max(key_strength, 0.03);
    let tint_gain = smoothstep(0.0, 0.025, -along) * (1.0 - confidence);
    let hue_weight = clamp(key_strength / 0.006, 1.0 / 3.0, 1.0);
    let chroma_change = length(delta) * hue_weight / max(key_strength, 0.04);
    // Protect brighter fabric at ordinary tolerances. At high tolerance,
    // a small luma increase shouldn't prevent removing a stronger screen tint.
    let rgb_delta = uniforms.key_color.rgb - color.rgb;
    let dimming = dot(rgb_delta, LUMA);
    let luma_allowance = 0.02 * smoothstep(0.6, 1.0, tolerance);
    let brighter = smoothstep(-0.02, 0.02, -dimming - luma_allowance);
    let chroma_distance = chroma_change - 0.6 * tint_gain * max(chroma_change - 0.6 * brighter, 0.0);
    let hue_distance = min(hue_change, 0.6 + hue_change / 3.0);
    let tint_distance = max(max(tint_loss, hue_distance), chroma_distance);

    // Weak tints need a contrast limit even on the dark side of the key:
    // a darker shirt can have the same hue as a lightly shadowed screen.
    let rgb_distance = length(rgb_delta);
    let relative_distance = rgb_distance / max(length(uniforms.key_color.rgb), 0.25);
    let neutral_distance = min(rgb_distance / 0.25, 0.6 + relative_distance);
    let shadow = smoothstep(0.0, 0.02, dimming) * confidence;
    // A deeper shadow leaves less screen tint above the camera noise floor.
    // Relax the hue and tint checks together to avoid flicker between frames.
    let shadow_loss = dot(delta - key * relative_distance, key_direction);
    let shadow_depth = dimming / max(dot(uniforms.key_color.rgb, LUMA), 0.15);
    let noise_allowance = 1.0 + smoothstep(0.24, 0.34, shadow_depth);
    let shadow_error = max(shadow_loss / 0.005, hue_error / 0.01) / noise_allowance;
    let shadow_tint = max(shadow_error, -shadow_loss / 0.015);
    let matched_shadow = max(relative_distance, shadow_tint);
    let shadow_distance = min(neutral_distance, 3.25 * relative_distance);
    let chromatic = smoothstep(0.015, 0.035, key_strength);
    let saturated = smoothstep(0.05, 0.1, key_strength);
    let contrast = mix(neutral_distance, shadow_distance, shadow);
    let brightness_distance = min(
        mix(contrast, relative_distance, chromatic),
        mix(neutral_distance, matched_shadow, shadow)
    );
    let distance = max(tint_distance, brightness_distance * (1.0 - saturated));
    let ramp = clamp((distance - tolerance) / softness, 0.0, 1.0);
    let alpha = ramp * ramp * (3.0 - 2.0 * ramp);

    // Spill removal takes the key's hue out of the pixel and keeps its luma.
    // Keyed texels lose all of it, so the edge bilinear filtering blends into
    // is neutral instead of screen-coloured.
    let spill_strength = smoothstep(0.01, 0.04, key_strength);
    let removal = mix(1.0, spill * spill_strength, alpha);
    let toward_key = max(dot(pixel, key_direction), 0.0);
    let cleaned = pixel - key_direction * toward_key * removal;
    let rgb = clamp(rgb_from(dot(color.rgb, LUMA), cleaned), vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(rgb, color.a * alpha);
}
