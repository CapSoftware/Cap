use std::sync::OnceLock;

use cap_project::CursorEvents;
use rayon::prelude::*;

use crate::{
    CompositeVideoFrameUniforms, DecodedFrame, DecodedSegmentFrames, PixelFormat, ProjectUniforms,
    RenderVideoConstants, RendererLayers,
    cpu_yuv::YuvMatrix,
    frame_pipeline::{GpuOutputFormat, NV12BufferPool, Nv12RenderedFrame},
    layers::{
        Background, CpuCursorPlan, MAX_BACKGROUND_DIMENSION, clean_background_path,
        decode_background_rgba,
    },
    overlay_layers::OverlayLayers,
};

const CAP_SRC_NV12: u32 = 1;
const CAP_SRC_YUV420P: u32 = 2;
const CAP_SRC_RGBA: u32 = 3;

const CAP_BG_SOLID: u32 = 0;
const CAP_BG_GRADIENT: u32 = 1;
const CAP_BG_IMAGE: u32 = 2;

const CAP_RING_ROWS: usize = 16;
const BAND_ROWS: u32 = 32;

#[repr(C)]
struct CapFastBg {
    mode: u32,
    solid_rgba: [u8; 4],
    start_rgba: [f32; 4],
    end_rgba: [f32; 4],
    angle_deg: f32,
    image_rgba: *const u8,
    image_stride: u32,
}

#[repr(C)]
struct CapFastCard {
    format: u32,
    yuv_bt709: u32,
    src_w: u32,
    src_h: u32,
    plane0: *const u8,
    stride0: u32,
    plane1: *const u8,
    stride1: u32,
    plane2: *const u8,
    stride2: u32,

    crop_bounds: [f32; 4],
    target_bounds: [f32; 4],
    target_size: [f32; 2],
    frame_size: [f32; 2],
    rounding_px: f32,
    rounding_type: f32,
    corner_radii: [f32; 4],
    mirror_x: f32,
    shadow: f32,
    shadow_size: f32,
    shadow_opacity: f32,
    shadow_blur: f32,
    opacity: f32,
    border_enabled: f32,
    border_width: f32,
    border_color: [f32; 4],
}

#[repr(C)]
struct CapFastCursor {
    active: u32,
    rgba: *const u8,
    width: u32,
    height: u32,
    position_size: [f32; 4],
    screen_bounds: [f32; 4],
    opacity: f32,
    rotation_rad: f32,
    blur_uv: [f32; 2],
    path_kernel: u32,
}

unsafe extern "C" {
    fn cap_fast_composite_band_nv12(
        bg: *const CapFastBg,
        display_card: *const CapFastCard,
        camera_card: *const CapFastCard,
        cursor: *const CapFastCursor,
        out_w: u32,
        out_h: u32,
        y_start: u32,
        y_end: u32,
        dst_y: *mut u8,
        dst_uv: *mut u8,
        scratch: *mut u8,
    );

    #[allow(dead_code)]
    fn cap_fast_composite_band_rgba(
        bg: *const CapFastBg,
        display_card: *const CapFastCard,
        camera_card: *const CapFastCard,
        cursor: *const CapFastCursor,
        out_w: u32,
        out_h: u32,
        y_start: u32,
        y_end: u32,
        dst_rgba: *mut u8,
        dst_stride: u32,
        scratch: *mut u8,
    );

    fn cap_fast_render_gradient_noise_band(
        start_rgba: *const f32,
        end_rgba: *const f32,
        angle_deg: f32,
        noise_intensity: f32,
        noise_scale: f32,
        out_w: u32,
        out_h: u32,
        y_start: u32,
        y_end: u32,
        dst_rgba: *mut u8,
    );

    fn cap_fast_render_image_bg_band(
        src_rgba: *const u8,
        src_w: u32,
        src_h: u32,
        x_inset: f32,
        y_inset: f32,
        out_w: u32,
        out_h: u32,
        y_start: u32,
        y_end: u32,
        dst_rgba: *mut u8,
    );
}

pub(crate) fn enabled_for_adapter(is_software_adapter: bool) -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    static FORCED: OnceLock<bool> = OnceLock::new();

    if *DISABLED.get_or_init(|| {
        std::env::var("CAP_DISABLE_C_COMPOSITOR")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }) {
        return false;
    }
    if *FORCED.get_or_init(|| {
        std::env::var("CAP_FORCE_C_COMPOSITOR")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }) {
        return true;
    }
    is_software_adapter
}

#[derive(PartialEq, Eq)]
enum CachedBgKey {
    NoisyGradient {
        start: [u32; 4],
        end: [u32; 4],
        angle: u32,
        noise_intensity: u32,
        noise_scale: u32,
        out_size: (u32, u32),
    },
    Image {
        path: String,
        out_size: (u32, u32),
    },
}

struct CachedBg {
    key: CachedBgKey,
    rgba: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct CpuCompositor {
    cached_bg: Option<CachedBg>,
    resolved_image_path: Option<(String, Option<String>)>,
}

struct SendNv12Job {
    bg: *const CapFastBg,
    display_card: *const CapFastCard,
    camera_card: *const CapFastCard,
    cursor: *const CapFastCursor,
    out_w: u32,
    out_h: u32,
    dst_y: *mut u8,
    dst_uv: *mut u8,
    scratch_bytes: usize,
}

unsafe impl Sync for SendNv12Job {}

struct SendRgbaTarget {
    ptr: *mut u8,
}

unsafe impl Sync for SendRgbaTarget {}

fn f32_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn card_is_eligible(u: &CompositeVideoFrameUniforms) -> bool {
    let blur_active = u.motion_blur_params[0] >= 0.5 && u.motion_blur_params[1] >= 0.001;
    let grade_active = u.grain_params[2] >= 0.5;
    let enhance_active = u.enhance_params[0] > 0.0 || u.enhance_params[1] >= 0.5;
    let preserve_alpha = u.preserve_source_alpha > 0.5;
    !blur_active
        && !grade_active
        && !enhance_active
        && !preserve_alpha
        && u.frame_size[0] > 0.0
        && u.frame_size[1] > 0.0
        && u.target_size[0] > 0.0
        && u.target_size[1] > 0.0
}

fn build_card(frame: &DecodedFrame, u: &CompositeVideoFrameUniforms) -> Option<CapFastCard> {
    if !card_is_eligible(u) {
        return None;
    }
    let src_w = frame.width();
    let src_h = frame.height();
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let yuv_bt709 = u32::from(frame.matrix() == YuvMatrix::Bt709);

    let (format, plane0, stride0, plane1, stride1, plane2, stride2) = match frame.format() {
        PixelFormat::Nv12 => {
            let y_stride = frame.y_stride();
            let uv_stride = frame.uv_stride();
            let y_plane = frame.y_plane()?;
            let uv_plane = frame.uv_plane()?;
            let uv_h = src_h.div_ceil(2) as usize;
            let min_y = (y_stride as usize).checked_mul(src_h as usize)?;
            let min_uv = (uv_stride as usize).checked_mul(uv_h)?;
            if y_stride < src_w
                || uv_stride < src_w.div_ceil(2) * 2
                || y_plane.len() < min_y
                || uv_plane.len() < min_uv
            {
                return None;
            }
            (
                CAP_SRC_NV12,
                y_plane.as_ptr(),
                y_stride,
                uv_plane.as_ptr(),
                uv_stride,
                std::ptr::null(),
                0,
            )
        }
        PixelFormat::Yuv420p => {
            let y_stride = frame.y_stride();
            let uv_stride = frame.uv_stride();
            let y_plane = frame.y_plane()?;
            let u_plane = frame.u_plane()?;
            let v_plane = frame.v_plane()?;
            let uv_h = src_h.div_ceil(2) as usize;
            let min_y = (y_stride as usize).checked_mul(src_h as usize)?;
            let min_uv = (uv_stride as usize).checked_mul(uv_h)?;
            if y_stride < src_w
                || uv_stride < src_w.div_ceil(2)
                || y_plane.len() < min_y
                || u_plane.len() < min_uv
                || v_plane.len() < min_uv
            {
                return None;
            }
            (
                CAP_SRC_YUV420P,
                y_plane.as_ptr(),
                y_stride,
                u_plane.as_ptr(),
                uv_stride,
                v_plane.as_ptr(),
                uv_stride,
            )
        }
        PixelFormat::Rgba => {
            let stride = src_w.checked_mul(4)?;
            let data = frame.data();
            let min_bytes = (stride as usize).checked_mul(src_h as usize)?;
            if data.len() < min_bytes {
                return None;
            }
            (
                CAP_SRC_RGBA,
                data.as_ptr(),
                stride,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
            )
        }
    };

    Some(CapFastCard {
        format,
        yuv_bt709,
        src_w,
        src_h,
        plane0,
        stride0,
        plane1,
        stride1,
        plane2,
        stride2,
        crop_bounds: u.crop_bounds,
        target_bounds: u.target_bounds,
        target_size: u.target_size,
        frame_size: u.frame_size,
        rounding_px: u.rounding_px,
        rounding_type: u.rounding_type,
        corner_radii: u.corner_radii,
        mirror_x: u.mirror_x,
        shadow: u.shadow,
        shadow_size: u.shadow_size,
        shadow_opacity: u.shadow_opacity,
        shadow_blur: u.shadow_blur,
        opacity: u.opacity,
        border_enabled: u.border_enabled,
        border_width: u.border_width,
        border_color: u.border_color,
    })
}

fn ring_scratch_bytes(card: &Option<CapFastCard>) -> usize {
    match card {
        Some(c) if c.format == CAP_SRC_NV12 || c.format == CAP_SRC_YUV420P => {
            CAP_RING_ROWS * (c.src_w as usize) * 4
        }
        _ => 0,
    }
}

impl CpuCompositor {
    fn resolve_background(&mut self, uniforms: &ProjectUniforms) -> Option<CapFastBg> {
        let (out_w, out_h) = uniforms.output_size;
        if uniforms.black_background {
            return Some(CapFastBg {
                mode: CAP_BG_SOLID,
                solid_rgba: [0, 0, 0, 255],
                start_rgba: [0.0; 4],
                end_rgba: [0.0; 4],
                angle_deg: 0.0,
                image_rgba: std::ptr::null(),
                image_stride: 0,
            });
        }

        let source = &uniforms.project.background.source;
        let bg = match source {
            cap_project::BackgroundSource::Image { path: Some(path) }
            | cap_project::BackgroundSource::Wallpaper { path: Some(path) }
                if !path.is_empty() =>
            {
                let resolved = match &self.resolved_image_path {
                    Some((cached, resolved)) if cached == path => resolved.clone(),
                    _ => {
                        let resolved = clean_background_path(path);
                        self.resolved_image_path = Some((path.clone(), resolved.clone()));
                        resolved
                    }
                };
                match resolved {
                    Some(path) => Background::Image { path },
                    None => Background::Color([1.0, 1.0, 1.0, 1.0]),
                }
            }
            _ => Background::from_source(source.clone(), false),
        };

        match bg {
            Background::AnimatedGradient(_) => None,
            Background::Color(c) => Some(CapFastBg {
                mode: CAP_BG_SOLID,
                solid_rgba: [
                    f32_to_u8(c[0]),
                    f32_to_u8(c[1]),
                    f32_to_u8(c[2]),
                    f32_to_u8(c[3]),
                ],
                start_rgba: c,
                end_rgba: c,
                angle_deg: 0.0,
                image_rgba: std::ptr::null(),
                image_stride: 0,
            }),
            Background::Gradient(g) if g.noise_intensity <= 0.0 => Some(CapFastBg {
                mode: CAP_BG_GRADIENT,
                solid_rgba: [0, 0, 0, 255],
                start_rgba: g.start,
                end_rgba: g.end,
                angle_deg: g.angle,
                image_rgba: std::ptr::null(),
                image_stride: 0,
            }),
            Background::Gradient(g) => {
                let key = CachedBgKey::NoisyGradient {
                    start: g.start.map(f32::to_bits),
                    end: g.end.map(f32::to_bits),
                    angle: g.angle.to_bits(),
                    noise_intensity: g.noise_intensity.to_bits(),
                    noise_scale: g.noise_scale.to_bits(),
                    out_size: (out_w, out_h),
                };
                if self.cached_bg.as_ref().is_none_or(|c| c.key != key) {
                    let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
                    let target = SendRgbaTarget {
                        ptr: rgba.as_mut_ptr(),
                    };
                    let band_count = out_h.div_ceil(BAND_ROWS);
                    (0..band_count).into_par_iter().for_each(|band| {
                        let y0 = band * BAND_ROWS;
                        let y1 = (y0 + BAND_ROWS).min(out_h);
                        unsafe {
                            cap_fast_render_gradient_noise_band(
                                g.start.as_ptr(),
                                g.end.as_ptr(),
                                g.angle,
                                g.noise_intensity,
                                g.noise_scale,
                                out_w,
                                out_h,
                                y0,
                                y1,
                                target.ptr,
                            );
                        }
                    });
                    self.cached_bg = Some(CachedBg { key, rgba });
                }
                let cached = self.cached_bg.as_ref().unwrap();
                Some(CapFastBg {
                    mode: CAP_BG_IMAGE,
                    solid_rgba: [0, 0, 0, 255],
                    start_rgba: [0.0; 4],
                    end_rgba: [0.0; 4],
                    angle_deg: 0.0,
                    image_rgba: cached.rgba.as_ptr(),
                    image_stride: out_w * 4,
                })
            }
            Background::Image { path } => {
                let key = CachedBgKey::Image {
                    path: path.clone(),
                    out_size: (out_w, out_h),
                };
                if self.cached_bg.as_ref().is_none_or(|c| c.key != key) {
                    let Ok((src_rgba, src_w, src_h)) =
                        decode_background_rgba(&path, MAX_BACKGROUND_DIMENSION)
                    else {
                        return Some(CapFastBg {
                            mode: CAP_BG_SOLID,
                            solid_rgba: [255, 255, 255, 255],
                            start_rgba: [1.0; 4],
                            end_rgba: [1.0; 4],
                            angle_deg: 0.0,
                            image_rgba: std::ptr::null(),
                            image_stride: 0,
                        });
                    };
                    if src_w == 0 || src_h == 0 {
                        return None;
                    }
                    let output_ar = out_h as f32 / out_w as f32;
                    let image_ar = src_h as f32 / src_w as f32;
                    let y_inset = if output_ar < image_ar {
                        ((image_ar - output_ar) / 2.0) / image_ar
                    } else {
                        0.0
                    };
                    let x_inset = if output_ar > image_ar {
                        let o = 1.0 / output_ar;
                        let i = 1.0 / image_ar;
                        ((i - o) / 2.0) / i
                    } else {
                        0.0
                    };

                    let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
                    let target = SendRgbaTarget {
                        ptr: rgba.as_mut_ptr(),
                    };
                    let src_ptr = src_rgba.as_ptr() as usize;
                    let band_count = out_h.div_ceil(BAND_ROWS);
                    (0..band_count).into_par_iter().for_each(|band| {
                        let y0 = band * BAND_ROWS;
                        let y1 = (y0 + BAND_ROWS).min(out_h);
                        unsafe {
                            cap_fast_render_image_bg_band(
                                src_ptr as *const u8,
                                src_w,
                                src_h,
                                x_inset,
                                y_inset,
                                out_w,
                                out_h,
                                y0,
                                y1,
                                target.ptr,
                            );
                        }
                    });
                    self.cached_bg = Some(CachedBg { key, rgba });
                }
                let cached = self.cached_bg.as_ref().unwrap();
                Some(CapFastBg {
                    mode: CAP_BG_IMAGE,
                    solid_rgba: [0, 0, 0, 255],
                    start_rgba: [0.0; 4],
                    end_rgba: [0.0; 4],
                    angle_deg: 0.0,
                    image_rgba: cached.rgba.as_ptr(),
                    image_stride: out_w * 4,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_render_nv12(
        &mut self,
        constants: &RenderVideoConstants,
        segment_frames: &DecodedSegmentFrames,
        uniforms: &ProjectUniforms,
        cursor_events: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
        nv12_pool: &NV12BufferPool,
    ) -> Option<Nv12RenderedFrame> {
        let (out_w, out_h) = uniforms.output_size;
        if out_w < 2 || out_h < 2 || !out_w.is_multiple_of(2) || !out_h.is_multiple_of(2) {
            return None;
        }
        if constants.options.preserve_screen_alpha
            || uniforms.project.background.blur > 0.0
            || uniforms.screen_color_grade.is_active()
            || uniforms.frame_chrome.is_some()
            || uniforms.notch.is_some()
            || uniforms.camera3d.is_some()
            || !uniforms.click_ripples.is_empty()
            || !uniforms.audio_visualizer.is_empty()
            || !uniforms.masks.is_empty()
            || !uniforms.shapes.is_empty()
            || uniforms.camera_background_effect_mode().is_some()
            || uniforms.scene.is_transitioning_camera_only()
            || OverlayLayers::validate_omission(&uniforms.project, !uniforms.texts.is_empty())
                .is_err()
        {
            return None;
        }

        let effective_render_display = render_display && !uniforms.timeline_tail;
        let should_render_screen = effective_render_display
            && uniforms.scene.should_render_screen()
            && uniforms.display.opacity > 0.001;

        let display_card = if should_render_screen {
            let screen_frame = segment_frames.screen_frame.as_ref()?;
            Some(build_card(screen_frame, &uniforms.display)?)
        } else {
            None
        };

        let camera_picture = if uniforms.camera_is_picture {
            constants.camera_picture(&uniforms.project)
        } else {
            None
        };
        let has_camera = segment_frames.segment_has_camera || camera_picture.is_some();
        let should_render_camera = effective_render_display
            && has_camera
            && uniforms.scene.should_render_camera()
            && uniforms.scene.regular_camera_transition_opacity() > 0.01
            && uniforms.camera.is_some();

        let camera_card = if should_render_camera {
            let cam_uniforms = uniforms.camera?;
            let cam_frame = if let Some(picture) = camera_picture.as_ref() {
                picture
            } else {
                constants.options.camera_size?;
                segment_frames.camera_frame.as_ref()?
            };
            Some(build_card(cam_frame, &cam_uniforms)?)
        } else {
            None
        };

        let should_render_cursor = if effective_render_display {
            uniforms.scene.should_render_screen()
        } else {
            true
        };
        let cursor_plan = if should_render_cursor {
            match layers.cursor_mut() {
                Some(cursor_layer) => {
                    cursor_layer.prepare_cpu(segment_frames, cursor_events, uniforms, constants)
                }
                None => CpuCursorPlan::Hidden,
            }
        } else {
            CpuCursorPlan::Hidden
        };
        let cursor_c = match cursor_plan {
            CpuCursorPlan::Hidden => CapFastCursor {
                active: 0,
                rgba: std::ptr::null(),
                width: 0,
                height: 0,
                position_size: [0.0; 4],
                screen_bounds: [0.0; 4],
                opacity: 0.0,
                rotation_rad: 0.0,
                blur_uv: [0.0; 2],
                path_kernel: 0,
            },
            CpuCursorPlan::Unsupported => return None,
            CpuCursorPlan::Eligible {
                position_size,
                screen_bounds,
                opacity,
                rotation_rad,
                blur_uv,
                path_kernel,
                rgba,
                width,
                height,
            } => CapFastCursor {
                active: 1,
                rgba: rgba.as_ptr(),
                width,
                height,
                position_size,
                screen_bounds,
                opacity,
                rotation_rad,
                blur_uv,
                path_kernel: u32::from(path_kernel),
            },
        };

        let bg_c = self.resolve_background(uniforms)?;

        let y_plane_size = (out_w as usize) * (out_h as usize);
        let uv_plane_size = (out_w as usize) * ((out_h as usize) / 2);
        let nv12_size = y_plane_size + uv_plane_size;
        let mut nv12_buf = nv12_pool.acquire(nv12_size);
        // SAFETY: every byte of `y_plane_size + uv_plane_size` is written by the
        // horizontal bands covering `0..out_h` (with even `out_w`, `out_h`).
        nv12_buf.reserve(nv12_size.saturating_sub(nv12_buf.len()));
        #[allow(clippy::uninit_vec)]
        unsafe {
            nv12_buf.set_len(nv12_size);
        }

        let scratch_bytes = 2 * (out_w as usize) * 4
            + ring_scratch_bytes(&display_card)
            + ring_scratch_bytes(&camera_card);
        let job = SendNv12Job {
            bg: &bg_c,
            display_card: display_card
                .as_ref()
                .map_or(std::ptr::null(), |c| c as *const CapFastCard),
            camera_card: camera_card
                .as_ref()
                .map_or(std::ptr::null(), |c| c as *const CapFastCard),
            cursor: &cursor_c,
            out_w,
            out_h,
            dst_y: nv12_buf.as_mut_ptr(),
            dst_uv: unsafe { nv12_buf.as_mut_ptr().add(y_plane_size) },
            scratch_bytes,
        };

        let band_count = out_h.div_ceil(BAND_ROWS);
        (0..band_count).into_par_iter().for_each_init(
            || vec![0u8; job.scratch_bytes],
            |scratch, band| {
                let y0 = band * BAND_ROWS;
                let y1 = (y0 + BAND_ROWS).min(job.out_h);
                unsafe {
                    cap_fast_composite_band_nv12(
                        job.bg,
                        job.display_card,
                        job.camera_card,
                        job.cursor,
                        job.out_w,
                        job.out_h,
                        y0,
                        y1,
                        job.dst_y,
                        job.dst_uv,
                        scratch.as_mut_ptr(),
                    );
                }
            },
        );

        let target_time_ns =
            (uniforms.frame_number as u64 * 1_000_000_000) / uniforms.frame_rate.max(1) as u64;

        Some(Nv12RenderedFrame {
            data: nv12_pool.wrap(nv12_buf),
            width: out_w,
            height: out_h,
            y_stride: out_w,
            frame_number: uniforms.frame_number,
            target_time_ns,
            format: GpuOutputFormat::Nv12,
            #[cfg(target_os = "macos")]
            surface: None,
            #[cfg(target_os = "linux")]
            gpu: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu_yuv;

    #[test]
    fn direct_c_nv12_compositor_matches_rgba_plus_cpu_yuv() {
        let out_w = 640u32;
        let out_h = 360u32;
        let src_w = 640u32;
        let src_h = 360u32;

        let mut nv12_src = vec![0u8; (src_w * src_h * 3 / 2) as usize];
        for y in 0..src_h {
            for x in 0..src_w {
                nv12_src[(y * src_w + x) as usize] = (16 + ((x + y) % 219)) as u8;
            }
        }
        let y_len = (src_w * src_h) as usize;
        for cy in 0..(src_h / 2) {
            for cx in 0..(src_w / 2) {
                let idx = y_len + (cy * src_w + cx * 2) as usize;
                nv12_src[idx] = (80 + (cx % 96)) as u8;
                nv12_src[idx + 1] = (90 + (cy % 96)) as u8;
            }
        }

        let bg = CapFastBg {
            mode: CAP_BG_GRADIENT,
            solid_rgba: [0, 0, 0, 255],
            start_rgba: [0.1, 0.2, 0.7, 1.0],
            end_rgba: [0.9, 0.3, 0.2, 1.0],
            angle_deg: 135.0,
            image_rgba: std::ptr::null(),
            image_stride: 0,
        };
        let card = CapFastCard {
            format: CAP_SRC_NV12,
            yuv_bt709: 1,
            src_w,
            src_h,
            plane0: nv12_src.as_ptr(),
            stride0: src_w,
            plane1: unsafe { nv12_src.as_ptr().add(y_len) },
            stride1: src_w,
            plane2: std::ptr::null(),
            stride2: 0,
            crop_bounds: [0.0, 0.0, src_w as f32, src_h as f32],
            target_bounds: [40.0, 22.0, 600.0, 338.0],
            target_size: [560.0, 316.0],
            frame_size: [src_w as f32, src_h as f32],
            rounding_px: 18.0,
            rounding_type: 1.0,
            corner_radii: [1.0; 4],
            mirror_x: 0.0,
            shadow: 40.0,
            shadow_size: 20.0,
            shadow_opacity: 40.0,
            shadow_blur: 20.0,
            opacity: 1.0,
            border_enabled: 1.0,
            border_width: 2.0,
            border_color: [1.0, 1.0, 1.0, 0.6],
        };
        let cursor = CapFastCursor {
            active: 0,
            rgba: std::ptr::null(),
            width: 0,
            height: 0,
            position_size: [0.0; 4],
            screen_bounds: [0.0; 4],
            opacity: 0.0,
            rotation_rad: 0.0,
            blur_uv: [0.0; 2],
            path_kernel: 0,
        };

        let scratch_len = 2 * (out_w as usize) * 4 + CAP_RING_ROWS * (src_w as usize) * 4;
        let mut scratch = vec![0u8; scratch_len];
        let mut rgba = vec![0u8; (out_w * out_h * 4) as usize];
        let mut nv12_direct = vec![0u8; (out_w * out_h * 3 / 2) as usize];
        let mut nv12_from_rgba = vec![0u8; (out_w * out_h * 3 / 2) as usize];

        unsafe {
            cap_fast_composite_band_rgba(
                &bg,
                &card,
                std::ptr::null(),
                &cursor,
                out_w,
                out_h,
                0,
                out_h,
                rgba.as_mut_ptr(),
                out_w * 4,
                scratch.as_mut_ptr(),
            );
            cap_fast_composite_band_nv12(
                &bg,
                &card,
                std::ptr::null(),
                &cursor,
                out_w,
                out_h,
                0,
                out_h,
                nv12_direct.as_mut_ptr(),
                nv12_direct.as_mut_ptr().add((out_w * out_h) as usize),
                scratch.as_mut_ptr(),
            );
        }

        cpu_yuv::rgba_to_nv12(
            &rgba,
            (out_w * 4) as usize,
            out_w as usize,
            out_h as usize,
            &mut nv12_from_rgba,
        );
        assert_eq!(nv12_direct, nv12_from_rgba);
    }

    #[tokio::test]
    async fn cpu_compositor_matches_wgpu_nv12_render() {
        let Some(mut constants) = crate::tests::nv12_test_constants(true).await else {
            return;
        };
        let src_w = 320u32;
        let src_h = 180u32;
        let out_size = cap_project::XY::new(320u32, 180u32);
        constants.options.screen_size = out_size;

        let mut nv12_src = vec![0u8; (src_w * src_h * 3 / 2) as usize];
        for y in 0..src_h {
            for x in 0..src_w {
                nv12_src[(y * src_w + x) as usize] = (32 + ((x * 2 + y * 3) % 180)) as u8;
            }
        }
        let y_len = (src_w * src_h) as usize;
        for cy in 0..(src_h / 2) {
            for cx in 0..(src_w / 2) {
                let idx = y_len + (cy * src_w + cx * 2) as usize;
                nv12_src[idx] = (96 + (cx % 64)) as u8;
                nv12_src[idx + 1] = (96 + (cy % 64)) as u8;
            }
        }
        let decoded = DecodedFrame::new_nv12(nv12_src, src_w, src_h, src_w, src_w)
            .with_matrix(YuvMatrix::Bt709);

        let mut project = cap_project::ProjectConfiguration::default();
        project.background.source = cap_project::BackgroundSource::Gradient {
            from: [20, 40, 180],
            to: [220, 80, 60],
            angle: 135,
            noise_intensity: Some(0.0),
            noise_scale: None,
            relative_to: None,
        };
        project.background.padding = 8.0;
        project.background.rounding = 12.0;
        project.background.shadow = 35.0;
        project.cursor.hide = true;

        let cursor = CursorEvents {
            clicks: vec![],
            moves: vec![],
        };
        let frames = DecodedSegmentFrames {
            screen_size: out_size,
            screen_frame: Some(decoded),
            camera_frame: None,
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let zoom = crate::ZoomTransformTimeline::from_project(&project, &cursor, 1.0, out_size);
        let uniforms = ProjectUniforms::new(
            &constants,
            &std::sync::Arc::new(project),
            0,
            60,
            out_size,
            &cursor,
            &frames,
            1.0,
            &zoom,
        );

        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut cpu = CpuCompositor::default();
        let pool = NV12BufferPool::new(2);
        let cpu_frame = cpu
            .try_render_nv12(
                &constants,
                &frames,
                &uniforms,
                &cursor,
                true,
                &mut layers,
                &pool,
            )
            .expect("frame should be eligible for CPU compositor");

        let mut renderer = crate::FrameRenderer::new(&constants);
        let _ = renderer
            .render_nv12_software_path(frames, uniforms, &cursor, true, &mut layers)
            .await
            .expect("wgpu software render");
        let wgpu_frame = renderer
            .flush_gpu_pipeline_nv12()
            .await
            .expect("pending wgpu frame")
            .expect("wgpu frame readback");

        assert_eq!(cpu_frame.data.len(), wgpu_frame.data.len());
        let mut sum_sq = 0.0f64;
        let mut max_diff = 0u8;
        for (&a, &b) in cpu_frame.data.iter().zip(wgpu_frame.data.iter()) {
            let d = a.abs_diff(b);
            if d > max_diff {
                max_diff = d;
            }
            sum_sq += f64::from(d) * f64::from(d);
        }
        let mse = sum_sq / (cpu_frame.data.len() as f64);
        let psnr = if mse == 0.0 {
            99.0
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        };
        println!("C compositor vs wgpu NV12: PSNR={psnr:.2} dB, max_diff={max_diff}");
        assert!(
            psnr > 40.0,
            "PSNR too low: {psnr:.2} dB (max_diff={max_diff})"
        );
    }

    #[test]
    #[ignore]
    fn c_compositor_1080p_throughput_bench() {
        let out_w = 1920u32;
        let out_h = 1080u32;
        let src_w = 1920u32;
        let src_h = 1080u32;
        let cam_w = 1280u32;
        let cam_h = 720u32;

        let disp_nv12 = vec![128u8; (src_w * src_h * 3 / 2) as usize];
        let cam_nv12 = vec![128u8; (cam_w * cam_h * 3 / 2) as usize];
        let mut dst_nv12 = vec![0u8; (out_w * out_h * 3 / 2) as usize];

        let bg = CapFastBg {
            mode: CAP_BG_GRADIENT,
            solid_rgba: [0, 0, 0, 255],
            start_rgba: [0.1, 0.2, 0.7, 1.0],
            end_rgba: [0.9, 0.3, 0.2, 1.0],
            angle_deg: 135.0,
            image_rgba: std::ptr::null(),
            image_stride: 0,
        };
        let disp = CapFastCard {
            format: CAP_SRC_NV12,
            yuv_bt709: 1,
            src_w,
            src_h,
            plane0: disp_nv12.as_ptr(),
            stride0: src_w,
            plane1: unsafe { disp_nv12.as_ptr().add((src_w * src_h) as usize) },
            stride1: src_w,
            plane2: std::ptr::null(),
            stride2: 0,
            crop_bounds: [0.0, 0.0, src_w as f32, src_h as f32],
            target_bounds: [100.0, 56.0, 1820.0, 1024.0],
            target_size: [1720.0, 968.0],
            frame_size: [src_w as f32, src_h as f32],
            rounding_px: 20.0,
            rounding_type: 1.0,
            corner_radii: [1.0; 4],
            mirror_x: 0.0,
            shadow: 40.0,
            shadow_size: 20.0,
            shadow_opacity: 40.0,
            shadow_blur: 20.0,
            opacity: 1.0,
            border_enabled: 0.0,
            border_width: 0.0,
            border_color: [0.0; 4],
        };
        let cam = CapFastCard {
            format: CAP_SRC_NV12,
            yuv_bt709: 0,
            src_w: cam_w,
            src_h: cam_h,
            plane0: cam_nv12.as_ptr(),
            stride0: cam_w,
            plane1: unsafe { cam_nv12.as_ptr().add((cam_w * cam_h) as usize) },
            stride1: cam_w,
            plane2: std::ptr::null(),
            stride2: 0,
            crop_bounds: [0.0, 0.0, cam_w as f32, cam_h as f32],
            target_bounds: [1520.0, 740.0, 1840.0, 1020.0],
            target_size: [320.0, 280.0],
            frame_size: [cam_w as f32, cam_h as f32],
            rounding_px: 140.0,
            rounding_type: 0.0,
            corner_radii: [1.0; 4],
            mirror_x: 1.0,
            shadow: 30.0,
            shadow_size: 15.0,
            shadow_opacity: 35.0,
            shadow_blur: 15.0,
            opacity: 1.0,
            border_enabled: 0.0,
            border_width: 0.0,
            border_color: [0.0; 4],
        };
        let cursor = CapFastCursor {
            active: 0,
            rgba: std::ptr::null(),
            width: 0,
            height: 0,
            position_size: [0.0; 4],
            screen_bounds: [0.0; 4],
            opacity: 0.0,
            rotation_rad: 0.0,
            blur_uv: [0.0; 2],
            path_kernel: 0,
        };

        let scratch_bytes = 2 * (out_w as usize) * 4
            + CAP_RING_ROWS * (src_w as usize) * 4
            + CAP_RING_ROWS * (cam_w as usize) * 4;
        let y_len = (out_w * out_h) as usize;
        let job = SendNv12Job {
            bg: &bg,
            display_card: &disp,
            camera_card: &cam,
            cursor: &cursor,
            out_w,
            out_h,
            dst_y: dst_nv12.as_mut_ptr(),
            dst_uv: unsafe { dst_nv12.as_mut_ptr().add(y_len) },
            scratch_bytes,
        };

        let band_count = out_h.div_ceil(BAND_ROWS);
        let iters = 200u32;
        let start = std::time::Instant::now();
        for _ in 0..iters {
            (0..band_count).into_par_iter().for_each_init(
                || vec![0u8; job.scratch_bytes],
                |scratch, band| {
                    let y0 = band * BAND_ROWS;
                    let y1 = (y0 + BAND_ROWS).min(job.out_h);
                    unsafe {
                        cap_fast_composite_band_nv12(
                            job.bg,
                            job.display_card,
                            job.camera_card,
                            job.cursor,
                            job.out_w,
                            job.out_h,
                            y0,
                            y1,
                            job.dst_y,
                            job.dst_uv,
                            scratch.as_mut_ptr(),
                        );
                    }
                },
            );
        }
        let elapsed = start.elapsed();
        println!(
            "c_compositor 1080p+720p_cam -> NV12: {:.2} ms/frame ({:.1} fps)",
            elapsed.as_secs_f64() * 1000.0 / f64::from(iters),
            f64::from(iters) / elapsed.as_secs_f64()
        );
    }
}
