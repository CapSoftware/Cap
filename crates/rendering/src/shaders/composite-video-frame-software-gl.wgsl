// stand-in: sample_texture
fn sample_texture(uv: vec2<f32>, crop_bounds_uv: vec4<f32>) -> vec4<f32> {
    return sample_frame(uv, crop_bounds_uv);
}

// stand-in: preview_motion
    let zoom_amount = uniforms.motion_blur_params.z;
    let zoom = blur_mode >= 1.5;
    let dir = uniforms.motion_blur_zoom_center - target_uv;
    let center_dist = length(dir);
    let still = select(
        length(uniforms.motion_blur_vector) < 1e-5,
        center_dist < 1e-4 || zoom_amount < 1e-4,
        zoom,
    );
    if !blur_active || still {
        let uv = clamp(target_uv, vec2<f32>(0.0), vec2<f32>(1.0));
        var base_color = sample_layer(uv, crop_bounds_uv, shrink);
        base_color.a = base_color.a * shape_coverage * uniforms.opacity;
        return composite_source_over(apply_color_grade(base_color, target_uv, p), shadow_color);
    }
    let ray_sign = select(1.0, -1.0, uniforms.motion_blur_params.w > 0.5);
    // Keep the ray branchless for fwidth in neighboring lanes, including a zoom centered on a corner.
    let scaled_dir = dir / select(1.0, center_dist, zoom)
        * min(center_dist * min(zoom_amount, 1.0), MAX_ZOOM_RAY_UV) * ray_sign;
    let ray = select(uniforms.motion_blur_vector, scaled_dir, zoom);
    let phase = select(0.0, interleaved_noise(p), zoom || path_kernel);
    let taps = select(PATH_MOVE_TAPS, select(13, PATH_ZOOM_TAPS, path_kernel), zoom);
    var accum = vec3<f32>(0.0);
    var alpha_sum = 0.0;
    var weight_sum = 0.0;
    let edges = motion_edges(target_uv, ray, phase, taps);
    for (var i = 0; i < taps; i = i + 1) {
        let percent = (f32(i) + phase) / f32(taps);
        let uv = target_uv + ray * percent;
        let tap = apply_rounded_corners(sample_layer(uv, crop_bounds_uv, shrink), uv, edges[i]);
        var weight = 1.0;
        if !path_kernel {
            if zoom {
                weight = 4.0 * (percent - percent * percent);
            } else if i == 0 {
                weight = 2.0;
            }
        }
        accum += tap.rgb * tap.a * weight;
        alpha_sum += tap.a * weight;
        weight_sum += weight;
    }
    if weight_sum <= 0.0001 || alpha_sum <= 0.0001 {
        return shadow_color;
    }
    let out_alpha = (alpha_sum / weight_sum) * uniforms.opacity;
    if out_alpha <= 0.0001 {
        return shadow_color;
    }
    let smeared = vec4(accum / alpha_sum, out_alpha);
    return composite_source_over(apply_color_grade(smeared, target_uv, p), shadow_color);
