@fragment
fn fs_preview(input: VertexOutput) -> @location(0) vec4<f32> {
    let duv_dx = dpdx(input.uv);
    let duv_dy = dpdy(input.uv);
    let p = input.position.xy;
    let mode = uniforms.screen_blur.x;
    let velocity_uv = cursor_velocity_uv();
    let own_moving = length(velocity_uv) >= 0.005;
    let zoom = mode >= 1.5;
    var ray = uniforms.screen_blur.yz;
    var moving = mode >= 0.5;
    if zoom {
        let card = uniforms.screen_card;
        let card_size = max(card.zw, vec2<f32>(1.0));
        let dir = uniforms.screen_blur.yz - (p - card.xy) / card_size;
        let dist = length(dir);
        let amount = min(abs(uniforms.screen_blur.w), 1.0);
        let ray_sign = select(1.0, -1.0, uniforms.screen_blur.w < 0.0);
        moving = dist >= 1e-4 && amount >= 1e-4;
        if moving {
            ray = dir / dist * min(dist * amount, MAX_ZOOM_RAY_UV) * card_size * ray_sign;
        }
    }
    if !moving && !own_moving {
        let mask = screen_bounds_mask(p);
        if mask <= 0.0 {
            return vec4<f32>(0.0);
        }
        let color = sample_cursor(input.uv, duv_dx, duv_dy) * mask;
        return apply_color_grade(color * uniforms.motion_vector_strength.w, p);
    }
    let kernel = path_kernel();
    let own_phase = interleaved_noise(p + vec2<f32>(13.0, 5.0));
    let ray_uv = select(vec2<f32>(0.0), px_to_sprite_uv(ray), moving);
    let outer = own_hit_range(input.uv, ray_uv, velocity_uv);
    if outer.x > outer.y {
        return vec4<f32>(0.0);
    }
    let taps = select(1, select(PATH_MOVE_TAPS, select(13, PATH_ZOOM_TAPS, kernel), zoom), moving);
    let phase = select(0.0, interleaved_noise(p), moving && (zoom || kernel));
    let taps_f = f32(taps);
    let i_start = select(0, max(0, i32(floor(outer.x * taps_f - phase))), moving);
    let i_end = select(0, min(taps - 1, i32(ceil(outer.y * taps_f - phase))), moving);
    var sum = vec4<f32>(0.0);
    for (var i = i_start; i <= i_end; i = i + 1) {
        let t = (f32(i) + phase) / taps_f;
        let offset = select(vec2<f32>(0.0), ray * t, moving);
        let mask = screen_bounds_mask(p + offset);
        if mask > 0.0 {
            var weight = 1.0;
            if moving && !kernel {
                if zoom {
                    weight = 4.0 * (t - t * t);
                } else if i == 0 {
                    weight = 2.0;
                }
            }
            let uv = input.uv + ray_uv * t;
            var color: vec4<f32>;
            if kernel {
                color = own_path_blurred(uv, velocity_uv, own_moving, own_phase, duv_dx, duv_dy);
            } else {
                color = own_blurred(uv, velocity_uv, own_moving, duv_dx, duv_dy);
            }
            sum += color * mask * weight;
        }
    }
    let weights = select(
        1.0,
        select(
            select(21.0, legacy_zoom_weight_sum(phase), zoom),
            taps_f,
            kernel,
        ),
        moving,
    );
    return apply_color_grade((sum / max(weights, 1e-4)) * uniforms.motion_vector_strength.w, p);
}
