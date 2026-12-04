//! Editor-preview NV12 output size, and the CPU form of the preview shader.
//!
//! The GPU entry point is `main_scaled` in `shaders/nv12_to_rgba.wgsl`. The
//! two must stay in step: both bake the composite's 4-tap box and shrink ring
//! so a later 1:1 sample is not a second filter. Export never calls this.

use crate::cpu_yuv::YuvMatrix;

/// Half editor preview of a 1920x1080 project: `EditorPreviewQuality::Half`
/// is 0.65, then the same even snap as `preview_resolution`.
#[cfg(test)]
pub(crate) const HALF_PREVIEW: (u32, u32) = (1248, 702);

/// Output size of an editor-preview NV12 conversion.
///
/// `(src_w, src_h)` at or below a 2.2x shrink, where the composite's 4-tap
/// box is the cheaper filter, and when blur, source alpha, or Enhance still
/// needs the full frame. Above 2.2x the shrink ring moves into the conversion
/// and the output is the crop scaled to the preview.
pub(crate) fn preview_nv12_output_size(
    src_w: u32,
    src_h: u32,
    crop_bounds: [f32; 4],
    target_size: [f32; 2],
    target_origin: [f32; 2],
    blocked: bool,
) -> (u32, u32) {
    if blocked || src_w < 2 || src_h < 2 {
        return (src_w, src_h);
    }
    let crop_w = crop_bounds[2] - crop_bounds[0];
    let crop_h = crop_bounds[3] - crop_bounds[1];
    if !crop_w.is_finite()
        || !crop_h.is_finite()
        || !target_size[0].is_finite()
        || !target_size[1].is_finite()
        || crop_w <= 1.0
        || crop_h <= 1.0
        || target_size[0] <= 1.0
        || target_size[1] <= 1.0
    {
        return (src_w, src_h);
    }
    // Only the shrink ring (above 2.2x) is worth moving into this pass. The
    // 4-tap box below that, which is a 1080p recording in the Half preview
    // (about 1.54x), is cheaper as the composite's own taps: the preview
    // shader's extra loads made that case slower on llvmpipe. Each axis is
    // scaled by the crop-to-target ratio so the crop lands on the preview.
    let shrink = (crop_w / target_size[0]).max(crop_h / target_size[1]);
    if !shrink.is_finite() || shrink <= 2.2 {
        return (src_w, src_h);
    }
    let out_w = even_le(
        (src_w as f32 * target_size[0] / crop_w).round() as u32,
        src_w,
    );
    let out_h = even_le(
        (src_h as f32 * target_size[1] / crop_h).round() as u32,
        src_h,
    );
    if out_w >= src_w && out_h >= src_h {
        return (src_w, src_h);
    }
    if u64::from(out_w) * u64::from(out_h) >= u64::from(src_w) * u64::from(src_h) {
        return (src_w, src_h);
    }
    let aligned = |axis: usize, src: u32, out: u32| {
        let origin = f64::from(crop_bounds[axis]) * f64::from(out);
        let span =
            (f64::from(crop_bounds[axis + 2]) - f64::from(crop_bounds[axis])) * f64::from(out);
        target_origin[axis].fract() == 0.0
            && target_size[axis].fract() == 0.0
            && origin % f64::from(src) == 0.0
            && span == f64::from(target_size[axis]) * f64::from(src)
    };
    if !aligned(0, src_w, out_w) || !aligned(1, src_h, out_h) {
        return (src_w, src_h);
    }
    (out_w, out_h)
}

fn even_le(value: u32, src: u32) -> u32 {
    let capped = value.clamp(2, src) & !1;
    if capped < 2 { 2 } else { capped }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn nv12_to_rgba_scaled(
    y_data: &[u8],
    uv_data: &[u8],
    src_w: u32,
    src_h: u32,
    y_stride: u32,
    uv_stride: u32,
    dst_w: u32,
    dst_h: u32,
    output: &mut [u8],
    matrix: YuvMatrix,
) {
    let needed = (dst_w as usize) * (dst_h as usize) * 4;
    assert!(
        output.len() >= needed,
        "preview rgba buffer is {len}, need {needed}",
        len = output.len()
    );
    if y_stride < src_w
        || u64::from(uv_stride) < 2 * u64::from(src_w.div_ceil(2))
        || u64::from(y_stride) * u64::from(src_h) > y_data.len() as u64
        || u64::from(uv_stride) * u64::from(src_h.div_ceil(2)) > uv_data.len() as u64
    {
        let mut full = vec![0; src_w as usize * src_h as usize * 4];
        crate::cpu_yuv::nv12_to_rgba_with_matrix(
            y_data, uv_data, src_w, src_h, y_stride, uv_stride, &mut full, matrix,
        );
        filter_rgba_like_composite(&full, src_w, src_h, dst_w, dst_h, output);
        return;
    }
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;
    for row in 0..dst_h {
        for col in 0..dst_w {
            let rgb = filtered_rgb(scale_x, scale_y, col, row, |p| {
                load_rgb(
                    y_data, uv_data, src_w, src_h, y_stride, uv_stride, matrix, p,
                )
            });
            let i = ((row * dst_w + col) * 4) as usize;
            output[i] = quantize(rgb[0]);
            output[i + 1] = quantize(rgb[1]);
            output[i + 2] = quantize(rgb[2]);
            output[i + 3] = 255;
        }
    }
}

/// The current path's filter, sampling an already converted RGBA frame the
/// way the composite's bilinear sampler does.
fn filter_rgba_like_composite(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    output: &mut [u8],
) {
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;
    for row in 0..dst_h {
        for col in 0..dst_w {
            let rgb = filtered_rgb(scale_x, scale_y, col, row, |p| {
                bilinear_rgba(rgba, src_w, src_h, p)
            });
            let i = ((row * dst_w + col) * 4) as usize;
            output[i] = quantize(rgb[0]);
            output[i + 1] = quantize(rgb[1]);
            output[i + 2] = quantize(rgb[2]);
            output[i + 3] = 255;
        }
    }
}

fn filtered_rgb(
    scale_x: f32,
    scale_y: f32,
    col: u32,
    row: u32,
    sample: impl Fn([f32; 2]) -> [f32; 3],
) -> [f32; 3] {
    let ratio = scale_x.max(scale_y);
    let center = [
        (col as f32 + 0.5) * scale_x - 0.5,
        (row as f32 + 0.5) * scale_y - 0.5,
    ];
    if ratio <= 2.2 {
        let reach = [scale_x * 0.25, scale_y * 0.25];
        let mut acc = [0.0; 3];
        for (sx, sy) in [(-1.0, -1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, 1.0)] {
            let color = sample([center[0] + sx * reach[0], center[1] + sy * reach[1]]);
            acc[0] += color[0];
            acc[1] += color[1];
            acc[2] += color[2];
        }
        return acc.map(|v| v * 0.25);
    }
    let blend = smoothstep(2.2, 2.8, ratio);
    let angle = (45.0 - 23.0 * blend).to_radians();
    let radius = 0.35355 + 0.09645 * blend;
    let (sin, cos) = angle.sin_cos();
    let near = [scale_x * radius * sin, scale_y * radius * sin];
    let far = [scale_x * radius * cos, scale_y * radius * cos];
    let taps = [
        [near[0], far[1]],
        [-far[0], near[1]],
        [-near[0], -far[1]],
        [far[0], -near[1]],
    ];
    let mut acc = [0.0; 3];
    for offset in taps {
        let color = sample([center[0] + offset[0], center[1] + offset[1]]);
        acc[0] += color[0];
        acc[1] += color[1];
        acc[2] += color[2];
    }
    let center_weight = 0.15 * blend;
    let center_color = sample(center);
    [
        acc[0] * 0.25 * (1.0 - center_weight) + center_color[0] * center_weight,
        acc[1] * 0.25 * (1.0 - center_weight) + center_color[1] * center_weight,
        acc[2] * 0.25 * (1.0 - center_weight) + center_color[2] * center_weight,
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn quantize(value: f32) -> u8 {
    value.mul_add(255.0, 0.5).clamp(0.0, 255.0) as u8
}

fn chroma_gains(matrix: YuvMatrix) -> (f32, f32, f32, f32) {
    match matrix {
        YuvMatrix::Bt601 => (1.596027, 0.391762, 0.812968, 2.017232),
        YuvMatrix::Bt709 => (1.792741, 0.213249, 0.532909, 2.112402),
    }
}

#[allow(clippy::too_many_arguments)]
fn load_rgb(
    y_data: &[u8],
    uv_data: &[u8],
    src_w: u32,
    src_h: u32,
    y_stride: u32,
    uv_stride: u32,
    matrix: YuvMatrix,
    px: [f32; 2],
) -> [f32; 3] {
    let max_x = (src_w as f32 - 1.5).max(0.5);
    let max_y = (src_h as f32 - 1.5).max(0.5);
    let x = px[0].clamp(0.5, max_x);
    let y = px[1].clamp(0.5, max_y);
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let origin = [x0 as i32, y0 as i32];
    let c00 = convert_at(
        y_data, uv_data, src_w, src_h, y_stride, uv_stride, matrix, origin,
    );
    let c10 = convert_at(
        y_data,
        uv_data,
        src_w,
        src_h,
        y_stride,
        uv_stride,
        matrix,
        [origin[0] + 1, origin[1]],
    );
    let c01 = convert_at(
        y_data,
        uv_data,
        src_w,
        src_h,
        y_stride,
        uv_stride,
        matrix,
        [origin[0], origin[1] + 1],
    );
    let c11 = convert_at(
        y_data,
        uv_data,
        src_w,
        src_h,
        y_stride,
        uv_stride,
        matrix,
        [origin[0] + 1, origin[1] + 1],
    );
    let top = lerp3(c00, c10, fx);
    let bottom = lerp3(c01, c11, fx);
    lerp3(top, bottom, fy)
}

#[allow(clippy::too_many_arguments)]
fn convert_at(
    y_data: &[u8],
    uv_data: &[u8],
    src_w: u32,
    src_h: u32,
    y_stride: u32,
    uv_stride: u32,
    matrix: YuvMatrix,
    px: [i32; 2],
) -> [f32; 3] {
    let x = px[0].clamp(0, src_w as i32 - 1) as u32;
    let y = px[1].clamp(0, src_h as i32 - 1) as u32;
    let y_raw = f32::from(y_data[y as usize * y_stride as usize + x as usize]) / 255.0;
    let uv_index = (y / 2) as usize * uv_stride as usize + (x / 2) as usize * 2;
    let u = f32::from(uv_data[uv_index]) / 255.0 - 128.0 / 255.0;
    let v = f32::from(uv_data[uv_index + 1]) / 255.0 - 128.0 / 255.0;
    let y = (y_raw - 16.0 / 255.0) * (255.0 / 219.0);
    let (rv, gu, gv, bu) = chroma_gains(matrix);
    [
        (y + rv * v).clamp(0.0, 1.0),
        (y - gu * u - gv * v).clamp(0.0, 1.0),
        (y + bu * u).clamp(0.0, 1.0),
    ]
}

fn bilinear_rgba(rgba: &[u8], src_w: u32, src_h: u32, px: [f32; 2]) -> [f32; 3] {
    let max_x = (src_w as f32 - 1.5).max(0.5);
    let max_y = (src_h as f32 - 1.5).max(0.5);
    let x = px[0].clamp(0.5, max_x);
    let y = px[1].clamp(0.5, max_y);
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let origin = [x0 as i32, y0 as i32];
    let at = |dx: i32, dy: i32| {
        let sx = (origin[0] + dx).clamp(0, src_w as i32 - 1) as u32;
        let sy = (origin[1] + dy).clamp(0, src_h as i32 - 1) as u32;
        let i = ((sy * src_w + sx) * 4) as usize;
        [
            f32::from(rgba[i]) / 255.0,
            f32::from(rgba[i + 1]) / 255.0,
            f32::from(rgba[i + 2]) / 255.0,
        ]
    };
    lerp3(
        lerp3(at(0, 0), at(1, 0), fx),
        lerp3(at(0, 1), at(1, 1), fx),
        fy,
    )
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[cfg(test)]
pub(crate) fn point_rgba(
    y_data: &[u8],
    uv_data: &[u8],
    src_w: u32,
    src_h: u32,
    y_stride: u32,
    uv_stride: u32,
    matrix: YuvMatrix,
) -> Vec<u8> {
    let mut rgba = vec![0u8; (src_w as usize) * (src_h as usize) * 4];
    for row in 0..src_h {
        for col in 0..src_w {
            let rgb = convert_at(
                y_data,
                uv_data,
                src_w,
                src_h,
                y_stride,
                uv_stride,
                matrix,
                [col as i32, row as i32],
            );
            let i = ((row * src_w + col) * 4) as usize;
            rgba[i] = quantize(rgb[0]);
            rgba[i + 1] = quantize(rgb[1]);
            rgba[i + 2] = quantize(rgb[2]);
            rgba[i + 3] = 255;
        }
    }
    rgba
}

#[cfg(test)]
pub(crate) struct ImageDelta {
    pub psnr: f64,
    pub ssim: f64,
    pub max_abs: u8,
}

#[cfg(test)]
pub(crate) fn compare_rgba(
    reference: &[u8],
    candidate: &[u8],
    width: u32,
    height: u32,
) -> ImageDelta {
    let mut mse = 0.0;
    let mut max_abs = 0u8;
    let pixels = (width as usize) * (height as usize);
    for i in 0..pixels {
        for channel in 0..3 {
            let delta =
                i32::from(reference[i * 4 + channel]) - i32::from(candidate[i * 4 + channel]);
            max_abs = max_abs.max(delta.unsigned_abs() as u8);
            mse += (delta as f64) * (delta as f64);
        }
    }
    mse /= (pixels * 3) as f64;
    let psnr = if mse <= f64::EPSILON {
        f64::INFINITY
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    };
    ImageDelta {
        psnr,
        ssim: ssim_luma(reference, candidate, width, height),
        max_abs,
    }
}

#[cfg(test)]
fn ssim_luma(reference: &[u8], candidate: &[u8], width: u32, height: u32) -> f64 {
    if width < 8 || height < 8 {
        return 1.0;
    }
    let luma = |rgba: &[u8], x: u32, y: u32| {
        let i = ((y * width + x) * 4) as usize;
        0.2126 * f64::from(rgba[i])
            + 0.7152 * f64::from(rgba[i + 1])
            + 0.0722 * f64::from(rgba[i + 2])
    };
    let c1 = (0.01 * 255.0_f64).powi(2);
    let c2 = (0.03 * 255.0_f64).powi(2);
    let mut score = 0.0;
    let mut windows = 0.0;
    let mut y = 0;
    while y + 8 <= height {
        let mut x = 0;
        while x + 8 <= width {
            let mut mean_a = 0.0;
            let mut mean_b = 0.0;
            for dy in 0..8 {
                for dx in 0..8 {
                    mean_a += luma(reference, x + dx, y + dy);
                    mean_b += luma(candidate, x + dx, y + dy);
                }
            }
            mean_a /= 64.0;
            mean_b /= 64.0;
            let mut var_a = 0.0;
            let mut var_b = 0.0;
            let mut cov = 0.0;
            for dy in 0..8 {
                for dx in 0..8 {
                    let a = luma(reference, x + dx, y + dy) - mean_a;
                    let b = luma(candidate, x + dx, y + dy) - mean_b;
                    var_a += a * a;
                    var_b += b * b;
                    cov += a * b;
                }
            }
            var_a /= 64.0;
            var_b /= 64.0;
            cov /= 64.0;
            score += (2.0 * mean_a * mean_b + c1) * (2.0 * cov + c2)
                / ((mean_a * mean_a + mean_b * mean_b + c1) * (var_a + var_b + c2));
            windows += 1.0;
            x += 4;
        }
        y += 4;
    }
    if windows == 0.0 { 1.0 } else { score / windows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite_frame::CompositeVideoFramePipeline;
    use wgpu::util::DeviceExt;

    fn full_crop(width: u32, height: u32) -> [f32; 4] {
        [0.0, 0.0, width as f32, height as f32]
    }

    #[test]
    fn half_preview_keeps_1080p_and_scales_4k() {
        let target = [HALF_PREVIEW.0 as f32, HALF_PREVIEW.1 as f32];
        assert_eq!(
            preview_nv12_output_size(1920, 1080, full_crop(1920, 1080), target, [0.0; 2], false),
            (1920, 1080)
        );
        assert_eq!(
            preview_nv12_output_size(3840, 2160, full_crop(3840, 2160), target, [0.0; 2], false),
            HALF_PREVIEW
        );
        let full_groups = (3840u32.div_ceil(8)) * (2160u32.div_ceil(8));
        let preview_groups = (HALF_PREVIEW.0.div_ceil(8)) * (HALF_PREVIEW.1.div_ceil(8));
        assert!(
            full_groups / preview_groups >= 9,
            "4K workgroups {full_groups} vs preview {preview_groups}"
        );
    }

    #[test]
    fn preview_requires_pixel_aligned_crop_and_target() {
        let size = |left, width, x| {
            preview_nv12_output_size(
                384,
                192,
                [left, 0.0, left + width, 192.0],
                [64.0, 48.0],
                [x, 0.0],
                false,
            )
        };
        assert_eq!(size(4.0, 256.0, -2.0), (96, 48));
        assert_eq!(size(1.0, 256.0, -2.0), (384, 192));
        assert_eq!(size(4.0, 256.0, -2.5), (384, 192));
        assert_eq!(size(0.0, 255.0, 0.0), (384, 192));
    }

    #[test]
    fn full_res_zoom_blur_and_near_one_to_one_stay_full_size() {
        let target = [HALF_PREVIEW.0 as f32, HALF_PREVIEW.1 as f32];
        assert_eq!(
            preview_nv12_output_size(
                1920,
                1080,
                full_crop(1920, 1080),
                [1920.0, 1080.0],
                [0.0; 2],
                false
            ),
            (1920, 1080)
        );
        // A 1:1 zoom of a 1248-wide crop drawn at the Half preview.
        let crop = [0.0, 0.0, target[0], target[1]];
        assert_eq!(
            preview_nv12_output_size(3840, 2160, crop, target, [0.0; 2], false),
            (3840, 2160)
        );
        assert_eq!(
            preview_nv12_output_size(3840, 2160, full_crop(3840, 2160), target, [0.0; 2], true),
            (3840, 2160)
        );
    }

    #[test]
    fn truncated_planes_use_full_cpu_conversion() {
        let y = [160; 25];
        let uv = [192; 18];
        for (y, uv) in [(&y[..24], &uv[..]), (&y[..], &uv[..17])] {
            let mut full = [0; 100];
            crate::cpu_yuv::nv12_to_rgba_with_matrix(
                y,
                uv,
                5,
                5,
                5,
                6,
                &mut full,
                YuvMatrix::Bt709,
            );
            let mut expected = [0; 16];
            filter_rgba_like_composite(&full, 5, 5, 2, 2, &mut expected);
            let mut preview = [0; 16];
            nv12_to_rgba_scaled(y, uv, 5, 5, 5, 6, 2, 2, &mut preview, YuvMatrix::Bt709);
            assert_eq!(preview, expected);
        }
    }

    #[test]
    fn preview_filter_matches_convert_then_composite_filter() {
        for (src_w, src_h, dst_w, dst_h, label) in [
            (1920, 1080, HALF_PREVIEW.0, HALF_PREVIEW.1, "1080p"),
            (3840, 2160, HALF_PREVIEW.0, HALF_PREVIEW.1, "4k"),
        ] {
            let (y, uv) = patterned_nv12(src_w, src_h);
            let full = point_rgba(&y, &uv, src_w, src_h, src_w, src_w, YuvMatrix::Bt709);
            let mut current = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
            filter_rgba_like_composite(&full, src_w, src_h, dst_w, dst_h, &mut current);
            let mut preview = vec![0u8; current.len()];
            nv12_to_rgba_scaled(
                &y,
                &uv,
                src_w,
                src_h,
                src_w,
                src_w,
                dst_w,
                dst_h,
                &mut preview,
                YuvMatrix::Bt709,
            );
            let delta = compare_rgba(&current, &preview, dst_w, dst_h);
            eprintln!(
                "{label} cpu preview vs convert-then-filter: psnr={:.2} ssim={:.4} max={}",
                delta.psnr, delta.ssim, delta.max_abs
            );
            assert!(
                delta.psnr >= 40.0 && delta.ssim >= 0.98 && delta.max_abs <= 3,
                "{label}: psnr {:.2} ssim {:.4} max {}",
                delta.psnr,
                delta.ssim,
                delta.max_abs
            );
        }
    }

    #[test]
    fn gpu_preview_matches_full_composite_for_1080p_and_4k() {
        let Some(gpu) = gpu_device(false).or_else(|| gpu_device(true)) else {
            eprintln!("no wgpu adapter, skipping NV12 preview image comparison");
            return;
        };
        eprintln!("NV12 preview comparison adapter: {}", gpu.info.name);
        let pipeline = crate::composite_frame::CompositeVideoFramePipeline::new(&gpu.device);
        let mut converter = crate::yuv_converter::YuvToRgbaConverter::new(&gpu.device);
        converter.set_matrix(YuvMatrix::Bt709);
        for (src_w, src_h, label) in [(1920, 1080, "1080p"), (3840, 2160, "4k")] {
            let (y, uv) = patterned_nv12(src_w, src_h);
            let (dst_w, dst_h) = HALF_PREVIEW;
            converter.set_preview_dst(None);
            converter
                .convert_nv12(&gpu.device, &gpu.queue, &y, &uv, src_w, src_h, src_w, src_w)
                .expect("full convert");
            let output = composite_target(&gpu, dst_w, dst_h);
            let draw = |converter: &crate::yuv_converter::YuvToRgbaConverter, w, h| {
                let frame = CompositeVideoFramePipeline::create_frame_texture(&gpu.device, w, h);
                copy_region(&gpu, converter.output_texture().unwrap(), &frame);
                composite(
                    &gpu,
                    &pipeline,
                    &frame,
                    &output,
                    [src_w as f32, src_h as f32],
                );
                read_region(&gpu, &output, dst_w, dst_h)
            };
            let current = draw(&converter, src_w, src_h);
            converter.set_preview_dst(Some((dst_w, dst_h)));
            converter
                .convert_nv12(&gpu.device, &gpu.queue, &y, &uv, src_w, src_h, src_w, src_w)
                .expect("preview convert");
            let preview = draw(&converter, dst_w, dst_h);
            let (current_in, w, h) = interior(&current, dst_w, dst_h, 4);
            let (preview_in, _, _) = interior(&preview, dst_w, dst_h, 4);
            let delta = compare_rgba(&current_in, &preview_in, w, h);
            let full = compare_rgba(&current, &preview, dst_w, dst_h);
            if src_w == 3840 {
                assert!(
                    full.max_abs <= 3,
                    "4k including edges: max {}",
                    full.max_abs
                );
            }
            eprintln!(
                "{label} gpu preview vs full composite: interior psnr={:.2} ssim={:.4} max={} full psnr={:.2} max={}",
                delta.psnr, delta.ssim, delta.max_abs, full.psnr, full.max_abs
            );
            assert!(
                delta.psnr >= 40.0 && delta.ssim >= 0.98 && delta.max_abs <= 3,
                "{label}: psnr {:.2} ssim {:.4} max {}",
                delta.psnr,
                delta.ssim,
                delta.max_abs
            );
        }
    }

    fn parent_full_conversion(gpu: &Gpu, width: u32, height: u32, y: &[u8], uv: &[u8]) -> Vec<u8> {
        let descriptor = |width, height, format, usage| wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        };
        let plane = |width, height, format, bytes: &[u8]| {
            gpu.device
                .create_texture_with_data(
                    &gpu.queue,
                    &descriptor(width, height, format, wgpu::TextureUsages::TEXTURE_BINDING),
                    wgpu::util::TextureDataOrder::LayerMajor,
                    bytes,
                )
                .create_view(&Default::default())
        };
        let y = plane(width, height, wgpu::TextureFormat::R8Unorm, y);
        let uv = plane(
            width.div_ceil(2),
            height.div_ceil(2),
            wgpu::TextureFormat::Rg8Unorm,
            uv,
        );
        let output = gpu.device.create_texture(&descriptor(
            width,
            height,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
        ));
        let view = output.create_view(&Default::default());
        let module = gpu
            .device
            .create_shader_module(wgpu::include_wgsl!("tests/nv12_full_reference.wgsl"));
        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[
                        ("RV", 1.792741),
                        ("GU", 0.213249),
                        ("GV", 0.532909),
                        ("BU", 2.112402),
                    ],
                    ..Default::default()
                },
                cache: None,
            });
        let entries = [(0, &y), (1, &uv), (2, &view)].map(|(binding, view)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        });
        let bindings = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
        gpu.queue.submit([encoder.finish()]);
        read_region(gpu, &output, width, height)
    }

    #[test]
    fn one_to_one_stays_byte_identical_when_preview_is_unset() {
        let Some(gpu) = gpu_device(false).or_else(|| gpu_device(true)) else {
            eprintln!("no wgpu adapter, skipping NV12 1:1 identity");
            return;
        };
        let mut converter = crate::yuv_converter::YuvToRgbaConverter::new(&gpu.device);
        converter.set_matrix(YuvMatrix::Bt709);
        let (width, height) = (128, 72);
        let (y, uv) = patterned_nv12(width, height);
        let read = |converter: &crate::yuv_converter::YuvToRgbaConverter, gpu: &Gpu| {
            read_region(
                gpu,
                converter.output_texture().expect("output"),
                width,
                height,
            )
        };
        converter.set_preview_dst(None);
        converter
            .convert_nv12(
                &gpu.device,
                &gpu.queue,
                &y,
                &uv,
                width,
                height,
                width,
                width,
            )
            .unwrap();
        let baseline = parent_full_conversion(&gpu, width, height, &y, &uv);
        assert_eq!(read(&converter, &gpu), baseline);
        converter.set_preview_dst(Some((width, height)));
        converter
            .convert_nv12(
                &gpu.device,
                &gpu.queue,
                &y,
                &uv,
                width,
                height,
                width,
                width,
            )
            .unwrap();
        assert_eq!(read(&converter, &gpu), baseline);
        converter.set_preview_dst(Some((64, 36)));
        converter
            .convert_nv12(
                &gpu.device,
                &gpu.queue,
                &y,
                &uv,
                width,
                height,
                width,
                width,
            )
            .unwrap();
        converter.set_preview_dst(None);
        converter
            .convert_nv12(
                &gpu.device,
                &gpu.queue,
                &y,
                &uv,
                width,
                height,
                width,
                width,
            )
            .unwrap();
        assert_eq!(read(&converter, &gpu), baseline);
    }

    /// Warmup 5, n=31, median. Ignored so a normal test run stays a correctness
    /// check. `cargo test -p cap-rendering --release nv12_preview::tests::nv12_preview_convert_bench -- --ignored --exact`
    #[test]
    #[ignore]
    fn nv12_preview_convert_bench() {
        let Some(gpu) = gpu_device(false).or_else(|| gpu_device(true)) else {
            eprintln!("no wgpu adapter, no NV12 preview timing");
            return;
        };
        eprintln!("NV12 preview bench adapter: {}", gpu.info.name);
        let mut converter = crate::yuv_converter::YuvToRgbaConverter::new(&gpu.device);
        converter.set_matrix(YuvMatrix::Bt709);
        let pipeline = CompositeVideoFramePipeline::new_for_editor(&gpu.device, &gpu.info);
        bench_source(&gpu, &mut converter, &pipeline, 1920, 1080, "1080p");
        bench_source(&gpu, &mut converter, &pipeline, 3840, 2160, "4k");
    }

    fn bench_source(
        gpu: &Gpu,
        converter: &mut crate::yuv_converter::YuvToRgbaConverter,
        pipeline: &crate::composite_frame::CompositeVideoFramePipeline,
        src_w: u32,
        src_h: u32,
        label: &str,
    ) {
        let (y, uv) = patterned_nv12(src_w, src_h);
        let (dst_w, dst_h) = HALF_PREVIEW;
        let selected = preview_nv12_output_size(
            src_w,
            src_h,
            full_crop(src_w, src_h),
            [dst_w as f32, dst_h as f32],
            [0.0; 2],
            crate::composite_frame::editor_plain_pipeline_enabled(&gpu.info),
        );
        let preview = (selected != (src_w, src_h)).then_some(selected);
        let cpu = crate::is_software_wgpu_adapter(&gpu.info);
        let backend = if cpu { "CPU" } else { "GPU" };
        eprintln!(
            "{label} editor selected {backend} conversion at {}x{}",
            selected.0, selected.1
        );
        let output = composite_target(gpu, dst_w, dst_h);
        let mut samples = |preview: Option<(u32, u32)>, draw: bool| -> f64 {
            converter.set_preview_dst(preview);
            let (w, h) = converter.output_extent(src_w, src_h);
            let frame = CompositeVideoFramePipeline::create_frame_texture(&gpu.device, w, h);
            let mut once = || {
                let start = std::time::Instant::now();
                if cpu {
                    converter.convert_nv12_cpu(
                        &gpu.device,
                        &gpu.queue,
                        &y,
                        &uv,
                        src_w,
                        src_h,
                        src_w,
                        src_w,
                    )
                } else {
                    converter.convert_nv12(
                        &gpu.device,
                        &gpu.queue,
                        &y,
                        &uv,
                        src_w,
                        src_h,
                        src_w,
                        src_w,
                    )
                }
                .unwrap();
                if draw {
                    copy_region(gpu, converter.output_texture().unwrap(), &frame);
                    composite(gpu, pipeline, &frame, &output, [src_w as f32, src_h as f32]);
                }
                gpu.device
                    .poll(wgpu::PollType::Wait)
                    .expect("wait for frame");
                start.elapsed()
            };
            for _ in 0..5 {
                let _elapsed = once();
            }
            let mut times = Vec::with_capacity(31);
            for _ in 0..31 {
                times.push(once());
            }
            times.sort();
            times[15].as_secs_f64() * 1_000.0
        };
        let full_ms = samples(None, false);
        let preview_ms = samples(preview, false);
        eprintln!(
            "{label} convert median n=31 warmup=5: full {full_ms:.3} ms, preview {preview_ms:.3} ms, speedup {:.2}x",
            full_ms / preview_ms
        );

        let full_frame_ms = samples(None, true);
        let preview_frame_ms = samples(preview, true);
        let pixels = read_region(gpu, &output, dst_w, dst_h);
        assert!(pixels.chunks_exact(4).any(|p| p[0] > 0 && p[3] == 255));
        eprintln!(
            "{label} convert+composite median n=31 warmup=5: full {full_frame_ms:.3} ms, preview {preview_frame_ms:.3} ms, speedup {:.2}x",
            full_frame_ms / preview_frame_ms
        );
    }

    struct Gpu {
        device: wgpu::Device,
        queue: wgpu::Queue,
        info: wgpu::AdapterInfo,
    }

    fn gpu_device(force_fallback: bool) -> Option<Gpu> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: force_fallback,
            compatible_surface: None,
        }))
        .ok()?;
        let info = adapter.get_info();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some(Gpu {
            device,
            queue,
            info,
        })
    }

    fn copy_region(gpu: &Gpu, source: &wgpu::Texture, texture: &wgpu::Texture) {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            source.as_image_copy(),
            texture.as_image_copy(),
            texture.size(),
        );
        gpu.queue.submit([encoder.finish()]);
    }

    fn composite(
        gpu: &Gpu,
        pipeline: &crate::composite_frame::CompositeVideoFramePipeline,
        frame: &wgpu::Texture,
        output: &wgpu::Texture,
        source_size: [f32; 2],
    ) {
        use crate::composite_frame::CompositeVideoFrameUniforms;
        let (out_w, out_h) = (output.width(), output.height());
        let uniforms = CompositeVideoFrameUniforms {
            output_size: [out_w as f32, out_h as f32],
            frame_size: [frame.width() as f32, frame.height() as f32],
            source_size,
            crop_bounds: full_crop(frame.width(), frame.height()),
            target_bounds: [0.0, 0.0, out_w as f32, out_h as f32],
            target_size: [out_w as f32, out_h as f32],
            rounding_px: 0.0,
            corner_radii: [0.0; 4],
            opacity: 1.0,
            ..Default::default()
        };
        let buffer = uniforms.to_buffer(&gpu.device);
        let frame_view = frame.create_view(&Default::default());
        let bind_group = pipeline.bind_group(&gpu.device, &buffer, &frame_view);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let view = output.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipeline.pipeline_for(&uniforms));
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn composite_target(gpu: &Gpu, out_w: u32, out_h: u32) -> wgpu::Texture {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: out_w,
                height: out_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    fn read_region(gpu: &Gpu, texture: &wgpu::Texture, width: u32, height: u32) -> Vec<u8> {
        let padded = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device
            .poll(wgpu::PollType::Wait)
            .expect("wait for readback");
        let mapped = readback.slice(..).get_mapped_range();
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height {
            let start = (row * padded) as usize;
            pixels.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
        }
        pixels
    }

    fn interior(rgba: &[u8], width: u32, height: u32, inset: u32) -> (Vec<u8>, u32, u32) {
        let inner_w = width - inset * 2;
        let inner_h = height - inset * 2;
        let mut out = Vec::with_capacity((inner_w * inner_h * 4) as usize);
        for y in inset..height - inset {
            let start = ((y * width + inset) * 4) as usize;
            out.extend_from_slice(&rgba[start..start + (inner_w * 4) as usize]);
        }
        (out, inner_w, inner_h)
    }

    fn patterned_nv12(width: u32, height: u32) -> (Vec<u8>, Vec<u8>) {
        let mut y = vec![16u8; (width * height) as usize];
        let mut uv = vec![128u8; (width * height / 2) as usize];
        for row in 0..height {
            for col in 0..width {
                let ramp = 16 + ((col * 200) / width.max(1)) as u8;
                let line = col % 23 == 0 || row % 29 == 0;
                y[(row * width + col) as usize] = if line { 16 } else { ramp };
            }
        }
        for row in 0..height / 2 {
            for col in 0..width / 2 {
                let block = (col * 4 / (width / 2).max(1)) % 4;
                let (cb, cr) = match block {
                    0 => (128, 128),
                    1 => (96, 160),
                    2 => (160, 96),
                    _ => (112, 144),
                };
                let i = (row * width + col * 2) as usize;
                uv[i] = cb;
                uv[i + 1] = cr;
            }
        }
        (y, uv)
    }
}
