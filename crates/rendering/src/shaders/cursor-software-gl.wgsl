@fragment
fn fs_preview(input: VertexOutput) -> @location(0) vec4<f32> {
    let p = input.position.xy;
    let mode = uniforms.screen_blur.x;
    let kernel = path_kernel();
    let zoom = mode >= 1.5;
    let velocity_uv = cursor_velocity_uv();
    let own_phase = interleaved_noise(p + vec2<f32>(13.0, 5.0));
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
    let taps = select(1, select(PATH_MOVE_TAPS, select(13, PATH_ZOOM_TAPS, kernel), zoom), moving);
    let phase = select(0.0, interleaved_noise(p), moving && (zoom || kernel));
    let reach = select(vec2<f32>(0.0), ray, moving);
    let span = overlap(
        sprite_span(input.uv, px_to_sprite_uv(reach), velocity_uv),
        card_span(p, reach),
    );
    let hits = quad_tap_range(span, f32(taps), phase, p);
    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    for (var i = 0; i < taps; i = i + 1) {
        let t = (f32(i) + phase) / f32(taps);
        let offset = select(vec2<f32>(0.0), ray * t, moving);
        let uv = input.uv + px_to_sprite_uv(offset);
        var color = vec4<f32>(0.0);
        if in_range(i, hits) {
            if kernel {
                color = own_path_blurred(uv, velocity_uv, own_phase, p);
            } else {
                color = own_blurred(uv, velocity_uv, p);
            }
        }
        var weight = 1.0;
        if moving && !kernel {
            if zoom {
                weight = 4.0 * (t - t * t);
            } else if i == 0 {
                weight = 2.0;
            }
        }
        sum += color * screen_bounds_mask(p + offset) * weight;
        weights += weight;
    }
    return apply_color_grade((sum / max(weights, 1e-4)) * uniforms.motion_vector_strength.w, p);
}
