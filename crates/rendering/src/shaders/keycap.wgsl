// Key presses drawn as physical keycaps. Every key on screen is drawn in one
// pass over the scissored overlay box, built up the way light falls on a real
// key: a wide ambient shadow and a tight contact shadow on the desk, the skirt
// darkening towards the desk, the top face with its gradient, dish, bevel and
// matte grain, and the press, which sinks the face into the skirt. A key in
// motion is drawn as a camera would catch it: averaged along its path over
// the shutter, so it smears the way it moves.

struct Cap {
    // The key at rest, skirt included: x, y, width, height in pixels.
    rect: vec4<f32>,
    top_a: vec4<f32>,
    top_b: vec4<f32>,
    side_a: vec4<f32>,
    side_b: vec4<f32>,
    border: vec4<f32>,
    highlight: vec4<f32>,
    // Corner radius, skirt depth, face inset (all pixels), and how far the key
    // is pressed in (0..1).
    shape: vec4<f32>,
    // Dish depth (0..1), grain, gloss, and the key's own opacity.
    finish: vec4<f32>,
    // How far the key travels while the shutter is open, x and y in pixels,
    // centred on where it is drawn; then 1 for a sculpted cap whose walls
    // are lit as solid plastic, 0 for a laptop key; then unused.
    motion: vec4<f32>,
};

struct Uniforms {
    caps: array<Cap, 16>,
    // Key count, overall opacity, shadow strength, unused.
    info: vec4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: Uniforms;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var positions = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
    );
    var output: VertexOutput;
    output.position = vec4<f32>(positions[vertex_index], 0.0, 1.0);
    return output;
}

fn squircle_sdf_q(q: vec2<f32>, r: f32) -> f32 {
    if q.x <= 0.0 && q.y <= 0.0 {
        return max(q.x, q.y) - r;
    }
    let corner = max(q, vec2<f32>(0.0));
    if corner.x == 0.0 {
        return corner.y - r;
    }
    if corner.y == 0.0 {
        return corner.x - r;
    }
    let x2 = corner.x * corner.x;
    let y2 = corner.y * corner.y;
    return sqrt(sqrt(x2 * x2 + y2 * y2)) - r;
}

struct CapGeom {
    body_center: vec2<f32>,
    body_inner: vec2<f32>,
    body_r: f32,
    body_bottom: f32,
    body_top: f32,
    face_origin: vec2<f32>,
    face_size: vec2<f32>,
    face_center: vec2<f32>,
    face_inner: vec2<f32>,
    face_r: f32,
    face_bottom: f32,
    inv_face_size: vec2<f32>,
    core: vec2<f32>,
    halo_blur: f32,
    halo_cy: f32,
    ambient_blur: f32,
    ambient_cy: f32,
    contact_blur: f32,
    contact_cy: f32,
    rim_width: f32,
    taper_scale: f32,
    safe_inside: bool,
};

fn build_geom(cap: Cap, sculpted: bool) -> CapGeom {
    let height = cap.rect.w;
    let radius = cap.shape.x;
    let depth = cap.shape.y;
    let inset = cap.shape.z;
    let press = cap.shape.w;
    let sink = depth * press;

    let body_origin = vec2<f32>(cap.rect.x, cap.rect.y + sink);
    let body_size = vec2<f32>(cap.rect.z, cap.rect.w - sink);
    let body_half = body_size * 0.5;
    let body_center = body_origin + body_half;
    let body_r = min(radius, min(body_half.x, body_half.y));
    let body_inner = body_half - vec2<f32>(body_r);

    let face_origin = vec2<f32>(cap.rect.x + inset, cap.rect.y + sink + inset * 0.4);
    let face_size = vec2<f32>(cap.rect.z - inset * 2.0, cap.rect.w - depth - inset * 0.85);
    let face_half = face_size * 0.5;
    let face_center = face_origin + face_half;
    let face_radius = select(max(radius - inset * 0.55, radius * 0.6), max(radius * 0.8, 1.0), sculpted);
    let face_r = min(face_radius, min(face_half.x, face_half.y));
    let face_inner = face_half - vec2<f32>(face_r);

    var g: CapGeom;
    g.body_center = body_center;
    g.body_inner = body_inner;
    g.body_r = body_r;
    g.body_bottom = body_origin.y + body_size.y;
    g.body_top = body_origin.y;
    g.face_origin = face_origin;
    g.face_size = face_size;
    g.face_center = face_center;
    g.face_inner = face_inner;
    g.face_r = face_r;
    g.face_bottom = face_origin.y + face_size.y;
    g.inv_face_size = 1.0 / max(face_size, vec2<f32>(1.0));
    g.core = max(face_half - vec2<f32>(face_radius), vec2<f32>(0.0));
    g.halo_blur = max(height * HALO_REACH, 2.0);
    g.halo_cy = body_center.y + height * 0.06;
    g.ambient_blur = max(height * 0.32, 2.0);
    g.ambient_cy = body_center.y + depth * 1.6 + height * 0.05;
    g.contact_blur = max(depth * (1.3 - press * 0.6), 1.2);
    g.contact_cy = body_center.y + depth * 0.45;
    g.rim_width = max(height * 0.045, 1.5);
    g.taper_scale = height * 0.035 / max(face_half.x, 1.0);
    g.safe_inside = inset >= 0.0 && depth >= 0.0 && press <= 1.0 && (!sculpted || inset >= radius * 0.08);
    return g;
}

fn coverage(distance: f32) -> f32 {
    return 1.0 - smoothstep(-0.75, 0.75, distance);
}

// `layer` over `under`, both premultiplied.
fn over(under: vec4<f32>, layer: vec4<f32>) -> vec4<f32> {
    return layer + under * (1.0 - layer.a);
}

fn paint(color: vec4<f32>, amount: f32) -> vec4<f32> {
    let a = color.a * clamp(amount, 0.0, 1.0);
    return vec4<f32>(color.rgb * a, a);
}

// Stable per-pixel noise for the plastic's matte texture.
fn grain(p: vec2<f32>) -> f32 {
    let q = floor(p);
    return fract(sin(dot(q, vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
}

// The shadows a key casts on the desk: a soft halo all round it that lifts it
// off whatever lies behind, a wide ambient shadow below, then a tight contact
// shadow that closes in as the key is pressed.
fn desk_shadow(p: vec2<f32>, qx: f32, g: CapGeom, shadow_strength: f32) -> vec4<f32> {
    if shadow_strength <= 0.0 {
        return vec4<f32>(0.0);
    }
    var a = 0.0;
    let halo_qy = abs(p.y - g.halo_cy) - g.body_inner.y;
    if qx < g.halo_blur + g.body_r && halo_qy < g.halo_blur + g.body_r {
        let halo_d = squircle_sdf_q(vec2<f32>(qx, halo_qy), g.body_r);
        let halo = (1.0 - smoothstep(-g.halo_blur * 0.3, g.halo_blur, halo_d)) * 0.34;
        a = clamp(halo * shadow_strength, 0.0, 1.0);
    }
    let ambient_qy = abs(p.y - g.ambient_cy) - g.body_inner.y;
    if qx < g.ambient_blur + g.body_r && ambient_qy < g.ambient_blur + g.body_r {
        let ambient_d = squircle_sdf_q(vec2<f32>(qx, ambient_qy), g.body_r);
        let ambient = (1.0 - smoothstep(-g.ambient_blur, g.ambient_blur, ambient_d)) * 0.6;
        let a2 = clamp(ambient * shadow_strength, 0.0, 1.0);
        a = a2 + a * (1.0 - a2);
    }
    let contact_qy = abs(p.y - g.contact_cy) - g.body_inner.y;
    if qx < g.contact_blur + g.body_r && contact_qy < g.contact_blur + g.body_r {
        let contact_d = squircle_sdf_q(vec2<f32>(qx, contact_qy), g.body_r);
        let contact = 1.0 - smoothstep(-g.contact_blur, g.contact_blur, contact_d);
        let a3 = clamp(contact * shadow_strength, 0.0, 1.0);
        a = a3 + a * (1.0 - a3);
    }
    return vec4<f32>(0.0, 0.0, 0.0, a);
}

// How far the halo reaches past a key, in key heights. The overlay's scissor
// (`KEYCAP_SHADOW_REACH` in `layers/keyboard.rs`) leaves room for it.
const HALO_REACH: f32 = 0.5;

fn draw_sculpted(cap: Cap, g: CapGeom, p: vec2<f32>, shadow_strength: f32) -> vec4<f32> {
    let qx = abs(p.x - g.body_center.x) - g.body_inner.x;
    let body_d = squircle_sdf_q(vec2<f32>(qx, abs(p.y - g.body_center.y) - g.body_inner.y), g.body_r);
    let body_cov = coverage(body_d);

    if body_cov <= 0.0 && g.safe_inside {
        return desk_shadow(p, qx, g, shadow_strength);
    }

    let fy = clamp((p.y - g.face_origin.y) * g.inv_face_size.y, 0.0, 1.0);
    let narrowing = 1.0 - min(g.taper_scale * (1.0 - fy), 0.2);
    let tapered_x = g.face_center.x + (p.x - g.face_center.x) / narrowing;
    let face_d = squircle_sdf_q(
        vec2<f32>(abs(tapered_x - g.face_center.x), abs(p.y - g.face_center.y)) - g.face_inner,
        g.face_r,
    );
    let face_cov = coverage(face_d);

    var out = vec4<f32>(0.0);
    if body_cov < 1.0 && face_cov < 1.0 {
        out = desk_shadow(p, qx, g, shadow_strength);
    }

    let need_wall = body_cov > 0.0 && face_cov < 1.0;
    let need_rim = face_cov > 0.0 && -face_d < g.rim_width;
    var facing = vec2<f32>(0.0, 1.0);
    if need_wall || need_rim {
        let q = vec2<f32>(tapered_x - g.face_center.x, p.y - g.face_center.y);
        let outward = q - clamp(q, -g.core, g.core);
        let reach = length(outward);
        if reach > 0.001 {
            facing = outward / reach;
        }
    }

    var g_offset = 0.0;
    if (need_wall || face_cov > 0.0) && cap.finish.y != 0.0 {
        g_offset = grain(p) * cap.finish.y;
    }

    if need_wall {
        let lit = 0.86 - 0.14 * facing.y - 0.07 * facing.x;
        let across = clamp(face_d / max(face_d - body_d, 0.001), 0.0, 1.0);
        var wall = cap.side_a.rgb * lit;
        wall = wall * mix(1.06, 0.84, smoothstep(0.0, 1.0, across));
        wall = mix(wall, cap.side_b.rgb * lit, smoothstep(0.55, 1.0, across) * 0.6);
        let roll = (1.0 - smoothstep(0.0, 0.22, across)) * max(-facing.y * 0.5 + 0.5, 0.25);
        wall = mix(wall, cap.top_a.rgb, roll * 0.28);
        wall = wall + vec3<f32>(g_offset);
        out = over(out, paint(vec4<f32>(wall, 1.0), body_cov));
    }

    if face_cov > 0.0 {
        let fx = clamp((p.x - g.face_origin.x) * g.inv_face_size.x, 0.0, 1.0) * 2.0 - 1.0;
        var face = mix(cap.top_a, cap.top_b, fy).rgb;
        let dish = cap.finish.x;
        face = face * (1.0 + dish * (0.05 * fx - 0.035 * (1.0 - fx * fx)));
        if cap.finish.z > 0.0 {
            let sheen_at = (p - (g.face_origin + g.face_size * vec2<f32>(0.35, 0.2))) * g.inv_face_size;
            let sheen = exp(-dot(sheen_at, sheen_at) * 6.0) * cap.finish.z * 4.0;
            face = mix(face, vec3<f32>(1.0), clamp(sheen, 0.0, 0.3));
        }
        if need_rim {
            let rim = 1.0 - smoothstep(0.0, g.rim_width, -face_d);
            let rim_light = -0.6 * facing.y - 0.3 * facing.x;
            face = face * (1.0 + rim * rim * rim_light * 0.16);
        }
        face = face + vec3<f32>(g_offset);
        out = over(out, paint(vec4<f32>(face, 1.0), face_cov));

        if -face_d < 1.2 {
            let upper = 1.0 - smoothstep(0.0, g.face_size.y * 0.35, p.y - g.face_origin.y);
            let line = 1.0 - smoothstep(0.0, 1.2, -face_d);
            out = over(out, paint(cap.highlight, face_cov * line * upper * 0.7));
        }
    }

    if body_cov > 0.0 && -body_d < 1.1 {
        let border = body_cov * (1.0 - smoothstep(0.0, 1.1, -body_d));
        out = over(out, paint(cap.border, border));
    }
    return out;
}

fn draw_flat(cap: Cap, g: CapGeom, p: vec2<f32>, shadow_strength: f32) -> vec4<f32> {
    let qx = abs(p.x - g.body_center.x) - g.body_inner.x;
    let body_d = squircle_sdf_q(vec2<f32>(qx, abs(p.y - g.body_center.y) - g.body_inner.y), g.body_r);
    let body_cov = coverage(body_d);

    if body_cov <= 0.0 && g.safe_inside {
        return desk_shadow(p, qx, g, shadow_strength);
    }

    let face_d = squircle_sdf_q(abs(p - g.face_center) - g.face_inner, g.face_r);
    let face_cov = coverage(face_d);

    var out = vec4<f32>(0.0);
    if face_cov < 1.0 && (body_cov < 1.0 || cap.side_a.a < 1.0 || cap.side_b.a < 1.0) {
        out = desk_shadow(p, qx, g, shadow_strength);
    }

    let height = cap.rect.w;
    if body_cov > 0.0 && face_cov < 1.0 {
        let depth = cap.shape.y;
        let inset = cap.shape.z;
        let skirt_t = smoothstep(g.face_bottom - depth * 0.4, g.body_bottom, p.y);
        var skirt = mix(cap.side_a, cap.side_b, skirt_t);
        let side_lit = 1.0 - smoothstep(0.0, max(inset, 1.0), p.y - g.body_top);
        skirt = vec4<f32>(mix(skirt.rgb, cap.top_b.rgb, side_lit * 0.35), skirt.a);
        out = over(out, paint(skirt, body_cov));
    }

    if face_cov > 0.0 {
        let fy = clamp((p.y - g.face_origin.y) * g.inv_face_size.y, 0.0, 1.0);
        let fx = clamp((p.x - g.face_origin.x) * g.inv_face_size.x, 0.0, 1.0) * 2.0 - 1.0;
        var face = mix(cap.top_a, cap.top_b, fy).rgb;

        let dish = cap.finish.x;
        if dish != 0.0 {
            face = face * (1.0 - dish * 0.07 * (1.0 - fx * fx) * (1.0 - (fy * 2.0 - 1.0) * (fy * 2.0 - 1.0) * 0.5));
        }

        let gloss = cap.finish.z * (1.0 - smoothstep(0.0, 0.5, fy));
        face = mix(face, vec3<f32>(1.0), gloss);

        let rim_depth = -face_d;
        if rim_depth < height * 0.08 {
            let lower_rim = smoothstep(g.face_bottom - height * 0.1, g.face_bottom, p.y)
                * (1.0 - smoothstep(0.0, height * 0.08, rim_depth));
            face = mix(face, cap.side_a.rgb, lower_rim * 0.45);
            let side_rim = 1.0 - smoothstep(0.0, height * 0.05, rim_depth);
            face = face * (1.0 - side_rim * 0.05);
        }

        if cap.finish.y != 0.0 {
            face = face + vec3<f32>(grain(p) * cap.finish.y);
        }

        out = over(out, paint(vec4<f32>(face, 1.0), face_cov));

        if rim_depth < max(1.4, height * 0.08) {
            let upper = 1.0 - smoothstep(0.0, g.face_size.y * 0.5, p.y - g.face_origin.y);
            let line = 1.0 - smoothstep(0.0, 1.4, rim_depth);
            let glow = (1.0 - smoothstep(0.0, height * 0.08, rim_depth)) * 0.35;
            out = over(out, paint(cap.highlight, face_cov * max(line, glow) * upper));
        }
    }

    if body_cov > 0.0 && -body_d < 1.1 {
        let border = body_cov * (1.0 - smoothstep(0.0, 1.1, -body_d));
        out = over(out, paint(cap.border, border));
    }
    return out;
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = position.xy;
    let count = u32(uniforms.info.x);
    let shadow_strength = uniforms.info.z;
    var out = vec4<f32>(0.0);

    for (var i = 0u; i < 16u; i = i + 1u) {
        if i >= count {
            break;
        }
        let cap = uniforms.caps[i];
        let travel = cap.motion.xy;
        let height = cap.rect.w;
        let depth = cap.shape.y;
        let press = cap.shape.w;
        let sink = depth * press;
        let halo_blur = max(height * HALO_REACH, 2.0);
        let ambient_blur = max(height * 0.32, 2.0);
        let contact_blur = max(depth * (1.3 - press * 0.6), 1.2);
        let side_reach = select(0.75, max(max(halo_blur, ambient_blur), max(contact_blur, 0.75)), shadow_strength > 0.0);
        let top_reach = select(
            0.75,
            max(max(halo_blur - height * 0.06, ambient_blur - depth * 1.6 - height * 0.05), max(contact_blur - depth * 0.45, 0.75)),
            shadow_strength > 0.0,
        );
        let bottom_reach = select(
            0.75,
            max(max(halo_blur + height * 0.06, ambient_blur + depth * 1.6 + height * 0.05), max(contact_blur + depth * 0.45, 0.75)),
            shadow_strength > 0.0,
        );
        let min_x = cap.rect.x - side_reach;
        let max_x = cap.rect.x + cap.rect.z + side_reach;
        let min_y = cap.rect.y + sink - top_reach;
        let max_y = cap.rect.y + height + bottom_reach;
        let half_travel = abs(travel) * 0.5;
        if p.x < min_x - half_travel.x || p.x > max_x + half_travel.x
            || p.y < min_y - half_travel.y || p.y > max_y + half_travel.y {
            continue;
        }
        let sculpted = cap.motion.z > 0.5;
        let geom = build_geom(cap, sculpted);
        var key = vec4<f32>(0.0);
        let distance = length(travel);
        if distance < 0.75 {
            if sculpted {
                key = draw_sculpted(cap, geom, p, shadow_strength);
            } else {
                key = draw_flat(cap, geom, p, shadow_strength);
            }
        } else {
            let samples = u32(clamp(ceil(distance / 1.5), 2.0, 16.0));
            let step_p = travel / f32(samples - 1u);
            let start_p = p + travel * 0.5;
            if sculpted {
                for (var k = 0u; k < samples; k = k + 1u) {
                    let sample_p = start_p - step_p * f32(k);
                    if sample_p.x >= min_x && sample_p.x <= max_x
                        && sample_p.y >= min_y && sample_p.y <= max_y {
                        key = key + draw_sculpted(cap, geom, sample_p, shadow_strength);
                    }
                }
            } else {
                for (var k = 0u; k < samples; k = k + 1u) {
                    let sample_p = start_p - step_p * f32(k);
                    if sample_p.x >= min_x && sample_p.x <= max_x
                        && sample_p.y >= min_y && sample_p.y <= max_y {
                        key = key + draw_flat(cap, geom, sample_p, shadow_strength);
                    }
                }
            }
            key = key / f32(samples);
        }
        out = over(out, key * clamp(cap.finish.w, 0.0, 1.0));
    }

    let opacity = clamp(uniforms.info.y, 0.0, 1.0);
    let alpha = out.a * opacity;
    if alpha <= 0.0001 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(out.rgb / max(out.a, 0.0001), alpha);
}
