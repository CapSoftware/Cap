struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct Uniforms {
    position_size: vec4<f32>,
    output_size: vec4<f32>,
    screen_bounds: vec4<f32>,
    motion_vector_strength: vec4<f32>,
    rotation_params: vec4<f32>,
    // Screen grade, identity when the cursor opts out.
    // (exposure stops, contrast, saturation, temperature).
    color_adjust_a: vec4<f32>,
    // (tint, fade, split_tone, vignette).
    color_adjust_b: vec4<f32>,
    // (grain amount, grain seed, grade-active flag, unused).
    grain_params: vec4<f32>,
    // The screen's motion blur this frame, which the cursor rides inside:
    // (mode 0 none / 1 move / 2 zoom, then for move the smear in output px,
    // for zoom the centre in card UV and the zoom amount).
    screen_blur: vec4<f32>,
    // The display card in output px (x, y, width, height).
    screen_card: vec4<f32>,
    // (how far the screen's zoom blur can carry the sprite, in output px,
    // 1 when blur taps spread evenly over each pixel's whole path since the
    // previous frame, unused x2).
    screen_reach: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: Uniforms;

@group(0) @binding(1)
var t_cursor: texture_2d<f32>;

@group(0) @binding(2)
var s_cursor: sampler;

const MAX_ROTATION_RADIANS: f32 = 0.34906584;
// Smear length ceiling in sprite-UV (1.0 = one cursor-sprite width). A fast
// flick travels several sprite widths per frame, and the smear length must
// track it (length-based semantics); this only bounds pathological
// teleports. The vertex quad expands by the same vector, so the geometry
// always contains the full streak.
const MAX_CURSOR_BLUR_UV: f32 = 4.0;

fn cursor_velocity_uv() -> vec2<f32> {
    let motion_vec = uniforms.motion_vector_strength.xy;
    let blur_strength = uniforms.motion_vector_strength.z;
    let cursor_size = uniforms.position_size.zw;
    let motion_len = length(motion_vec);

    if (motion_len < 0.5 || blur_strength < 0.001 || cursor_size.x <= 0.0 || cursor_size.y <= 0.0) {
        return vec2<f32>(0.0, 0.0);
    }

    let raw_velocity_uv = motion_vec / cursor_size;
    let raw_vel_len = length(raw_velocity_uv);

    if (raw_vel_len < 0.005) {
        return vec2<f32>(0.0, 0.0);
    }

    return raw_velocity_uv * min(1.0, MAX_CURSOR_BLUR_UV / raw_vel_len);
}

// An offset on the frame (output px, y down) in the sprite's own UV, through
// the inverse of the vertex transform, so the screen's blur keeps its
// direction however the cursor tilts.
fn px_to_sprite_uv(offset: vec2<f32>) -> vec2<f32> {
    let size = max(uniforms.position_size.zw, vec2<f32>(1.0));
    let angle = clamp(uniforms.rotation_params.z, -MAX_ROTATION_RADIANS, MAX_ROTATION_RADIANS)
        + uniforms.rotation_params.y;
    let s = sin(angle);
    let c = cos(angle);
    return vec2<f32>(
        c * offset.x / size.x - s * offset.y / size.y,
        s * offset.x / size.x + c * offset.y / size.y
    );
}

// The screen's directional smear in sprite UV; zero unless it is moving.
fn screen_move_uv() -> vec2<f32> {
    if (uniforms.screen_blur.x < 0.5 || uniforms.screen_blur.x >= 1.5) {
        return vec2<f32>(0.0, 0.0);
    }
    return px_to_sprite_uv(uniforms.screen_blur.yz);
}

fn rotate_point(p: vec2<f32>, center: vec2<f32>, angle: f32) -> vec2<f32> {
    let cos_a = cos(angle);
    let sin_a = sin(angle);
    let translated = p - center;
    return vec2<f32>(
        translated.x * cos_a - translated.y * sin_a,
        translated.x * sin_a + translated.y * cos_a
    ) + center;
}

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0)
    );

    let screen_pos = uniforms.position_size.xy;
    let cursor_size = uniforms.position_size.zw;
    // The quad covers the sprite plus everywhere its own smear and the
    // screen's smear can carry it.
    let blur_uv = cursor_velocity_uv();
    let screen_uv = screen_move_uv();
    // Rotation mixes the axes, so a zoom's reach widens both by the larger.
    let reach_uv = vec2<f32>(uniforms.screen_reach.x / max(min(cursor_size.x, cursor_size.y), 1.0));
    let uv_min = min(vec2<f32>(0.0), -blur_uv) + min(vec2<f32>(0.0), -screen_uv) - reach_uv;
    let uv_max = vec2<f32>(1.0) + max(vec2<f32>(0.0), -blur_uv)
        + max(vec2<f32>(0.0), -screen_uv) + reach_uv;
    let local_uv = uv_min + (uv_max - uv_min) * corners[vertex_index];
    let pos = vec2<f32>(local_uv.x, -local_uv.y);

    let base_rotation = uniforms.rotation_params.y;
    let x_movement_tilt = uniforms.rotation_params.z;

    let clamped_tilt = clamp(x_movement_tilt, -MAX_ROTATION_RADIANS, MAX_ROTATION_RADIANS);
    let rotation_angle = clamped_tilt + base_rotation;

    let pivot = vec2<f32>(0.0, 0.0);
    let rotated_pos = rotate_point(pos, pivot, rotation_angle);

    var adjusted_pos = screen_pos;
    adjusted_pos.y = uniforms.output_size.y - adjusted_pos.y;

    let final_pos = ((rotated_pos * cursor_size) + adjusted_pos) / uniforms.output_size.xy * 2.0 - 1.0;

    var output: VertexOutput;
    output.position = vec4<f32>(final_pos, 0.0, 1.0);
    output.uv = local_uv;
    return output;
}

const SLAB_EPS: f32 = 1e-5;

fn sample_cursor(uv: vec2<f32>, duv_dx: vec2<f32>, duv_dy: vec2<f32>) -> vec4<f32> {
    if !(all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0))) {
        return vec4<f32>(0.0);
    }
    return textureSampleGrad(t_cursor, s_cursor, uv, duv_dx, duv_dy);
}

fn segment_box_range(
    uv: vec2<f32>,
    delta: vec2<f32>,
    box_min: vec2<f32>,
    box_max: vec2<f32>,
) -> vec2<f32> {
    let lo = box_min - vec2<f32>(SLAB_EPS);
    let hi = box_max + vec2<f32>(SLAB_EPS);
    var t_min = 0.0;
    var t_max = 1.0;
    if (abs(delta.x) > 1e-6) {
        let inv_x = 1.0 / delta.x;
        let tx0 = (lo.x - uv.x) * inv_x;
        let tx1 = (hi.x - uv.x) * inv_x;
        t_min = max(t_min, min(tx0, tx1));
        t_max = min(t_max, max(tx0, tx1));
    } else if (uv.x + max(delta.x, 0.0) < lo.x || uv.x + min(delta.x, 0.0) > hi.x) {
        return vec2<f32>(1.0, 0.0);
    }
    if (abs(delta.y) > 1e-6) {
        let inv_y = 1.0 / delta.y;
        let ty0 = (lo.y - uv.y) * inv_y;
        let ty1 = (hi.y - uv.y) * inv_y;
        t_min = max(t_min, min(ty0, ty1));
        t_max = min(t_max, max(ty0, ty1));
    } else if (uv.y + max(delta.y, 0.0) < lo.y || uv.y + min(delta.y, 0.0) > hi.y) {
        return vec2<f32>(1.0, 0.0);
    }
    return vec2<f32>(t_min, t_max);
}

fn own_hit_range(uv: vec2<f32>, ray_uv: vec2<f32>, velocity_uv: vec2<f32>) -> vec2<f32> {
    let box_min = -max(vec2<f32>(0.0), velocity_uv);
    let box_max = vec2<f32>(1.0) - min(vec2<f32>(0.0), velocity_uv);
    return segment_box_range(uv, ray_uv, box_min, box_max);
}

fn legacy_zoom_weight_sum(dither: f32) -> f32 {
    return 4.0 * (28.0 + dither - dither * dither) / 13.0;
}

// Confine the sprite to the display card (screen_bounds is the card's
// content rect in output px): a cursor whose source position is outside the
// visible crop slides off the card edge instead of floating over the
// background. Feathered ~1px to match the card's antialiased edge.
fn screen_bounds_mask(frag_pos: vec2<f32>) -> f32 {
    let b = uniforms.screen_bounds;
    let inside = min(
        min(frag_pos.x - b.x, b.z - frag_pos.x),
        min(frag_pos.y - b.y, b.w - frag_pos.y),
    );
    return clamp(inside + 0.5, 0.0, 1.0);
}

fn grain_hash(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Must stay in sync with composite-video-frame.wgsl and color-grade.wgsl.
// This pipeline blends premultiplied (One, OneMinusSrcAlpha), so the color
// is lifted to straight alpha before grading and re-premultiplied after —
// otherwise the grade's additive terms (fade, split tone, grain) bleed into
// the transparent parts of the motion smear.
fn apply_color_grade(color: vec4<f32>, frag_pos: vec2<f32>) -> vec4<f32> {
    if uniforms.grain_params.z < 0.5 || color.a < 0.001 {
        return color;
    }

    let exposure = uniforms.color_adjust_a.x;
    let contrast = uniforms.color_adjust_a.y;
    let saturation = uniforms.color_adjust_a.z;
    let temperature = uniforms.color_adjust_a.w;
    let tint = uniforms.color_adjust_b.x;
    let fade = uniforms.color_adjust_b.y;
    let split_tone = uniforms.color_adjust_b.z;
    let vignette = uniforms.color_adjust_b.w;
    let grain = uniforms.grain_params.x;

    // Exposure in stops.
    var rgb = (color.rgb / color.a) * exp2(exposure);

    // White balance, multiplicative so black stays black.
    rgb = rgb * vec3<f32>(
        1.0 + 0.10 * temperature + 0.04 * tint,
        1.0 - 0.07 * tint,
        1.0 - 0.10 * temperature + 0.04 * tint,
    );

    // Contrast around mid gray.
    rgb = (rgb - vec3<f32>(0.5)) * (1.0 + contrast) + vec3<f32>(0.5);

    // Saturation via luma mix (-1 = grayscale).
    let luma = dot(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, 1.0 + saturation);

    // Split tone: teal shadows / orange highlights, luma-banded.
    let shadow_w = 1.0 - smoothstep(0.2, 0.65, luma);
    let highlight_w = smoothstep(0.35, 0.8, luma);
    rgb += split_tone * (
        shadow_w * vec3<f32>(-0.06, 0.02, 0.08) +
        highlight_w * vec3<f32>(0.08, 0.02, -0.06)
    );

    // Film fade: raised blacks, gently dulled highlights.
    rgb = rgb * (1.0 - 0.18 * fade) + vec3<f32>(0.09 * fade);

    // Always the frame-wide vignette field, matching the layers underneath.
    if vignette > 0.0 {
        let r = length((frag_pos / uniforms.output_size.xy - vec2<f32>(0.5)) * 2.0);
        rgb = rgb * (1.0 - vignette * 0.65 * smoothstep(0.5, 1.5, r));
    }

    // Midtone-peaked monochrome grain.
    if grain > 0.0 {
        let seed = uniforms.grain_params.y;
        let noise = grain_hash(frag_pos + vec2<f32>(seed * 17.0, seed * 29.0));
        let graded_luma = dot(
            clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)),
            vec3<f32>(0.2126, 0.7152, 0.0722)
        );
        let response = 0.25 + 0.75 * (1.0 - abs(2.0 * graded_luma - 1.0));
        rgb += (noise - 0.5) * grain * 0.35 * response;
    }

    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * color.a, color.a);
}

// Taps for the path kernels: a streak and a zoom ray, as the display's.
const PATH_MOVE_TAPS: i32 = 20;
const PATH_ZOOM_TAPS: i32 = 16;

fn path_kernel() -> bool {
    return uniforms.screen_reach.y >= 0.5;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let duv_dx = dpdx(input.uv);
    let duv_dy = dpdy(input.uv);
    if (path_kernel()) {
        return fs_path(input, duv_dx, duv_dy);
    }
    let velocity_uv = cursor_velocity_uv();
    let own_moving = length(velocity_uv) >= 0.005;
    let opacity = uniforms.motion_vector_strength.w;
    let p = input.position.xy;
    let mode = uniforms.screen_blur.x;

    // The cursor rides inside the screen, so the screen's blur lands on it
    // too, over the cursor's own: a pan smears it along the pan, a zoom
    // pulls it toward the zoom centre. Each of the screen's taps is clipped
    // to the card where that tap lands, as the screen's own content is.
    var color = vec4<f32>(0.0);
    if (mode < 0.5) {
        let mask = screen_bounds_mask(p);
        if (mask > 0.0) {
            color = own_blurred(input.uv, velocity_uv, own_moving, duv_dx, duv_dy) * mask;
        }
    } else if (mode < 1.5) {
        let smear_px = uniforms.screen_blur.yz;
        let smear_uv = px_to_sprite_uv(smear_px);
        let outer = own_hit_range(input.uv, smear_uv, velocity_uv);
        if (outer.x <= outer.y) {
            if (outer.x <= 0.0) {
                let mask0 = screen_bounds_mask(p);
                if (mask0 > 0.0) {
                    color = own_blurred(input.uv, velocity_uv, own_moving, duv_dx, duv_dy) * mask0 * 2.0;
                }
            }
            let i_start = max(1, i32(floor(outer.x * 20.0)));
            let i_end = min(19, i32(ceil(outer.y * 20.0)));
            for (var i = i_start; i <= i_end; i = i + 1) {
                let t = f32(i) / 20.0;
                let mask = screen_bounds_mask(p + smear_px * t);
                if (mask > 0.0) {
                    color += own_blurred(input.uv + smear_uv * t, velocity_uv, own_moving, duv_dx, duv_dy)
                        * mask;
                }
            }
            color /= 21.0;
        }
    } else {
        let card = uniforms.screen_card;
        let card_size = max(card.zw, vec2<f32>(1.0));
        let dir = uniforms.screen_blur.yz - (p - card.xy) / card_size;
        let dist = length(dir);
        // A negative amount is a zoom in: the taps run outward, as the
        // display's do.
        let amount = min(abs(uniforms.screen_blur.w), 1.0);
        let ray_sign = select(1.0, -1.0, uniforms.screen_blur.w < 0.0);
        if (dist < 1e-4 || amount < 1e-4) {
            let mask = screen_bounds_mask(p);
            if (mask > 0.0) {
                color = own_blurred(input.uv, velocity_uv, own_moving, duv_dx, duv_dy) * mask;
            }
        } else {
            let ray_px = dir / dist * min(dist * amount, MAX_ZOOM_RAY_UV) * card_size
                * ray_sign;
            let ray_uv = px_to_sprite_uv(ray_px);
            let outer = own_hit_range(input.uv, ray_uv, velocity_uv);
            if (outer.x <= outer.y) {
                let dither = interleaved_noise(p);
                let i_start = max(0, i32(floor(outer.x * 13.0 - dither)));
                let i_end = min(12, i32(ceil(outer.y * 13.0 - dither)));
                for (var i = i_start; i <= i_end; i = i + 1) {
                    let percent = (f32(i) + dither) / 13.0;
                    let mask = screen_bounds_mask(p + ray_px * percent);
                    if (mask > 0.0) {
                        let weight = 4.0 * (percent - percent * percent);
                        color += own_blurred(input.uv + ray_uv * percent, velocity_uv, own_moving, duv_dx, duv_dy)
                            * mask * weight;
                    }
                }
                color /= legacy_zoom_weight_sum(dither);
            }
        }
    }

    return apply_color_grade(color * opacity, p);
}

// Same ceiling as the display's radial blur (composite-video-frame.wgsl).
const MAX_ZOOM_RAY_UV: f32 = 0.10;

// Same per-pixel phase as the display's radial blur, so the cursor's taps
// line up with the screen's around it.
fn interleaved_noise(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453);
}

// The cursor's own directional smear: 21 taps along [0, 0.95 v], the first
// counted twice, the same kernel as the display's.
fn own_blurred(
    uv: vec2<f32>,
    velocity_uv: vec2<f32>,
    own_moving: bool,
    duv_dx: vec2<f32>,
    duv_dy: vec2<f32>,
) -> vec4<f32> {
    if (!own_moving) {
        return sample_cursor(uv, duv_dx, duv_dy);
    }
    let t_range = segment_box_range(uv, velocity_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    if (t_range.x > t_range.y) {
        return vec4<f32>(0.0);
    }
    var color = sample_cursor(uv, duv_dx, duv_dy) * 2.0;
    let i_start = max(1, i32(floor(t_range.x * 20.0)));
    let i_end = min(19, i32(ceil(t_range.y * 20.0)));
    for (var i = i_start; i <= i_end; i = i + 1) {
        color += sample_cursor(uv + velocity_uv * (f32(i) / 20.0), duv_dx, duv_dy);
    }
    return color / 21.0;
}

// The cursor's own smear with the path kernel: equal taps over its whole
// move since the previous frame, starting at a per-pixel phase.
fn own_path_blurred(
    uv: vec2<f32>,
    velocity_uv: vec2<f32>,
    own_moving: bool,
    phase: f32,
    duv_dx: vec2<f32>,
    duv_dy: vec2<f32>,
) -> vec4<f32> {
    if (!own_moving) {
        return sample_cursor(uv, duv_dx, duv_dy);
    }
    let t_range = segment_box_range(uv, velocity_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    if (t_range.x > t_range.y) {
        return vec4<f32>(0.0);
    }
    let taps = f32(PATH_MOVE_TAPS);
    let i_start = max(0, i32(floor(t_range.x * taps - phase)));
    let i_end = min(PATH_MOVE_TAPS - 1, i32(ceil(t_range.y * taps - phase)));
    var color = vec4<f32>(0.0);
    for (var i = i_start; i <= i_end; i = i + 1) {
        color += sample_cursor(uv + velocity_uv * ((f32(i) + phase) / taps), duv_dx, duv_dy);
    }
    return color / taps;
}

// `fs_main` for the path kernel: the screen's streak or zoom ray over the
// cursor and the cursor's own smear both spread equal taps over the whole
// path, with the screen's taps on the display's own per-pixel phase.
fn fs_path(input: VertexOutput, duv_dx: vec2<f32>, duv_dy: vec2<f32>) -> vec4<f32> {
    let velocity_uv = cursor_velocity_uv();
    let own_moving = length(velocity_uv) >= 0.005;
    let opacity = uniforms.motion_vector_strength.w;
    let p = input.position.xy;
    let mode = uniforms.screen_blur.x;
    let phase = interleaved_noise(p);
    let own_phase = interleaved_noise(p + vec2<f32>(13.0, 5.0));

    var color = vec4<f32>(0.0);
    if (mode < 0.5) {
        let mask = screen_bounds_mask(p);
        if (mask > 0.0) {
            color = own_path_blurred(input.uv, velocity_uv, own_moving, own_phase, duv_dx, duv_dy) * mask;
        }
    } else if (mode < 1.5) {
        let smear_px = uniforms.screen_blur.yz;
        let smear_uv = px_to_sprite_uv(smear_px);
        let outer = own_hit_range(input.uv, smear_uv, velocity_uv);
        if (outer.x <= outer.y) {
            let taps = f32(PATH_MOVE_TAPS);
            let i_start = max(0, i32(floor(outer.x * taps - phase)));
            let i_end = min(PATH_MOVE_TAPS - 1, i32(ceil(outer.y * taps - phase)));
            for (var i = i_start; i <= i_end; i = i + 1) {
                let t = (f32(i) + phase) / taps;
                let mask = screen_bounds_mask(p + smear_px * t);
                if (mask > 0.0) {
                    color += own_path_blurred(
                        input.uv + smear_uv * t,
                        velocity_uv,
                        own_moving,
                        own_phase,
                        duv_dx,
                        duv_dy,
                    ) * mask;
                }
            }
            color /= taps;
        }
    } else {
        let card = uniforms.screen_card;
        let card_size = max(card.zw, vec2<f32>(1.0));
        let dir = uniforms.screen_blur.yz - (p - card.xy) / card_size;
        let dist = length(dir);
        let amount = min(abs(uniforms.screen_blur.w), 1.0);
        let ray_sign = select(1.0, -1.0, uniforms.screen_blur.w < 0.0);
        if (dist < 1e-4 || amount < 1e-4) {
            let mask = screen_bounds_mask(p);
            if (mask > 0.0) {
                color = own_path_blurred(input.uv, velocity_uv, own_moving, own_phase, duv_dx, duv_dy) * mask;
            }
        } else {
            let ray_px = dir / dist * min(dist * amount, MAX_ZOOM_RAY_UV) * card_size
                * ray_sign;
            let ray_uv = px_to_sprite_uv(ray_px);
            let outer = own_hit_range(input.uv, ray_uv, velocity_uv);
            if (outer.x <= outer.y) {
                let taps = f32(PATH_ZOOM_TAPS);
                let i_start = max(0, i32(floor(outer.x * taps - phase)));
                let i_end = min(PATH_ZOOM_TAPS - 1, i32(ceil(outer.y * taps - phase)));
                for (var i = i_start; i <= i_end; i = i + 1) {
                    let t = (f32(i) + phase) / taps;
                    let mask = screen_bounds_mask(p + ray_px * t);
                    if (mask > 0.0) {
                        color += own_path_blurred(
                            input.uv + ray_uv * t,
                            velocity_uv,
                            own_moving,
                            own_phase,
                            duv_dx,
                            duv_dy,
                        ) * mask;
                    }
                }
                color /= taps;
            }
        }
    }

    return apply_color_grade(color * opacity, p);
}
