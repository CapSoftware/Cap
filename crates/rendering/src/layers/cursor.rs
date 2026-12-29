use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use cap_project::*;
use image::{GenericImageView, imageops::FilterType};
use tracing::error;
use wgpu::{BindGroup, FilterMode, util::DeviceExt};

use crate::{
    Coord, DecodedSegmentFrames, FrameSpace, ProjectUniforms, RenderVideoConstants,
    STANDARD_CURSOR_HEIGHT, composite_frame::ColorGradeUniformParams,
};

const CURSOR_CLICK_DURATION: f64 = 0.13;
const CURSOR_CLICK_DURATION_MS: f64 = CURSOR_CLICK_DURATION * 1000.0;
const CLICK_SHRINK_SIZE: f32 = 0.8;
const CURSOR_IDLE_MIN_DELAY_MS: f64 = 500.0;
const CURSOR_IDLE_FADE_OUT_MS: f64 = 400.0;
const CURSOR_IDLE_RESUME_LOOKAHEAD_MS: f64 = 250.0;
/// Smear length ceiling in output px. Length-based semantics: the smear
/// length equals the cursor's per-frame travel scaled by the user amount —
/// linear, with no response curve — so this only bounds pathological
/// single-frame teleports, not real flicks (spring motion peaks well below
/// it at 60fps).
const CURSOR_VECTOR_CAP: f32 = 480.0;
const CURSOR_BASELINE_FPS: f32 = 60.0;
/// Below a pixel of travel per frame the smear is the identity.
const CURSOR_ACTIVATION_PX: f32 = 1.0;
const CURSOR_MULTIPLIER: f32 = 1.0;
/// Upper bound on amount * (fps/60). Generous: it must not clip the fps
/// normalization at high frame rates (120fps needs 2x to keep the real-time
/// shutter constant).
const CURSOR_MAX_STRENGTH: f32 = 4.0;

/// The size to render the svg to.
static SVG_CURSOR_RASTERIZED_HEIGHT: u32 = 200;

const CIRCLE_CURSOR_SIZE: u32 = 256;

fn cursor_asset_shape(
    recorded: Option<cap_cursor_info::CursorShape>,
    use_svg: bool,
    cursor_type: &CursorType,
) -> Option<cap_cursor_info::CursorShape> {
    let shape = recorded?;
    match cursor_type.family() {
        Some(family) => Some(shape.in_family(family)),
        None if use_svg => Some(shape),
        None => None,
    }
}

fn recorded_image_shape(image: &image::RgbaImage) -> Option<cap_cursor_info::CursorShape> {
    cap_cursor_info::CursorShapeMacOS::from_rgba(image.width(), image.height(), image.as_raw())
        .map(Into::into)
}

pub struct CursorLayer {
    statics: Statics,
    bind_group: Option<BindGroup>,
    texture_bind_group: Option<(wgpu::Texture, BindGroup)>,
    cursors: HashMap<String, CursorTexture>,
    circle_cursor: Option<CursorTexture>,
    prev_is_svg_assets_enabled: Option<bool>,
    prev_cursor_type: Option<CursorType>,
    cursor_assets_preloaded: bool,
}

struct Statics {
    uniform_buffer: wgpu::Buffer,
    texture_sampler: wgpu::Sampler,
    bind_group_layout: wgpu::BindGroupLayout,
    render_pipeline: wgpu::RenderPipeline,
}

const CURSOR_SHADER: &str = include_str!("../shaders/cursor.wgsl");
const CURSOR_SOFTWARE_GL_SHADER: &str = concat!(
    include_str!("../shaders/cursor.wgsl"),
    "\n",
    include_str!("../shaders/cursor-software-gl.wgsl")
);

impl Statics {
    fn new(device: &wgpu::Device, software_gl_preview: bool) -> Self {
        if software_gl_preview {
            Self::with_shader(device, CURSOR_SOFTWARE_GL_SHADER, "fs_preview")
        } else {
            Self::with_shader(device, CURSOR_SHADER, "fs_main")
        }
    }

    fn with_shader(device: &wgpu::Device, source: &str, fragment_entry: &str) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Cursor Pipeline Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None, // Some(std::num::NonZeroU64::new(80).unwrap()),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Cursor Shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Cursor Pipeline"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Cursor Pipeline Layout"),
                    bind_group_layouts: &[&bind_group_layout],
                    push_constant_ranges: &[],
                }),
            ),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[],
                    zero_initialize_workgroup_memory: false,
                },
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fragment_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[],
                    zero_initialize_workgroup_memory: false,
                },
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Self {
            bind_group_layout,
            render_pipeline,
            uniform_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Cursor Uniform Buffer"),
                contents: bytemuck::cast_slice(&[CursorUniforms::default()]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            }),
            texture_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: FilterMode::Linear,
                anisotropy_clamp: 4,
                ..Default::default()
            }),
        }
    }

    fn create_bind_group(
        &self,
        device: &wgpu::Device,
        cursor_texture: &wgpu::Texture,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &cursor_texture.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.texture_sampler),
                },
            ],
            label: Some("Cursor Bind Group"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CursorTextureKey {
    Circle,
    Recorded {
        cursor_id: String,
        use_svg: bool,
        cursor_type: CursorType,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayerPixelBounds {
    Empty,
    Rect(crate::DirtyRect),
    FullFrame,
}

impl LayerPixelBounds {
    pub(crate) fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::FullFrame, _) | (_, Self::FullFrame) => Self::FullFrame,
            (Self::Empty, x) | (x, Self::Empty) => x,
            (Self::Rect(a), Self::Rect(b)) => {
                let x0 = a.x.min(b.x);
                let y0 = a.y.min(b.y);
                let x1 = (a.x + a.width).max(b.x + b.width);
                let y1 = (a.y + a.height).max(b.y + b.height);
                Self::Rect(crate::DirtyRect {
                    x: x0,
                    y: y0,
                    width: x1 - x0,
                    height: y1 - y0,
                })
            }
        }
    }
}

pub(crate) struct PreparedCursorDraw {
    pub(crate) uniforms: CursorUniforms,
    pub(crate) texture_key: CursorTextureKey,
    pub(crate) bounds: LayerPixelBounds,
}

fn cursor_draw_bounds(u: &CursorUniforms) -> LayerPixelBounds {
    let out_w = u.output_size[0];
    let out_h = u.output_size[1];
    if !out_w.is_finite() || !out_h.is_finite() || out_w <= 0.0 || out_h <= 0.0 {
        return LayerPixelBounds::Empty;
    }
    let opacity = u.motion_vector_strength[3];
    if !opacity.is_finite() {
        return LayerPixelBounds::FullFrame;
    }
    if opacity <= 0.0 {
        return LayerPixelBounds::Empty;
    }

    let [sx, sy, cw, ch] = u.position_size;
    if ![sx, sy, cw, ch].iter().all(|v| v.is_finite()) {
        return LayerPixelBounds::FullFrame;
    }
    if cw <= 0.0 || ch <= 0.0 {
        return LayerPixelBounds::Empty;
    }

    const MAX_ROTATION_RADIANS: f32 = 0.34906584;
    const MAX_CURSOR_BLUR_UV: f32 = 4.0;
    const PAD: f32 = 4.0;

    let [mvx, mvy, blur_strength, _] = u.motion_vector_strength;
    let motion_len = (mvx * mvx + mvy * mvy).sqrt();
    let (blur_u, blur_v) = if motion_len < 0.5 || blur_strength < 0.001 {
        (0.0f32, 0.0f32)
    } else {
        let raw_u = mvx / cw;
        let raw_v = mvy / ch;
        let raw_len = (raw_u * raw_u + raw_v * raw_v).sqrt();
        if raw_len < 0.005 {
            (0.0, 0.0)
        } else {
            let scale = 1.0f32.min(MAX_CURSOR_BLUR_UV / raw_len);
            (raw_u * scale, raw_v * scale)
        }
    };

    let clamped_tilt = u.rotation_params[2].clamp(-MAX_ROTATION_RADIANS, MAX_ROTATION_RADIANS);
    let rotation_angle = clamped_tilt + u.rotation_params[1];
    if !rotation_angle.is_finite() {
        return LayerPixelBounds::FullFrame;
    }
    let (sin_a, cos_a) = rotation_angle.sin_cos();

    let (screen_u, screen_v) = if u.screen_blur[0] < 0.5 || u.screen_blur[0] >= 1.5 {
        (0.0f32, 0.0f32)
    } else {
        let ox = u.screen_blur[1];
        let oy = u.screen_blur[2];
        let sw = cw.max(1.0);
        let sh = ch.max(1.0);
        (
            cos_a * ox / sw - sin_a * oy / sh,
            sin_a * ox / sw + cos_a * oy / sh,
        )
    };

    let reach_uv = u.screen_reach[0] / cw.min(ch).max(1.0);
    let uv_min_x = 0.0f32.min(-blur_u) + 0.0f32.min(-screen_u) - reach_uv;
    let uv_min_y = 0.0f32.min(-blur_v) + 0.0f32.min(-screen_v) - reach_uv;
    let uv_max_x = 1.0 + 0.0f32.max(-blur_u) + 0.0f32.max(-screen_u) + reach_uv;
    let uv_max_y = 1.0 + 0.0f32.max(-blur_v) + 0.0f32.max(-screen_v) + reach_uv;

    let corners = [
        (uv_min_x, uv_min_y),
        (uv_min_x, uv_max_y),
        (uv_max_x, uv_min_y),
        (uv_max_x, uv_max_y),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (lu, lv) in corners {
        let pos_x = lu;
        let pos_y = -lv;
        let rot_x = pos_x * cos_a - pos_y * sin_a;
        let rot_y = pos_x * sin_a + pos_y * cos_a;
        let px_x = rot_x * cw + sx;
        let px_y = sy - rot_y * ch;
        if !px_x.is_finite() || !px_y.is_finite() {
            return LayerPixelBounds::FullFrame;
        }
        min_x = min_x.min(px_x);
        min_y = min_y.min(px_y);
        max_x = max_x.max(px_x);
        max_y = max_y.max(px_y);
    }

    let mut x0 = min_x.floor() - PAD;
    let mut y0 = min_y.floor() - PAD;
    let mut x1 = max_x.ceil() + PAD;
    let mut y1 = max_y.ceil() + PAD;

    if u.screen_blur[0] < 0.5 && u.screen_bounds.iter().all(|v| v.is_finite()) {
        x0 = x0.max(u.screen_bounds[0].floor() - PAD);
        y0 = y0.max(u.screen_bounds[1].floor() - PAD);
        x1 = x1.min(u.screen_bounds[2].ceil() + PAD);
        y1 = y1.min(u.screen_bounds[3].ceil() + PAD);
    }

    x0 = x0.max(0.0);
    y0 = y0.max(0.0);
    x1 = x1.min(out_w);
    y1 = y1.min(out_h);
    if x1 <= x0 || y1 <= y0 {
        return LayerPixelBounds::Empty;
    }

    let out_w_u32 = out_w as u32;
    let out_h_u32 = out_h as u32;
    let x = (x0 as u32).min(out_w_u32);
    let y = (y0 as u32).min(out_h_u32);
    let right = (x1 as u32).min(out_w_u32);
    let bottom = (y1 as u32).min(out_h_u32);
    if right <= x || bottom <= y {
        return LayerPixelBounds::Empty;
    }

    LayerPixelBounds::Rect(crate::DirtyRect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

impl CursorLayer {
    pub fn new(device: &wgpu::Device, software_gl_preview: bool) -> Self {
        let statics = Statics::new(device, software_gl_preview);

        Self {
            statics,
            bind_group: None,
            texture_bind_group: None,
            cursors: Default::default(),
            circle_cursor: None,
            prev_is_svg_assets_enabled: None,
            prev_cursor_type: None,
            cursor_assets_preloaded: false,
        }
    }

    fn create_circle_cursor(constants: &RenderVideoConstants) -> CursorTexture {
        let size = CIRCLE_CURSOR_SIZE;
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        let center = size as f32 / 2.0;
        let outer_radius = center - size as f32 * 0.08;
        let dark_ring_width = size as f32 * 0.014;
        let light_ring_width = size as f32 * 0.016;
        let shadow_spread = size as f32 * 0.035;
        let edge_softness = size as f32 * 0.018;

        let inner_edge = outer_radius - dark_ring_width - light_ring_width;

        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 - center + 0.5;
                let dy = y as f32 - center + 0.5;
                let dist = (dx * dx + dy * dy).sqrt();
                let idx = ((y * size + x) * 4) as usize;

                if dist > outer_radius + shadow_spread {
                    continue;
                }

                let mut color = [0.0_f32; 4];

                if dist > outer_radius {
                    let shadow_t = ((dist - outer_radius) / shadow_spread).clamp(0.0, 1.0);
                    let shadow_alpha = 0.16 * (1.0 - shadow_t * shadow_t);
                    composite_cursor_layer(&mut color, [0.0, 0.0, 0.0, shadow_alpha]);
                }

                if dist <= outer_radius + edge_softness {
                    let outer_fade = 1.0
                        - ((dist - outer_radius) / edge_softness)
                            .clamp(0.0, 1.0)
                            .powf(1.2);

                    if dist > outer_radius - dark_ring_width {
                        let ring_alpha = 0.38 * outer_fade;
                        composite_cursor_layer(&mut color, [0.0, 0.0, 0.0, ring_alpha]);
                    } else if dist > inner_edge {
                        let ring_alpha = 0.42 * outer_fade;
                        composite_cursor_layer(&mut color, [1.0, 1.0, 1.0, ring_alpha]);
                    } else {
                        let fill_alpha = 0.14 * outer_fade;
                        composite_cursor_layer(&mut color, [1.0, 1.0, 1.0, fill_alpha]);
                    }
                }

                if color[3] > 0.0 {
                    let a = color[3];
                    rgba[idx] = (color[0] * a * 255.0).round() as u8;
                    rgba[idx + 1] = (color[1] * a * 255.0).round() as u8;
                    rgba[idx + 2] = (color[2] * a * 255.0).round() as u8;
                    rgba[idx + 3] = (a * 255.0).round() as u8;
                }
            }
        }

        CursorTexture::prepare(constants, &rgba, (size, size), XY::new(0.5, 0.5))
    }

    fn load_cursor_texture(
        constants: &RenderVideoConstants,
        cursor_id: &str,
        use_svg: bool,
        cursor_type: &CursorType,
    ) -> Option<CursorTexture> {
        let mut loaded_cursor = None;

        let recorded_shape = if let Some(assets) = &constants.frozen_recorded_cursors {
            match assets.metadata(cursor_id) {
                Ok(metadata) => metadata.shape,
                Err(error) => {
                    error!("{error}");
                    return None;
                }
            }
        } else {
            match &constants.recording_meta.inner {
                RecordingMetaInner::Studio(studio) => match studio.as_ref() {
                    StudioRecordingMeta::MultipleSegments {
                        inner:
                            MultipleSegments {
                                cursors: Cursors::Correct(cursors),
                                ..
                            },
                    } => cursors.get(cursor_id).and_then(|v| v.shape),
                    _ => None,
                },
                _ => None,
            }
        };

        if let Some(cursor_shape) = cursor_asset_shape(recorded_shape, use_svg, cursor_type)
            && let Some(info) = cursor_shape.resolve()
        {
            loaded_cursor = CursorTexture::prepare_svg(constants, info.raw, info.hotspot.into())
                .map_err(|err| error!("Error loading SVG cursor {cursor_id:?}: {err}"))
                .ok();
        }

        if loaded_cursor.is_none() {
            let cursor = crate::recorded_cursor_assets::select_recorded_cursor_image(
                constants.frozen_recorded_cursors.as_ref(),
                cursor_id,
                || {
                    let StudioRecordingMeta::MultipleSegments { inner, .. } = &constants.meta
                    else {
                        return None;
                    };
                    let cursor = inner.get_cursor_image(&constants.recording_meta, cursor_id)?;
                    let image = image::open(&cursor.path)
                        .map_err(|err| {
                            error!("Failed to load cursor image from {:?}: {err}", cursor.path)
                        })
                        .ok()?;
                    Some(crate::recorded_cursor_assets::DecodedRecordedCursor {
                        image,
                        hotspot: cursor.hotspot,
                    })
                },
            );
            match cursor {
                Ok(Some(cursor)) => {
                    let rgba = cursor.image.to_rgba8();
                    if recorded_shape.is_none()
                        && let Some(shape) =
                            cursor_asset_shape(recorded_image_shape(&rgba), use_svg, cursor_type)
                        && let Some(info) = shape.resolve()
                    {
                        loaded_cursor =
                            CursorTexture::prepare_svg(constants, info.raw, info.hotspot.into())
                                .map_err(|err| {
                                    error!(
                                        "Error loading recovered SVG cursor {cursor_id:?}: {err}"
                                    )
                                })
                                .ok();
                    }
                    if loaded_cursor.is_none() {
                        loaded_cursor = Some(CursorTexture::prepare(
                            constants,
                            &rgba,
                            cursor.image.dimensions(),
                            cursor.hotspot,
                        ));
                    }
                }
                Err(error) => error!("{error}"),
                Ok(None) => {}
            }
        }

        loaded_cursor
    }

    fn preload_cursor_textures(
        &mut self,
        constants: &RenderVideoConstants,
        use_svg: bool,
        cursor_type: &CursorType,
    ) {
        if let Some(assets) = &constants.frozen_recorded_cursors {
            for cursor_id in assets.ids() {
                if !self.cursors.contains_key(cursor_id)
                    && let Some(texture) =
                        Self::load_cursor_texture(constants, cursor_id, use_svg, cursor_type)
                {
                    self.cursors.insert(cursor_id.clone(), texture);
                }
            }
            return;
        }

        let StudioRecordingMeta::MultipleSegments { inner, .. } = &constants.meta else {
            return;
        };

        let Cursors::Correct(cursors) = &inner.cursors else {
            return;
        };

        for cursor_id in cursors.keys() {
            if !self.cursors.contains_key(cursor_id)
                && let Some(texture) =
                    Self::load_cursor_texture(constants, cursor_id, use_svg, cursor_type)
            {
                self.cursors.insert(cursor_id.clone(), texture);
            }
        }
    }

    pub(crate) fn preload_assets(
        &mut self,
        constants: &RenderVideoConstants,
        use_svg: bool,
        cursor_type: &CursorType,
    ) {
        self.prev_cursor_type = Some(cursor_type.clone());

        if cursor_type == &CursorType::Circle {
            if self.circle_cursor.is_none() {
                self.circle_cursor = Some(Self::create_circle_cursor(constants));
            }
            return;
        }

        self.prev_is_svg_assets_enabled = Some(use_svg);
        self.preload_cursor_textures(constants, use_svg, cursor_type);
        self.cursor_assets_preloaded = true;
    }

    fn compute_draw_internal(
        &mut self,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        uniforms: &ProjectUniforms,
        constants: &RenderVideoConstants,
    ) -> Option<(CursorUniforms, CursorTextureKey, wgpu::Texture)> {
        let clip_visibility = uniforms.cursor_clip_visibility.clamp(0.0, 1.0);
        if uniforms.project.cursor.hide || clip_visibility <= f32::EPSILON {
            return None;
        }

        let time_s = segment_frames.recording_time;

        let interpolated_cursor = uniforms.interpolated_cursor.as_ref()?;

        // Out-of-band positions (cursor in a cropped-away region, spring
        // overshoot past a display edge) still render: the shader's
        // screen_bounds clip confines the sprite to the display card, so it
        // slides off the card edge and back instead of popping in and out.
        // Only non-finite data hides it outright.
        let cursor_uv = &interpolated_cursor.position.coord;
        if !cursor_uv.x.is_finite() || !cursor_uv.y.is_finite() {
            return None;
        }

        let fps = uniforms.frame_rate.max(1) as f32;
        let fps_scale = fps / CURSOR_BASELINE_FPS;
        let cursor_strength = (uniforms.motion_blur_amount * CURSOR_MULTIPLIER * fps_scale)
            .clamp(0.0, CURSOR_MAX_STRENGTH);
        // How far the cursor moved on the frame since the previous frame:
        // its own travel over the screen plus however far the screen carried
        // it (a pan, a zoom). A pan the screen smears is left out: the
        // shader lays that smear over the cursor, so the cursor's own would
        // add the pan a second time.
        let carrying_motion = uniforms
            .display_motion
            .filter(|_| !screen_smears_pan(&uniforms.display));
        let frame_motion = uniforms
            .prev_cursor
            .as_ref()
            .filter(|prev| prev.cursor_id == interpolated_cursor.cursor_id)
            .map(|prev| {
                let current = uniforms
                    .display
                    .source_uv_to_target(interpolated_cursor.position.coord);
                let previous = uniforms.display.source_uv_to_target(prev.position.coord);
                let own = (current - previous).map(|value| value as f32);
                let carried = carrying_motion.map_or(XY::new(0.0, 0.0), |motion| {
                    motion.carried(previous.map(|value| value as f32))
                });
                own + carried
            })
            .unwrap_or_else(|| XY::new(0.0, 0.0));

        let combined_motion_px = if cursor_strength <= f32::EPSILON {
            XY::new(0.0, 0.0)
        } else {
            cursor_own_motion(
                frame_motion,
                carrying_motion.map_or(XY::new(0.0, 0.0), |motion| motion.size_delta),
            )
        };

        // Length-based semantics: smear length = per-frame travel x amount,
        // linear all the way down (a sub-pixel kernel is the identity, so no
        // response ramp is needed to avoid popping).
        let scaled_motion = if cursor_strength > f32::EPSILON {
            cursor_blur_vector(combined_motion_px, cursor_strength)
        } else {
            XY::new(0.0, 0.0)
        };

        let mut cursor_opacity = 1.0f32;
        if uniforms.project.cursor.hide_when_idle && !cursor.moves.is_empty() {
            let hide_delay_secs = uniforms
                .project
                .cursor
                .hide_when_idle_delay
                .max((CURSOR_IDLE_MIN_DELAY_MS / 1000.0) as f32);
            let hide_delay_ms = (hide_delay_secs as f64 * 1000.0).max(CURSOR_IDLE_MIN_DELAY_MS);
            cursor_opacity = compute_cursor_idle_opacity(
                cursor,
                segment_frames.recording_time as f64 * 1000.0,
                hide_delay_ms,
                uniforms.cursor_event_order.moves,
            );
            if cursor_opacity <= f32::EPSILON {
                cursor_opacity = 0.0;
            }
        }
        cursor_opacity *= clip_visibility;

        let cursor_type = uniforms.project.cursor.cursor_type().clone();

        // The family a cursor id resolves to is baked into its texture, so a
        // type change has to evict every cached sprite, not just the circle.
        if self.prev_cursor_type.as_ref() != Some(&cursor_type) {
            self.prev_cursor_type = Some(cursor_type.clone());
            self.circle_cursor = None;
            self.cursors.clear();
            self.cursor_assets_preloaded = false;
        }

        if self.prev_is_svg_assets_enabled != Some(uniforms.project.cursor.use_svg) {
            self.prev_is_svg_assets_enabled = Some(uniforms.project.cursor.use_svg);
            self.cursors.drain();
            self.cursor_assets_preloaded = false;
        }

        let (cursor_texture, texture_key) = if cursor_type == CursorType::Circle {
            if self.circle_cursor.is_none() {
                self.circle_cursor = Some(Self::create_circle_cursor(constants));
            }
            (
                self.circle_cursor.as_ref().unwrap(),
                CursorTextureKey::Circle,
            )
        } else {
            if !self.cursor_assets_preloaded {
                self.preload_cursor_textures(
                    constants,
                    uniforms.project.cursor.use_svg,
                    &cursor_type,
                );
                self.cursor_assets_preloaded = true;
            }
            if !self.cursors.contains_key(&interpolated_cursor.cursor_id)
                && let Some(texture) = Self::load_cursor_texture(
                    constants,
                    &interpolated_cursor.cursor_id,
                    uniforms.project.cursor.use_svg,
                    &cursor_type,
                )
            {
                self.cursors
                    .insert(interpolated_cursor.cursor_id.clone(), texture);
            }
            let Some(tex) = self.cursors.get(&interpolated_cursor.cursor_id) else {
                error!("Cursor {:?} not found!", interpolated_cursor.cursor_id);
                return None;
            };
            (
                tex,
                CursorTextureKey::Recorded {
                    cursor_id: interpolated_cursor.cursor_id.clone(),
                    use_svg: uniforms.project.cursor.use_svg,
                    cursor_type,
                },
            )
        };

        let size = {
            let time_ms = (time_s as f64) * 1000.0;
            let cursor_config = &uniforms.project.cursor;
            let click_scale_factor = match cursor_config.press_animation {
                CursorPressAnimation::Quick => {
                    let click_t =
                        get_click_t(&cursor.clicks, time_ms, uniforms.cursor_event_order.clicks);
                    click_t * 1.0 + (1.0 - click_t) * CLICK_SHRINK_SIZE
                }
                CursorPressAnimation::Held => held_press_scale(
                    &cursor.clicks,
                    time_ms,
                    uniforms.cursor_event_order.clicks,
                    (!cursor_config.raw).then_some(PressSpring {
                        tension: f64::from(cursor_config.tension),
                        mass: f64::from(cursor_config.mass),
                        friction: f64::from(cursor_config.friction),
                    }),
                ),
            };
            let display = &uniforms.display;
            let size = cursor_height_px(
                display.frame_size[1],
                display.crop_bounds[3] - display.crop_bounds[1],
                display.target_size[1],
                uniforms.cursor_size,
                click_scale_factor,
            );

            let texture_size_aspect = {
                let texture_size = cursor_texture.texture.size();
                texture_size.width as f32 / texture_size.height as f32
            };

            Coord::<FrameSpace>::new(if texture_size_aspect > 1.0 {
                // Wide cursor: base sizing on width to prevent excessive width
                let width = size;
                let height = size / texture_size_aspect;
                XY::new(width, height).into()
            } else {
                // Tall or square cursor: base sizing on height (current behavior)
                XY::new(size * texture_size_aspect, size).into()
            })
        };

        let (position_size, cursor_opacity) = CursorPlacement { uniforms }.map(
            interpolated_cursor.position.coord,
            size,
            cursor_texture.hotspot,
            cursor_opacity,
        );

        let (screen_blur, screen_card, screen_reach) =
            screen_blur_over_cursor(&uniforms.display, position_size);

        let cursor_grade = if uniforms.project.color_correction.grade_cursor
            && uniforms.screen_color_grade.is_active()
        {
            uniforms.screen_color_grade
        } else {
            ColorGradeUniformParams::IDENTITY
        };

        let cursor_uniforms = CursorUniforms {
            position_size,
            output_size: [
                uniforms.output_size.0 as f32,
                uniforms.output_size.1 as f32,
                0.0,
                0.0,
            ],
            screen_bounds: uniforms.display.target_bounds,
            motion_vector_strength: [
                scaled_motion.x,
                scaled_motion.y,
                // Pure on/off gate: the amount is baked into the smear
                // length (scaled_motion), never an opacity mix.
                if cursor_strength > f32::EPSILON {
                    1.0
                } else {
                    0.0
                },
                cursor_opacity,
            ],
            rotation_params: [
                0.0,
                uniforms.project.cursor.base_rotation,
                uniforms.cursor_x_axis_tilt_radians,
                0.0,
            ],
            color_adjust_a: cursor_grade.color_adjust_a,
            color_adjust_b: cursor_grade.color_adjust_b,
            grain_params: cursor_grade.grain_params,
            screen_blur,
            screen_card,
            screen_reach: [
                screen_reach,
                cursor_path_kernel(&uniforms.project),
                0.0,
                0.0,
            ],
        };

        Some((cursor_uniforms, texture_key, cursor_texture.texture.clone()))
    }

    pub(crate) fn inspect_draw(
        &mut self,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        uniforms: &ProjectUniforms,
        constants: &RenderVideoConstants,
    ) -> Option<PreparedCursorDraw> {
        let (cursor_uniforms, texture_key, _) =
            self.compute_draw_internal(segment_frames, cursor, uniforms, constants)?;
        let bounds = cursor_draw_bounds(&cursor_uniforms);
        Some(PreparedCursorDraw {
            uniforms: cursor_uniforms,
            texture_key,
            bounds,
        })
    }

    pub fn prepare(
        &mut self,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        uniforms: &ProjectUniforms,
        constants: &RenderVideoConstants,
    ) {
        let Some((cursor_uniforms, _, texture)) =
            self.compute_draw_internal(segment_frames, cursor, uniforms, constants)
        else {
            self.bind_group = None;
            return;
        };

        constants.queue.write_buffer(
            &self.statics.uniform_buffer,
            0,
            bytemuck::cast_slice(&[cursor_uniforms]),
        );

        if self
            .texture_bind_group
            .as_ref()
            .is_none_or(|(cached, _)| cached != &texture)
        {
            self.texture_bind_group = Some((
                texture.clone(),
                self.statics.create_bind_group(&constants.device, &texture),
            ));
        }
        self.bind_group = self
            .texture_bind_group
            .as_ref()
            .map(|(_, bind_group)| bind_group.clone());
    }

    #[cfg(test)]
    pub fn bind_group(&self) -> Option<&BindGroup> {
        self.bind_group.as_ref()
    }

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(bind_group) = &self.bind_group {
            pass.set_pipeline(&self.statics.render_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}

pub(crate) struct CursorPlacement<'a> {
    pub uniforms: &'a ProjectUniforms,
}

impl CursorPlacement<'_> {
    pub(crate) fn map(
        &self,
        position_uv: XY<f64>,
        size: Coord<FrameSpace>,
        hotspot_frac: XY<f64>,
        opacity: f32,
    ) -> ([f32; 4], f32) {
        let hotspot = size.coord * hotspot_frac;
        let position = self.uniforms.display.source_uv_to_target(position_uv) - hotspot;
        let position_size = [
            position.x as f32,
            position.y as f32,
            size.x as f32,
            size.y as f32,
        ];
        let opacity = match &self.uniforms.takeover {
            Some(takeover) if takeover.t > 0.001 => opacity * takeover.overlay_fade,
            _ => opacity,
        };
        (position_size, opacity)
    }
}

fn composite_cursor_layer(dst: &mut [f32; 4], src: [f32; 4]) {
    let src_a = src[3];
    if src_a <= 0.0 {
        return;
    }

    let dst_a = dst[3];
    let out_a = src_a + dst_a * (1.0 - src_a);
    if out_a <= 0.0 {
        return;
    }

    for i in 0..3 {
        dst[i] = (src[i] * src_a + dst[i] * dst_a * (1.0 - src_a)) / out_a;
    }
    dst[3] = out_a;
}

pub(crate) fn cursor_height_px(
    source_screen_height: f32,
    crop_height: f32,
    display_frame_height: f32,
    cursor_size: f32,
    click_scale_factor: f32,
) -> f32 {
    let source_screen_height = finite_positive_or(source_screen_height, 1080.0);
    let crop_height = finite_positive_or(crop_height, source_screen_height);
    let display_frame_height = finite_positive_or(display_frame_height, source_screen_height);
    let cursor_size_factor = if cursor_size <= 0.0 {
        1.0
    } else {
        cursor_size / 100.0
    };

    STANDARD_CURSOR_HEIGHT
        * (source_screen_height / 1080.0)
        * (display_frame_height / crop_height)
        * cursor_size_factor
        * click_scale_factor
}

fn finite_positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

/// The motion the cursor's own blur follows. The cursor rides in a
/// screen-sized box at its position, so the box's centre moves with the
/// cursor plus half the screen's change in size; when the size change is the
/// larger, the frame is a zoom, and the screen's zoom blur is the cursor's
/// only blur. Under a pixel is none.
fn cursor_own_motion(frame_motion: XY<f32>, screen_size_delta: XY<f32>) -> XY<f32> {
    let length = |v: XY<f32>| (v.x * v.x + v.y * v.y).sqrt();
    let centre_motion = frame_motion + screen_size_delta * 0.5;
    if length(screen_size_delta) > length(centre_motion)
        || length(centre_motion) < CURSOR_ACTIVATION_PX
    {
        XY::new(0.0, 0.0)
    } else {
        centre_motion
    }
}

/// Same ceiling as the display's radial blur (composite-video-frame.wgsl).
const MAX_ZOOM_RAY_UV: f32 = 0.10;

/// The screen's blur this frame, for the cursor that rides inside it, as
/// `cursor.wgsl` reads it: the mode and its parameters, the card in output
/// px, and how far a zoom blur can carry the sprite (output px). Mirrors the
/// gates in `composite-video-frame.wgsl`.
fn screen_blur_over_cursor(
    display: &crate::composite_frame::CompositeVideoFrameUniforms,
    sprite: [f32; 4],
) -> ([f32; 4], [f32; 4], f32) {
    let card = [
        display.target_bounds[0],
        display.target_bounds[1],
        display.target_size[0].max(1.0),
        display.target_size[1].max(1.0),
    ];
    let [mode, strength, zoom_amount, outward] = display.motion_blur_params;
    if mode < 0.5 || strength < 0.001 {
        return ([0.0; 4], card, 0.0);
    }
    if mode < 1.5 {
        let [x, y] = display.motion_blur_vector;
        if (x * x + y * y).sqrt() < 1e-5 {
            return ([0.0; 4], card, 0.0);
        }
        return ([1.0, x * card[2], y * card[3], 0.0], card, 0.0);
    }
    let amount = zoom_amount.min(1.0);
    if amount < 1e-4 {
        return ([0.0; 4], card, 0.0);
    }
    let [center_x, center_y] = display.motion_blur_zoom_center;
    // The longest ray from the sprite's corners, with room to spare.
    let reach = [
        (sprite[0], sprite[1]),
        (sprite[0] + sprite[2], sprite[1]),
        (sprite[0], sprite[1] + sprite[3]),
        (sprite[0] + sprite[2], sprite[1] + sprite[3]),
    ]
    .into_iter()
    .map(|(x, y)| {
        let dx = center_x - (x - card[0]) / card[2];
        let dy = center_y - (y - card[1]) / card[3];
        let distance = (dx * dx + dy * dy).sqrt();
        if distance < 1e-4 {
            return 0.0;
        }
        let ray = (distance * amount).min(MAX_ZOOM_RAY_UV) / distance;
        ((dx * ray * card[2]).powi(2) + (dy * ray * card[3]).powi(2)).sqrt()
    })
    .fold(0.0f32, f32::max);
    // A negative amount carries the display's outward taps (a zoom in).
    let signed_amount = if outward > 0.5 {
        -zoom_amount
    } else {
        zoom_amount
    };
    (
        [2.0, center_x, center_y, signed_amount],
        card,
        reach * 1.25 + 2.0,
    )
}

fn screen_smears_pan(display: &crate::composite_frame::CompositeVideoFrameUniforms) -> bool {
    screen_blur_over_cursor(display, [0.0; 4]).0[0] == 1.0
}

fn cursor_blur_vector(motion: XY<f32>, strength: f32) -> XY<f32> {
    clamp_cursor_vector(motion * strength)
}

fn clamp_cursor_vector(vec: XY<f32>) -> XY<f32> {
    let len = (vec.x * vec.x + vec.y * vec.y).sqrt();
    if len <= CURSOR_VECTOR_CAP || len <= f32::EPSILON {
        vec
    } else {
        vec * (CURSOR_VECTOR_CAP / len)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, Default)]
pub struct CursorUniforms {
    position_size: [f32; 4],
    output_size: [f32; 4],
    screen_bounds: [f32; 4],
    motion_vector_strength: [f32; 4],
    rotation_params: [f32; 4],
    /// Screen grade (see `ColorGradeUniformParams`); identity when the
    /// cursor opts out.
    color_adjust_a: [f32; 4],
    color_adjust_b: [f32; 4],
    grain_params: [f32; 4],
    /// The screen's blur this frame (see `cursor.wgsl`).
    screen_blur: [f32; 4],
    screen_card: [f32; 4],
    screen_reach: [f32; 4],
}

fn compute_cursor_idle_opacity(
    cursor: &CursorEvents,
    current_time_ms: f64,
    hide_delay_ms: f64,
    moves_ordered: bool,
) -> f32 {
    if cursor.moves.is_empty() {
        return 0.0;
    }

    if current_time_ms <= cursor.moves[0].time_ms {
        return 1.0;
    }

    let idx = cursor
        .moves
        .partition_point(|e| e.time_ms <= current_time_ms);

    let last_index = if moves_ordered {
        idx.checked_sub(1)
    } else {
        cursor
            .moves
            .iter()
            .rposition(|event| event.time_ms <= current_time_ms)
    };
    let Some(last_index) = last_index else {
        return 1.0;
    };

    // A move to the position the pointer already had is a shape change under
    // a still pointer, not movement, so idleness counts from the move that
    // brought the pointer there and resumes at the next one that leaves it.
    // Both scans stop where the answer can no longer change: a cursor at rest
    // since before the fade horizon is fully hidden whenever it arrived, and
    // only moves inside the resume lookahead can fade it back in.
    let fade_horizon_ms = current_time_ms - hide_delay_ms - CURSOR_IDLE_FADE_OUT_MS;
    let at_rest_since = moves_at_same_position_before(&cursor.moves, last_index, fade_horizon_ms);
    let time_since_move = (current_time_ms - cursor.moves[at_rest_since].time_ms).max(0.0);
    let fade_out = if time_since_move <= hide_delay_ms {
        1.0
    } else {
        1.0 - smoothstep64(
            0.0,
            CURSOR_IDLE_FADE_OUT_MS,
            time_since_move - hide_delay_ms,
        )
    };

    // Fade in ahead of the next move so a resuming cursor is already fully
    // visible when it starts moving, instead of fading in again after it.
    let resting = &cursor.moves[last_index];
    let fade_in = cursor
        .moves
        .get(idx..)
        .and_then(|later| {
            later
                .iter()
                .take_while(|next| {
                    !next.is_visibility_break()
                        && next.time_ms - current_time_ms <= CURSOR_IDLE_RESUME_LOOKAHEAD_MS
                })
                .find(|next| !same_position(next, resting))
        })
        .map(|next| next.time_ms - current_time_ms)
        .filter(|until_move| *until_move <= CURSOR_IDLE_RESUME_LOOKAHEAD_MS)
        .map_or(0.0, |until_move| {
            1.0 - smoothstep64(0.0, CURSOR_IDLE_RESUME_LOOKAHEAD_MS, until_move)
        });

    (fade_out + (1.0 - fade_out) * fade_in).clamp(0.0, 1.0) as f32
}

fn same_position(a: &CursorMoveEvent, b: &CursorMoveEvent) -> bool {
    a.x == b.x && a.y == b.y
}

/// The first index of the run of moves ending at `index` that all share its
/// position, or the first one in that run at or before `horizon_ms`.
fn moves_at_same_position_before(
    moves: &[CursorMoveEvent],
    index: usize,
    horizon_ms: f64,
) -> usize {
    let mut start = index;
    while start > 0
        && moves[start].time_ms > horizon_ms
        && same_position(&moves[start - 1], &moves[index])
    {
        start -= 1;
    }
    start
}

fn smoothstep64(edge0: f64, edge1: f64, x: f64) -> f64 {
    if edge1 <= edge0 {
        return if x < edge0 { 0.0 } else { 1.0 };
    }

    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn get_click_t(clicks: &[CursorClickEvent], time_ms: f64, clicks_ordered: bool) -> f32 {
    fn smoothstep(low: f32, high: f32, v: f32) -> f32 {
        let t = f32::clamp((v - low) / (high - low), 0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    let split = clicks_ordered.then(|| clicks.partition_point(|c| c.time_ms <= time_ms));
    let next_click = match split {
        Some(split) => clicks.get(split).filter(|c| c.time_ms > time_ms),
        None => clicks.iter().find(|c| c.time_ms > time_ms),
    };

    if let Some(next) = next_click {
        if next.down && next.time_ms - time_ms <= CURSOR_CLICK_DURATION_MS {
            return smoothstep(
                0.0,
                CURSOR_CLICK_DURATION_MS as f32,
                (next.time_ms - time_ms) as f32,
            );
        }

        if !next.down {
            return 0.0;
        }
    }

    let prev_click = match split {
        Some(split) => clicks[..split].last(),
        None => clicks.iter().rev().find(|c| c.time_ms <= time_ms),
    };

    if let Some(prev) = prev_click {
        if prev.down {
            return 0.0;
        }

        if !prev.down && time_ms - prev.time_ms <= CURSOR_CLICK_DURATION_MS {
            return smoothstep(
                0.0,
                CURSOR_CLICK_DURATION_MS as f32,
                (time_ms - prev.time_ms) as f32,
            );
        }
    }

    1.0
}

/// 1 when the cursor's blur, its own and the screen's over it, spreads equal
/// taps over each pixel's whole path since the previous frame, as the
/// display's does for projects on the newer screen motion rules.
fn cursor_path_kernel(project: &ProjectConfiguration) -> f32 {
    if project.screen_motion_version >= SCREEN_MOTION_VERSION {
        1.0
    } else {
        0.0
    }
}

/// The held press: the cursor eases to this size while a button is down.
const HELD_PRESS_SCALE: f64 = 0.9;
/// A press this close ahead already starts easing the cursor down, and a
/// release this close ahead already starts easing it back up.
const HELD_PRESS_LOOKAHEAD_MS: f64 = 500.0;
/// The press spring is stepped on a fixed 60 Hz grid, so every frame rate
/// and every seek reads the same curve.
const HELD_PRESS_STEP_MS: f64 = 1000.0 / 60.0;
/// The press spring has settled once its target has held this long.
const HELD_PRESS_SETTLE_MS: f64 = 2000.0;
/// Clicks earlier than this are assumed settled, which bounds the work per
/// frame however fast the clicks come.
const HELD_PRESS_MAX_HISTORY_MS: f64 = 10_000.0;
/// Within this of its target, and slower than this per second, the press
/// spring snaps onto the target.
const HELD_PRESS_PRECISION: f64 = 0.002;

#[derive(Clone, Copy, Debug)]
struct PressSpring {
    tension: f64,
    mass: f64,
    friction: f64,
}

/// Whether the held press aims down at `time_ms`: toward a press up to
/// `HELD_PRESS_LOOKAHEAD_MS` ahead, away from a release that close, and
/// otherwise down while the last button event so far was a press. `clicks`
/// is in time order.
fn held_press_aims_down(clicks: &[CursorClickEvent], time_ms: f64) -> bool {
    let next = clicks.partition_point(|click| click.time_ms < time_ms);
    if let Some(click) = clicks.get(next)
        && click.time_ms - time_ms <= HELD_PRESS_LOOKAHEAD_MS
    {
        return click.down;
    }
    let held = clicks.partition_point(|click| click.time_ms <= time_ms);
    held.checked_sub(1).is_some_and(|last| clicks[last].down)
}

fn held_press_target(clicks: &[CursorClickEvent], time_ms: f64) -> f64 {
    if held_press_aims_down(clicks, time_ms) {
        HELD_PRESS_SCALE
    } else {
        1.0
    }
}

/// One grid step of the press spring toward `target`, integrated in 1 ms
/// substeps. While the scale still closes on its target faster than the
/// undamped spring would carry it there, the step is critically damped, so
/// it never overshoots.
fn held_press_step(spring: PressSpring, value: &mut f64, velocity: &mut f64, target: f64) {
    let distance = target - *value;
    let omega = (spring.tension / spring.mass).sqrt();
    let damping = if *velocity * distance > 0.0 && velocity.abs() > distance.abs() * omega {
        spring
            .friction
            .max(2.0 * (spring.mass * spring.tension).sqrt())
    } else {
        spring.friction
    };
    let substeps = HELD_PRESS_STEP_MS.ceil() as usize;
    for substep in 1..=substeps {
        let dt_ms = if substep as f64 > HELD_PRESS_STEP_MS {
            substep as f64 - HELD_PRESS_STEP_MS
        } else {
            1.0
        };
        let dt = dt_ms / 1000.0;
        let acceleration =
            (-(*value - target) * spring.tension - *velocity * damping) / spring.mass;
        let next_velocity = *velocity + acceleration * dt;
        let next_value = *value + next_velocity * dt;
        if next_velocity.abs() < HELD_PRESS_PRECISION
            && (next_value - target).abs() < HELD_PRESS_PRECISION
        {
            *value = target;
            *velocity = 0.0;
            return;
        }
        *value = next_value;
        *velocity = next_velocity;
    }
}

/// The held press scale at `time_ms`: the cursor's own spring easing toward
/// 0.9 or 1.0 as `held_press_target` says, stepped on a fixed grid from the
/// last moment it was at rest. With no spring (a raw cursor) the scale jumps.
fn held_press_scale(
    clicks: &[CursorClickEvent],
    time_ms: f64,
    clicks_ordered: bool,
    spring: Option<PressSpring>,
) -> f32 {
    let sorted;
    let clicks = if clicks_ordered {
        clicks
    } else {
        let mut copy = clicks.to_vec();
        copy.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        sorted = copy;
        &sorted
    };
    if !time_ms.is_finite() {
        return 1.0;
    }
    let Some(spring) = spring
        .filter(|spring| spring.tension > 0.0 && spring.mass > 0.0 && spring.friction.is_finite())
    else {
        return held_press_target(clicks, time_ms) as f32;
    };

    // The target only changes at a button event or `HELD_PRESS_LOOKAHEAD_MS`
    // before one. Walk back to the latest change with a settled gap before
    // it; the spring rests there.
    let earliest = time_ms - HELD_PRESS_MAX_HISTORY_MS - HELD_PRESS_SETTLE_MS;
    let first = clicks.partition_point(|click| click.time_ms < earliest);
    let upcoming =
        clicks.partition_point(|click| click.time_ms <= time_ms + HELD_PRESS_LOOKAHEAD_MS);
    let mut changes: Vec<f64> = clicks[first..upcoming.max(first)]
        .iter()
        .flat_map(|click| [click.time_ms - HELD_PRESS_LOOKAHEAD_MS, click.time_ms])
        .filter(|&change| change <= time_ms)
        .collect();
    changes.sort_by(|a, b| b.total_cmp(a));
    let mut start = None;
    for change in changes {
        if start.unwrap_or(time_ms) - change >= HELD_PRESS_SETTLE_MS
            || time_ms - change > HELD_PRESS_MAX_HISTORY_MS
        {
            break;
        }
        start = Some(change);
    }
    let Some(start) = start else {
        return held_press_target(clicks, time_ms) as f32;
    };

    // Each step eases toward the target at its end, so the scale starts
    // moving on the first step that ends inside a new target.
    let mut step = (start / HELD_PRESS_STEP_MS).floor() - 1.0;
    let mut value = held_press_target(clicks, step * HELD_PRESS_STEP_MS);
    let mut velocity = 0.0;
    let mut previous = value;
    while step * HELD_PRESS_STEP_MS < time_ms {
        previous = value;
        step += 1.0;
        let target = held_press_target(clicks, step * HELD_PRESS_STEP_MS);
        held_press_step(spring, &mut value, &mut velocity, target);
    }
    let end = step * HELD_PRESS_STEP_MS;
    let u = ((time_ms - (end - HELD_PRESS_STEP_MS)) / HELD_PRESS_STEP_MS).clamp(0.0, 1.0);
    (previous + (value - previous) * u) as f32
}

struct CursorTexture {
    texture: wgpu::Texture,
    hotspot: XY<f64>,
}

struct CursorMipLevel {
    rgba: Vec<u8>,
    dimensions: (u32, u32),
}

fn downsample_premultiplied_rgba(
    rgba: &[u8],
    dimensions: (u32, u32),
    next_dimensions: (u32, u32),
) -> Vec<u8> {
    let (width, height) = dimensions;
    let (next_width, next_height) = next_dimensions;
    let image = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .expect("cursor mip dimensions should match its RGBA data");
    let mut output =
        image::imageops::resize(&image, next_width, next_height, FilterType::Triangle).into_raw();

    for pixel in output.chunks_exact_mut(4) {
        let alpha = pixel[3];
        for channel in &mut pixel[..3] {
            *channel = (*channel).min(alpha);
        }
    }

    output
}

fn premultiplied_rgba_mip_chain(rgba: &[u8], dimensions: (u32, u32)) -> Vec<CursorMipLevel> {
    assert_eq!(
        rgba.len(),
        dimensions.0 as usize * dimensions.1 as usize * 4
    );

    let mut levels = vec![CursorMipLevel {
        rgba: rgba.to_vec(),
        dimensions,
    }];

    while let Some(current) = levels.last() {
        if current.dimensions == (1, 1) {
            break;
        }

        let next_dimensions = (
            (current.dimensions.0 / 2).max(1),
            (current.dimensions.1 / 2).max(1),
        );
        let next_rgba =
            downsample_premultiplied_rgba(&current.rgba, current.dimensions, next_dimensions);
        levels.push(CursorMipLevel {
            rgba: next_rgba,
            dimensions: next_dimensions,
        });
    }

    levels
}

fn rasterize_svg_cursor(svg_data: &str) -> Result<CursorMipLevel, String> {
    let tree = resvg::usvg::Tree::from_str(svg_data, &resvg::usvg::Options::default())
        .map_err(|error| format!("Failed to parse SVG: {error}"))?;
    let aspect_ratio = tree.size().width() / tree.size().height();
    let width = (aspect_ratio * SVG_CURSOR_RASTERIZED_HEIGHT as f32) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, SVG_CURSOR_RASTERIZED_HEIGHT)
        .ok_or("Failed to create pixmap")?;
    let scale_x = width as f32 / tree.size().width();
    let scale_y = SVG_CURSOR_RASTERIZED_HEIGHT as f32 / tree.size().height();
    let scale = scale_x.min(scale_y);
    let transform = tiny_skia::Transform::from_scale(scale, scale);

    resvg::render(&tree, transform, &mut pixmap.as_mut());

    Ok(CursorMipLevel {
        rgba: pixmap
            .pixels()
            .iter()
            .flat_map(|pixel| [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()])
            .collect(),
        dimensions: (pixmap.width(), pixmap.height()),
    })
}

impl CursorTexture {
    /// Prepare a cursor texture on the GPU from RGBA data.
    fn prepare(
        constants: &RenderVideoConstants,
        rgba: &[u8],
        dimensions: (u32, u32),
        hotspot: XY<f64>,
    ) -> Self {
        let texture = constants.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Cursor Texture"),
            size: wgpu::Extent3d {
                width: dimensions.0,
                height: dimensions.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        constants.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * dimensions.0),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: dimensions.0,
                height: dimensions.1,
                depth_or_array_layers: 1,
            },
        );

        Self { texture, hotspot }
    }

    fn prepare_svg_mipmapped(
        constants: &RenderVideoConstants,
        rgba: &[u8],
        dimensions: (u32, u32),
        hotspot: XY<f64>,
    ) -> Self {
        let mip_levels = premultiplied_rgba_mip_chain(rgba, dimensions);
        let texture = constants.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Cursor Texture"),
            size: wgpu::Extent3d {
                width: dimensions.0,
                height: dimensions.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        for (mip_level, level) in mip_levels.iter().enumerate() {
            constants.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: mip_level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &level.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * level.dimensions.0),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: level.dimensions.0,
                    height: level.dimensions.1,
                    depth_or_array_layers: 1,
                },
            );
        }

        Self { texture, hotspot }
    }

    /// Prepare a cursor texture on the GPU from a raw SVG file
    fn prepare_svg(
        constants: &RenderVideoConstants,
        svg_data: &str,
        hotspot: XY<f64>,
    ) -> Result<Self, String> {
        let rasterized = rasterize_svg_cursor(svg_data)?;

        Ok(Self::prepare_svg_mipmapped(
            constants,
            &rasterized.rgba,
            rasterized.dimensions,
            hotspot,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pan_smears_the_cursor_with_the_screen() {
        // A still cursor on a screen panning 30px right moves 30px on the frame.
        assert_eq!(
            cursor_own_motion(XY::new(30.0, 0.0), XY::new(0.0, 0.0)),
            XY::new(30.0, 0.0)
        );
        // Its own travel adds to the pan's.
        assert_eq!(
            cursor_own_motion(XY::new(30.0, 12.0), XY::new(0.0, 0.0)),
            XY::new(30.0, 12.0)
        );
        // Under a pixel is no smear.
        assert_eq!(
            cursor_own_motion(XY::new(0.6, 0.0), XY::new(0.0, 0.0)),
            XY::new(0.0, 0.0)
        );
    }

    #[test]
    fn a_zoom_leaves_the_cursor_to_the_screens_zoom_blur() {
        // The screen grows faster than the cursor's box moves: a zoom, so
        // the cursor has no smear of its own.
        assert_eq!(
            cursor_own_motion(XY::new(4.0, 3.0), XY::new(80.0, 45.0)),
            XY::new(0.0, 0.0)
        );
        // A fast flick through a slow zoom is a move, measured at the box's
        // centre (half the size change added).
        assert_eq!(
            cursor_own_motion(XY::new(120.0, 0.0), XY::new(8.0, 4.0)),
            XY::new(124.0, 2.0)
        );
    }

    #[test]
    fn the_screen_blur_reaches_the_cursor_in_output_pixels() {
        let mut display = crate::composite_frame::CompositeVideoFrameUniforms {
            target_bounds: [100.0, 50.0, 1100.0, 550.0],
            target_size: [1000.0, 500.0],
            ..bytemuck::Zeroable::zeroed()
        };
        let sprite = [600.0, 300.0, 40.0, 40.0];

        // No screen blur.
        assert_eq!(screen_blur_over_cursor(&display, sprite).0, [0.0; 4]);

        // A pan of 0.02 x 0.01 of the card is 20 x 5 px.
        display.motion_blur_params = [1.0, 1.0, 0.0, 0.0];
        display.motion_blur_vector = [0.02, 0.01];
        let (blur, card, reach) = screen_blur_over_cursor(&display, sprite);
        assert_eq!(blur, [1.0, 20.0, 5.0, 0.0]);
        assert_eq!(card, [100.0, 50.0, 1000.0, 500.0]);
        assert_eq!(reach, 0.0);

        // A zoom about the card's centre reaches the sprite by its rays.
        display.motion_blur_params = [2.0, 1.0, 0.04, 0.0];
        display.motion_blur_zoom_center = [0.5, 0.5];
        let (blur, _, reach) = screen_blur_over_cursor(&display, sprite);
        assert_eq!(blur, [2.0, 0.5, 0.5, 0.04]);
        // The farthest corner, (640, 340), is (40, 40) px from the centre
        // (600, 300): its ray is 0.04 of that, 2.26 px, padded.
        assert!(
            (reach - (2.0f32.sqrt() * 40.0 * 0.04 * 1.25 + 2.0)).abs() < 1e-3,
            "{reach}"
        );
    }

    #[tokio::test]
    async fn a_pan_smears_a_still_cursor_as_far_as_the_screen_under_it() {
        use crate::{
            DecodedFrame, FrameRenderer, RenderOptions, RenderedFrame, RendererLayers,
            ZoomTransformTimeline,
        };
        use std::sync::Arc;

        const FPS: u32 = 30;
        const DURATION: f64 = 4.0;

        /// Variance along x of a per-pixel weight (by byte offset) over the
        /// rows: a smear of length L adds L * L / 12 to it.
        fn spread(
            frame: &RenderedFrame,
            rows: std::ops::Range<u32>,
            weight: impl Fn(usize) -> f64,
        ) -> f64 {
            let (mut total, mut first, mut second) = (0.0, 0.0, 0.0);
            for y in rows {
                for x in 0..frame.width {
                    let weight = weight((y * frame.padded_bytes_per_row + x * 4) as usize);
                    let x = f64::from(x);
                    total += weight;
                    first += weight * x;
                    second += weight * x * x;
                }
            }
            second / total - (first / total).powi(2)
        }
        fn smear_length(blurred: f64, sharp: f64) -> f64 {
            (12.0 * (blurred - sharp).max(0.0)).sqrt()
        }

        let size = XY::new(640u32, 360u32);
        let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "cursor-pan",
            "display": { "path": "display.mp4", "fps": FPS },
            "camera": null, "audio": null, "cursor": null
        }))
        .expect("metadata");
        let meta = recording_meta.studio_meta().expect("studio").clone();
        let constants = RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: size,
                camera_size: None,
                preserve_screen_alpha: false,
            },
            recording_meta,
            meta,
        )
        .await
        .expect("graphics device");

        // A white bar on a black screen, with the pointer at rest on the
        // black below it, under a 2x view that pans from left to right.
        let mut screen = [0u8, 0, 0, 255].repeat((size.x * size.y) as usize);
        for y in 110..160 {
            for x in 314..326 {
                let offset = (y * size.x as usize + x) * 4;
                screen[offset..offset + 3].fill(255);
            }
        }
        let cursor = CursorEvents {
            clicks: vec![],
            moves: (0..=FPS * DURATION as u32)
                .map(|frame| move_event(f64::from(frame) * 1000.0 / f64::from(FPS), 0.5, 0.62))
                .collect(),
        };
        let project = |path_kernel: bool, blur: f32, hide_cursor: bool| {
            let mut project = ProjectConfiguration::default();
            project.background.source = BackgroundSource::Color {
                value: [0, 0, 0],
                alpha: 255,
            };
            project.background.padding = 0.0;
            project.background.rounding = 0.0;
            project.background.shadow = 0.0;
            project.cursor.set_cursor_type(CursorType::Circle);
            project.cursor.hide = hide_cursor;
            project.cursor.motion_blur = blur;
            project.screen_motion_blur = blur;
            if path_kernel {
                project.screen_motion_version = SCREEN_MOTION_VERSION;
            }
            project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{ "start": 0.0, "end": DURATION, "timescale": 1.0 }],
                    "zoomSegments": [
                        {
                            "start": 0.0, "end": 2.0, "amount": 2.0,
                            "mode": { "manual": { "x": 0.3, "y": 0.5 } }
                        },
                        {
                            "start": 2.0, "end": DURATION, "amount": 2.0,
                            "mode": { "manual": { "x": 0.7, "y": 0.5 } }
                        }
                    ]
                }))
                .expect("timeline"),
            );
            Arc::new(project)
        };
        let frames_at = |frame: u32| DecodedSegmentFrames {
            screen_size: size,
            screen_frame: Some(DecodedFrame::new(screen.clone(), size.x, size.y)),
            camera_frame: None,
            segment_time: frame as f32 / FPS as f32,
            recording_time: frame as f32 / FPS as f32,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let uniforms_at = |project: &Arc<ProjectConfiguration>, frame: u32| {
            let mut zoom = ZoomTransformTimeline::from_project(project, &cursor, DURATION, size);
            zoom.precompute();
            ProjectUniforms::new(
                &constants,
                project,
                frame,
                FPS,
                size,
                &cursor,
                &frames_at(frame),
                DURATION,
                &zoom,
            )
        };

        for path_kernel in [false, true] {
            let pan_smear = |frame: &u32| {
                let display = uniforms_at(&project(path_kernel, 1.0, false), *frame).display;
                let (blur, _, _) = screen_blur_over_cursor(&display, [0.0; 4]);
                if blur[0] == 1.0 { blur[1].abs() } else { 0.0 }
            };
            let pan_frame = (FPS * 2..FPS * 3)
                .max_by(|a, b| pan_smear(a).total_cmp(&pan_smear(b)))
                .expect("frames");
            assert!(
                pan_smear(&pan_frame) > 8.0,
                "the screen pans with blur at frame {pan_frame}"
            );

            let mut shots = Vec::new();
            for (blur, hide_cursor) in [(1.0, false), (1.0, true), (0.0, false), (0.0, true)] {
                let project = project(path_kernel, blur, hide_cursor);
                let mut layers = RendererLayers::new(&constants.device, &constants.queue);
                shots.push(
                    FrameRenderer::new(&constants)
                        .render_immediate(
                            frames_at(pan_frame),
                            uniforms_at(&project, pan_frame),
                            &cursor,
                            true,
                            &mut layers,
                        )
                        .await
                        .expect("frame"),
                );
            }
            let [blurred, blurred_screen, sharp, sharp_screen] = &shots[..] else {
                unreachable!()
            };

            let bar_rows = 0..blurred.height / 2;
            let cursor_rows = blurred.height / 2..blurred.height;
            let bar = |frame: &RenderedFrame| {
                spread(frame, bar_rows.clone(), |offset| {
                    f64::from(frame.data[offset + 1])
                })
            };
            let pointer = |shown: &RenderedFrame, hidden: &RenderedFrame| {
                spread(shown, cursor_rows.clone(), |offset| {
                    (0..3)
                        .map(|channel| {
                            f64::from(shown.data[offset + channel])
                                - f64::from(hidden.data[offset + channel])
                        })
                        .map(f64::abs)
                        .sum()
                })
            };
            let screen_smear = smear_length(bar(blurred_screen), bar(sharp_screen));
            let cursor_smear = smear_length(
                pointer(blurred, blurred_screen),
                pointer(sharp, sharp_screen),
            );
            assert!(screen_smear > 8.0, "the bar smears: {screen_smear}");
            assert!(
                (cursor_smear - screen_smear).abs() < 1.5,
                "path_kernel={path_kernel}: the cursor smears {cursor_smear:.2}px over a screen \
                 that smears {screen_smear:.2}px"
            );
        }
    }

    fn alpha_coverage(level: &CursorMipLevel) -> f64 {
        let alpha_sum: u64 = level
            .rgba
            .chunks_exact(4)
            .map(|pixel| u64::from(pixel[3]))
            .sum();
        alpha_sum as f64 / (f64::from(level.dimensions.0 * level.dimensions.1) * 255.0)
    }

    fn move_event(time_ms: f64, x: f64, y: f64) -> CursorMoveEvent {
        CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "pointer".into(),
            time_ms,
            x,
            y,
        }
    }

    fn cursor_events(times: &[(f64, f64, f64)]) -> CursorEvents {
        CursorEvents {
            moves: times
                .iter()
                .map(|(time, x, y)| move_event(*time, *x, *y))
                .collect(),
            clicks: vec![],
        }
    }

    #[test]
    fn appearance_selection_preserves_unknown_recorded_shapes() {
        for cursor_type in [
            CursorType::Auto,
            CursorType::Pointer,
            CursorType::MacOS,
            CursorType::MacOSTahoe,
            CursorType::Windows,
        ] {
            for use_svg in [false, true] {
                assert_eq!(cursor_asset_shape(None, use_svg, &cursor_type), None);
            }
        }
    }

    #[test]
    fn appearance_selection_keeps_pointer_and_text_transitions() {
        use cap_cursor_info::{CursorShape, CursorShapeMacOS, CursorShapeWindows};
        for (recorded, macos, windows) in [
            (
                CursorShapeMacOS::TahoeArrow,
                CursorShapeMacOS::Arrow,
                CursorShapeWindows::Arrow,
            ),
            (
                CursorShapeMacOS::TahoePointingHand,
                CursorShapeMacOS::PointingHand,
                CursorShapeWindows::Hand,
            ),
            (
                CursorShapeMacOS::TahoeIBeam,
                CursorShapeMacOS::IBeam,
                CursorShapeWindows::IBeam,
            ),
        ] {
            let shape = CursorShape::MacOS(recorded);
            assert_eq!(
                cursor_asset_shape(Some(shape), true, &CursorType::Auto),
                Some(shape)
            );
            assert_eq!(
                cursor_asset_shape(Some(shape), false, &CursorType::Auto),
                None
            );
            assert_eq!(
                cursor_asset_shape(Some(shape), false, &CursorType::MacOS),
                Some(CursorShape::MacOS(macos))
            );
            assert_eq!(
                cursor_asset_shape(Some(shape), false, &CursorType::Windows),
                Some(CursorShape::Windows(windows))
            );
        }
    }

    #[test]
    fn unclassified_recorded_hands_recover_scalable_assets() {
        use cap_cursor_info::{CursorShape, CursorShapeMacOS};
        let fixtures: &[(&[u8], CursorShapeMacOS)] = &[
            (
                include_bytes!("../../../cursor-info/assets/mac/recorded/pointing-hand.png"),
                CursorShapeMacOS::TahoePointingHand,
            ),
            (
                include_bytes!("../../../cursor-info/assets/mac/recorded/open-hand.png"),
                CursorShapeMacOS::TahoeOpenHand,
            ),
            (
                include_bytes!("../../../cursor-info/assets/mac/recorded/closed-hand.png"),
                CursorShapeMacOS::TahoeClosedHand,
            ),
        ];
        for (bytes, expected) in fixtures {
            let mut image = image::load_from_memory(bytes).unwrap().to_rgba8();
            let shape = recorded_image_shape(&image);
            assert_eq!(shape, Some(CursorShape::MacOS(*expected)));
            for cursor_type in [
                CursorType::Auto,
                CursorType::MacOS,
                CursorType::MacOSTahoe,
                CursorType::Windows,
            ] {
                let selected = cursor_asset_shape(shape, true, &cursor_type).unwrap();
                let svg = selected.resolve().unwrap();
                let raster = rasterize_svg_cursor(svg.raw).unwrap();
                assert_eq!(raster.dimensions.1, SVG_CURSOR_RASTERIZED_HEIGHT);
                assert!(raster.rgba.chunks_exact(4).any(|pixel| pixel[3] > 200));
            }
            assert_eq!(cursor_asset_shape(shape, false, &CursorType::Auto), None);
            image.get_pixel_mut(0, 0).0 = [255; 4];
            assert_eq!(recorded_image_shape(&image), None);
        }
    }

    #[test]
    fn cursor_height_uses_source_relative_default() {
        let height = cursor_height_px(1964.0, 1964.0, 864.0, 100.0, 1.0);
        let expected = STANDARD_CURSOR_HEIGHT * (864.0 / 1080.0);

        assert!((height - expected).abs() < 0.001);
    }

    #[test]
    fn svg_mips_cover_odd_non_square_edges() {
        let mut rgba = vec![0; 5 * 3 * 4];
        rgba[(5 * 3 - 1) * 4..].copy_from_slice(&[255, 255, 255, 255]);

        let levels = premultiplied_rgba_mip_chain(&rgba, (5, 3));
        let dimensions: Vec<_> = levels.iter().map(|level| level.dimensions).collect();

        assert_eq!(dimensions, vec![(5, 3), (2, 1), (1, 1)]);
        assert!(levels[1].rgba.chunks_exact(4).any(|pixel| pixel[3] > 0));
        assert!(levels[2].rgba[3] > 0);
    }

    #[test]
    fn svg_mips_keep_channels_premultiplied() {
        let rgba: Vec<u8> = [
            [0, 0, 0, 0],
            [10, 20, 30, 40],
            [100, 50, 25, 100],
            [255, 255, 255, 255],
        ]
        .into_iter()
        .cycle()
        .take(7 * 5)
        .flatten()
        .collect();

        let levels = premultiplied_rgba_mip_chain(&rgba, (7, 5));

        assert_eq!(levels.last().map(|level| level.dimensions), Some((1, 1)));
        assert!(levels.iter().all(|level| {
            level
                .rgba
                .chunks_exact(4)
                .all(|pixel| pixel[..3].iter().all(|channel| *channel <= pixel[3]))
        }));
    }

    #[test]
    fn macos_arrow_mips_preserve_minified_structure_and_coverage() {
        let arrow = cap_cursor_info::CursorShapeMacOS::Arrow
            .resolve()
            .expect("macOS arrow asset should resolve");
        let rasterized = rasterize_svg_cursor(arrow.raw).expect("macOS arrow SVG should rasterize");
        let levels = premultiplied_rgba_mip_chain(&rasterized.rgba, rasterized.dimensions);
        let minified = levels
            .iter()
            .find(|level| level.dimensions.1 == 25)
            .expect("25px macOS arrow mip should exist");
        let base_coverage = alpha_coverage(&levels[0]);
        let minified_coverage = alpha_coverage(minified);

        assert_eq!(minified.dimensions, (18, 25));
        assert!((base_coverage - minified_coverage).abs() < 0.01);
        assert!(
            minified
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[3] > 200 && pixel[..3].iter().all(|channel| *channel < 32))
        );
        assert!(
            minified
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[3] > 200 && pixel[..3].iter().all(|channel| *channel > 200))
        );
        assert!(
            minified
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[3] > 0 && pixel[3] < 255)
        );
    }

    #[test]
    fn cursor_height_scales_with_source_crop() {
        let height = cursor_height_px(2160.0, 1080.0, 1080.0, 100.0, 1.0);
        let expected = STANDARD_CURSOR_HEIGHT * 2.0;

        assert!((height - expected).abs() < 0.001);
    }

    #[test]
    fn cursor_height_uses_the_fitted_zoomed_display_once() {
        for source_height in [540.0, 1080.0, 2160.0] {
            let height = cursor_height_px(source_height, source_height, 2160.0, 100.0, 1.0);
            assert!((height - STANDARD_CURSOR_HEIGHT * 2.0).abs() < 0.001);
        }
    }

    #[test]
    fn cursor_height_applies_project_size_as_percent() {
        let height = cursor_height_px(1080.0, 1080.0, 1080.0, 142.0, 1.0);

        assert!((height - STANDARD_CURSOR_HEIGHT * 1.42).abs() < 0.001);
    }

    #[test]
    fn cursor_height_falls_back_for_invalid_dimensions() {
        let height = cursor_height_px(0.0, 0.0, 720.0, 100.0, 1.0);
        let expected = STANDARD_CURSOR_HEIGHT * (720.0 / 1080.0);

        assert!((height - expected).abs() < 0.001);
    }

    #[test]
    fn cursor_blur_vector_is_linear_in_travel_and_amount() {
        // Length-based semantics: smear length == per-frame travel x amount,
        // with no response curve shortening slow-to-medium motion.
        let motion = cursor_blur_vector(XY::new(40.0, -30.0), 0.5);
        assert!((motion.x - 20.0).abs() < 1e-4);
        assert!((motion.y + 15.0).abs() < 1e-4);

        let full = cursor_blur_vector(XY::new(40.0, -30.0), 1.0);
        assert!((full.x - 40.0).abs() < 1e-4);
        assert!((full.y + 30.0).abs() < 1e-4);
    }

    #[test]
    fn cursor_blur_vector_caps_only_teleports() {
        // Real flicks stay untouched...
        let flick = cursor_blur_vector(XY::new(200.0, 0.0), 1.0);
        assert!((flick.x - 200.0).abs() < 1e-4);

        // ...only pathological single-frame jumps hit the safety cap.
        let teleport = cursor_blur_vector(XY::new(5000.0, 0.0), 1.0);
        let len = (teleport.x * teleport.x + teleport.y * teleport.y).sqrt();
        assert!(len <= CURSOR_VECTOR_CAP + f32::EPSILON);
    }

    #[test]
    fn opacity_stays_visible_with_recent_move() {
        let cursor = cursor_events(&[(0.0, 0.0, 0.0), (1500.0, 0.1, 0.1)]);

        let opacity = compute_cursor_idle_opacity(&cursor, 2000.0, 2000.0, true);

        assert_eq!(opacity, 1.0);
    }

    #[test]
    fn opacity_fades_once_past_delay() {
        let cursor = cursor_events(&[(0.0, 0.0, 0.0)]);

        let opacity = compute_cursor_idle_opacity(&cursor, 3000.0, 1000.0, true);

        assert_eq!(opacity, 0.0);
    }

    #[test]
    fn cursor_visibility_break_does_not_wake_an_idle_pointer() {
        let cursor = cursor_events(&[(0.0, 0.9, 0.8), (5000.0, -1.0, -1.0), (5005.0, 0.2, 0.1)]);
        assert_eq!(idle_opacity_both_paths(&cursor, 4999.0, 1000.0), 0.0);
        assert_eq!(idle_opacity_both_paths(&cursor, 5005.0, 1000.0), 1.0);
    }

    #[test]
    fn opacity_never_dips_while_a_hidden_cursor_resumes() {
        for moves in [
            vec![(0.0, 0.0, 0.0), (5000.0, 0.5, 0.5)],
            vec![(0.0, 0.0, 0.0), (5000.0, 0.5, 0.5), (5050.0, 0.6, 0.5)],
            vec![(0.0, 0.0, 0.0), (5000.0, 0.5, 0.5), (5300.0, 0.6, 0.5)],
        ] {
            let cursor = cursor_events(&moves);
            let mut previous = 0.0;
            for time in 4700..6000 {
                let opacity = compute_cursor_idle_opacity(&cursor, f64::from(time), 1000.0, true);
                assert!(
                    opacity >= previous,
                    "{moves:?}: opacity fell from {previous} to {opacity} at {time}ms"
                );
                previous = opacity;
            }
            assert_eq!(previous, 1.0);
        }
    }

    fn idle_opacity_both_paths(cursor: &CursorEvents, time_ms: f64, hide_delay_ms: f64) -> f32 {
        let unordered = compute_cursor_idle_opacity(cursor, time_ms, hide_delay_ms, false);
        if cursor.moves.is_sorted_by(|a, b| a.time_ms <= b.time_ms) {
            let ordered = compute_cursor_idle_opacity(cursor, time_ms, hide_delay_ms, true);
            assert_eq!(ordered.to_bits(), unordered.to_bits());
        }
        unordered
    }

    #[test]
    fn opacity_handles_empty_history_and_duplicate_timestamps() {
        assert_eq!(
            idle_opacity_both_paths(&CursorEvents::default(), 0.0, 1000.0),
            0.0
        );
        let cursor = cursor_events(&[
            (0.0, 0.0, 0.0),
            (5000.0, 0.5, 0.5),
            (5000.0, 0.6, 0.6),
            (5010.0, 0.7, 0.7),
        ]);
        for (time, expected) in [(0.0, 1.0), (4875.0, 0.5), (5000.0, 1.0), (5200.0, 1.0)] {
            assert_eq!(idle_opacity_both_paths(&cursor, time, 1000.0), expected);
        }
    }

    #[test]
    fn opacity_preserves_lookahead_boundary_and_resume() {
        let cursor = cursor_events(&[(0.0, 0.0, 0.0), (5000.0, 0.5, 0.5)]);
        for (time, expected) in [
            (4749.999, 0.0),
            (4750.0, 0.0),
            (4875.0, 0.5),
            (5000.0, 1.0),
            (5400.0, 1.0),
        ] {
            assert_eq!(idle_opacity_both_paths(&cursor, time, 1000.0), expected);
        }
    }

    #[test]
    fn opacity_is_consistent_when_seeking_back_and_forth() {
        let cursor = cursor_events(&[
            (0.0, 0.0, 0.0),
            (5000.0, 0.5, 0.5),
            (5010.0, 0.6, 0.6),
            (10000.0, 0.7, 0.7),
        ]);
        for (time, expected) in [
            (9875.0, 0.5),
            (8000.0, 0.0),
            (6210.0, 0.5),
            (5000.0, 1.0),
            (10000.0, 1.0),
            (4875.0, 0.5),
            (6210.0, 0.5),
        ] {
            assert_eq!(idle_opacity_both_paths(&cursor, time, 1000.0), expected);
        }
    }

    #[test]
    fn opacity_preserves_fade_out_boundary() {
        let cursor = cursor_events(&[(0.0, 0.0, 0.0)]);
        for (time, expected) in [(1000.0, 1.0), (1200.0, 0.5), (1400.0, 0.0), (1400.001, 0.0)] {
            assert_eq!(idle_opacity_both_paths(&cursor, time, 1000.0), expected);
        }
        assert!(idle_opacity_both_paths(&cursor, 1399.999, 1000.0) > 0.0);
    }

    #[test]
    fn a_shape_change_under_a_still_pointer_does_not_wake_an_idle_cursor() {
        let mut shape_changed = cursor_events(&[(0.0, 0.2, 0.2), (3000.0, 0.2, 0.2)]);
        shape_changed.moves[1].cursor_id = "ibeam".into();
        let unchanged = cursor_events(&[(0.0, 0.2, 0.2)]);
        for time in [1000.0, 1200.0, 1400.0, 2500.0, 3000.0, 3100.0, 6000.0] {
            assert_eq!(
                idle_opacity_both_paths(&shape_changed, time, 1000.0),
                idle_opacity_both_paths(&unchanged, time, 1000.0),
                "at {time}ms"
            );
        }

        // Moving away afterwards still fades the cursor back in ahead of it.
        shape_changed.moves.push(move_event(5000.0, 0.5, 0.5));
        for (time, expected) in [(4749.999, 0.0), (4875.0, 0.5), (5000.0, 1.0)] {
            assert_eq!(
                idle_opacity_both_paths(&shape_changed, time, 1000.0),
                expected
            );
        }
    }

    #[test]
    fn long_runs_of_shape_changes_fade_like_a_single_rest() {
        // An animated cursor under a still pointer for ten minutes: a shape
        // event every 33 ms at the same position.
        let mut animated = cursor_events(&[(0.0, 0.2, 0.2)]);
        animated.moves.extend((1..18_000).map(|i| {
            let mut event = move_event(f64::from(i) * 33.0, 0.2, 0.2);
            event.cursor_id = format!("frame-{}", i % 8);
            event
        }));
        let resting = cursor_events(&[(0.0, 0.2, 0.2)]);
        for time in [
            0.0, 900.0, 1000.0, 1200.0, 1400.0, 5000.0, 300_000.0, 593_000.0,
        ] {
            assert_eq!(
                idle_opacity_both_paths(&animated, time, 1000.0),
                idle_opacity_both_paths(&resting, time, 1000.0),
                "at {time}ms"
            );
        }
    }

    #[test]
    fn opacity_preserves_recent_resume_for_out_of_order_history() {
        let cursor = cursor_events(&[(0.0, 0.0, 0.0), (5000.0, 0.5, 0.5), (4000.0, 0.6, 0.6)]);
        assert_eq!(idle_opacity_both_paths(&cursor, 5200.0, 1000.0), 0.5);
    }

    fn click_event(time_ms: f64, down: bool) -> CursorClickEvent {
        CursorClickEvent {
            active_modifiers: vec![],
            cursor_num: 0,
            cursor_id: "pointer".into(),
            time_ms,
            down,
        }
    }

    fn event_time_cases() -> Vec<Vec<f64>> {
        vec![
            vec![],
            vec![0.0],
            vec![f64::NAN],
            vec![0.0, 0.0, 10.0, 10.0, 20.0, 100.0, 100.0],
            vec![-0.0, 0.0, 0.0, 10.0, 100.0],
            vec![0.0, 20.0, 10.0, 50.0, 100.0],
            vec![0.0, 10.0, f64::NAN, 30.0, 100.0],
            vec![f64::NAN, 10.0, 30.0, 100.0],
            vec![0.0, 10.0, f64::NAN],
            vec![f64::NEG_INFINITY, 0.0, 10.0, f64::INFINITY],
            vec![0.0, f64::INFINITY, 10.0, 100.0],
            vec![
                0.0, 16.0, 400.0, 1200.0, 1300.0, 3000.0, 3100.0, 3150.0, 6000.0, 6000.0, 9000.0,
            ],
        ]
    }

    fn lookup_queries(times: &[f64]) -> Vec<f64> {
        let mut queries = vec![
            f64::NAN,
            f64::NEG_INFINITY,
            f64::INFINITY,
            -1.0,
            -0.0,
            0.0,
            1.0,
            1.0e9,
        ];
        for &time in times {
            for offset in [
                0.0,
                CURSOR_CLICK_DURATION_MS,
                CURSOR_IDLE_RESUME_LOOKAHEAD_MS,
                CURSOR_IDLE_FADE_OUT_MS,
                500.0,
                1000.0,
                2000.0,
            ] {
                for base in [time - offset, time + offset] {
                    queries.extend([base.next_down(), base, base.next_up()]);
                }
            }
        }
        queries
    }

    #[test]
    fn ordered_cursor_lookups_match_linear_scans() {
        let mut ordered_moves = 0;
        let mut ordered_clicks = 0;
        for times in event_time_cases() {
            let mut cursor = cursor_events(
                &times
                    .iter()
                    .enumerate()
                    .map(|(index, &time)| (time, index as f64 * 0.1, 0.5))
                    .collect::<Vec<_>>(),
            );
            for all_down in [false, true] {
                cursor.clicks = times
                    .iter()
                    .enumerate()
                    .map(|(index, &time)| click_event(time, all_down || index % 2 == 0))
                    .collect();
                let order = crate::cursor_interpolation::PrecomputedCursorTimeline::new(
                    &cursor, None, None,
                )
                .event_order();
                ordered_moves += usize::from(order.moves);
                ordered_clicks += usize::from(order.clicks);
                for time in lookup_queries(&times) {
                    if order.clicks {
                        assert_eq!(
                            get_click_t(&cursor.clicks, time, true).to_bits(),
                            get_click_t(&cursor.clicks, time, false).to_bits(),
                            "{times:?} clicks at {time}"
                        );
                    }
                    if order.moves {
                        for delay in [500.0, 1000.0, 2000.0, 2000.5] {
                            assert_eq!(
                                compute_cursor_idle_opacity(&cursor, time, delay, true).to_bits(),
                                compute_cursor_idle_opacity(&cursor, time, delay, false).to_bits(),
                                "{times:?} moves at {time} with delay {delay}"
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(ordered_moves, 14);
        assert_eq!(ordered_clicks, 12);
    }

    fn new_project_press_spring() -> Option<PressSpring> {
        Some(PressSpring {
            tension: 125.0,
            mass: 1.5,
            friction: 12.0,
        })
    }

    fn frame_ms(frame: u32) -> f64 {
        f64::from(frame) * 1000.0 / 60.0
    }

    #[test]
    fn a_held_press_eases_down_before_the_press_and_back_after_the_release() {
        // Press at frame 492 (8200 ms), release 80 ms later.
        let clicks = vec![click_event(8200.0, true), click_event(8280.0, false)];
        let scale = |frame: u32| {
            held_press_scale(&clicks, frame_ms(frame), true, new_project_press_spring())
        };
        // At rest until the press is 500 ms away, easing from the frame it
        // comes within reach.
        assert_eq!(scale(400), 1.0);
        assert_eq!(scale(461), 1.0);
        assert!((f64::from(scale(462)) - 0.9989).abs() < 0.0005);
        // Deep in by the press, held through it, and never below 0.9.
        for (frame, expected) in [(470, 0.945), (480, 0.909), (492, 0.901), (497, 0.922)] {
            let value = f64::from(scale(frame));
            assert!((value - expected).abs() < 0.002, "frame {frame}: {value}");
        }
        for frame in 440..560 {
            assert!(scale(frame) >= 0.9 - 1e-6);
        }
        // Back to full size, smoothly, within half a second of the release.
        assert!((f64::from(scale(504)) - 0.972).abs() < 0.002);
        assert!(scale(520) > 0.99);
        assert_eq!(scale(560), 1.0);
    }

    #[test]
    fn a_held_press_holds_through_a_drag() {
        let clicks = vec![click_event(1000.0, true), click_event(4000.0, false)];
        let scale =
            |time_ms: f64| held_press_scale(&clicks, time_ms, true, new_project_press_spring());
        assert_eq!(scale(2500.0), 0.9);
        // The release is 500 ms away: the cursor already grows back.
        assert_eq!(scale(3450.0), 0.9);
        assert!(scale(3600.0) > 0.9);
        assert_eq!(scale(6000.0), 1.0);
    }

    #[test]
    fn a_held_press_jumps_without_a_spring_and_ignores_click_order() {
        let ordered = vec![click_event(1000.0, true), click_event(1080.0, false)];
        assert_eq!(held_press_scale(&ordered, 400.0, true, None), 1.0);
        assert_eq!(held_press_scale(&ordered, 600.0, true, None), 0.9);
        assert_eq!(held_press_scale(&ordered, 1040.0, true, None), 1.0);

        let unordered = vec![ordered[1].clone(), ordered[0].clone()];
        for time_ms in [550.0, 700.0, 990.0, 1100.0, 1300.0] {
            assert_eq!(
                held_press_scale(&ordered, time_ms, true, new_project_press_spring()),
                held_press_scale(&unordered, time_ms, false, new_project_press_spring()),
            );
        }
    }

    #[test]
    fn a_held_press_reads_the_same_at_any_frame_rate() {
        let clicks = vec![click_event(1000.0, true), click_event(1080.0, false)];
        // A 30 fps frame lands on every other 60 Hz step.
        for frame in 0..60 {
            let at_30 = f64::from(frame) * 1000.0 / 30.0;
            assert_eq!(
                held_press_scale(&clicks, at_30, true, new_project_press_spring()),
                held_press_scale(
                    &clicks,
                    frame_ms(frame * 2),
                    true,
                    new_project_press_spring()
                ),
            );
        }
    }

    #[test]
    fn the_path_blur_kernel_runs_only_for_new_screen_motion() {
        assert_eq!(cursor_path_kernel(&ProjectConfiguration::default()), 0.0);
        assert_eq!(
            cursor_path_kernel(&ProjectConfiguration::for_new_project()),
            1.0
        );
    }

    const QUAD_TAP_RANGE: &str = "fn quad_tap_range(";

    fn without_tap_culling(source: &str) -> String {
        assert!(source.contains(QUAD_TAP_RANGE));
        source.replacen(
            QUAD_TAP_RANGE,
            "fn quad_tap_range(span: vec2<f32>, taps: f32, phase: f32, frag_pos: vec2<f32>) -> vec2<i32> {\n    return vec2<i32>(0, i32(taps) - 1);\n}\n\nfn culled_quad_tap_range(",
            1,
        )
    }

    struct CursorShaderHarness {
        device: wgpu::Device,
        queue: wgpu::Queue,
        cursor: wgpu::Texture,
        target: wgpu::Texture,
        readback: wgpu::Buffer,
        padded_row_bytes: u32,
    }

    impl CursorShaderHarness {
        const WIDTH: u32 = 160;
        const HEIGHT: u32 = 120;

        fn new() -> Option<Self> {
            let instance = crate::create_wgpu_instance_sync();
            let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
            else {
                eprintln!("No GPU adapter available; skipping cursor shader pixel tests");
                return None;
            };
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).unwrap();
            let arrow = cap_cursor_info::CursorShapeMacOS::Arrow
                .resolve()
                .expect("macOS arrow cursor asset");
            let rasterized = rasterize_svg_cursor(arrow.raw).expect("rasterized macOS arrow");
            let mips = premultiplied_rgba_mip_chain(&rasterized.rgba, rasterized.dimensions);
            let cursor = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: rasterized.dimensions.0,
                    height: rasterized.dimensions.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mips.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (mip_level, level) in mips.iter().enumerate() {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &cursor,
                        mip_level: mip_level as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &level.rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * level.dimensions.0),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width: level.dimensions.0,
                        height: level.dimensions.1,
                        depth_or_array_layers: 1,
                    },
                );
            }
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: Self::WIDTH,
                    height: Self::HEIGHT,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let padded_row_bytes = (Self::WIDTH * 4).div_ceil(256) * 256;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded_row_bytes * Self::HEIGHT),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            Some(Self {
                device,
                queue,
                cursor,
                target,
                readback,
                padded_row_bytes,
            })
        }

        fn render(&self, statics: &Statics, uniforms: &CursorUniforms) -> Vec<u8> {
            let bind_group = statics.create_bind_group(&self.device, &self.cursor);
            self.queue
                .write_buffer(&statics.uniform_buffer, 0, bytemuck::bytes_of(uniforms));
            let view = self.target.create_view(&Default::default());
            let mut encoder = self.device.create_command_encoder(&Default::default());
            {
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
                pass.set_pipeline(&statics.render_pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..4, 0..1);
            }
            encoder.copy_texture_to_buffer(
                self.target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(self.padded_row_bytes),
                        rows_per_image: Some(Self::HEIGHT),
                    },
                },
                self.target.size(),
            );
            self.queue.submit([encoder.finish()]);
            let (sender, receiver) = std::sync::mpsc::channel();
            self.readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    sender
                        .send(result)
                        .expect("readback receiver remains alive");
                });
            self.device
                .poll(wgpu::PollType::Wait)
                .expect("poll cursor render");
            receiver
                .recv()
                .expect("readback callback")
                .expect("map cursor render");
            let row_bytes = (Self::WIDTH * 4) as usize;
            let pixels = self
                .readback
                .slice(..)
                .get_mapped_range()
                .chunks_exact(self.padded_row_bytes as usize)
                .flat_map(|row| row[..row_bytes].to_vec())
                .collect();
            self.readback.unmap();
            pixels
        }
    }

    fn blur_cases() -> Vec<(&'static str, CursorUniforms)> {
        let still = CursorUniforms {
            position_size: [70.0, 50.0, 20.0, 28.0],
            output_size: [160.0, 120.0, 0.0, 0.0],
            screen_bounds: [12.0, 10.0, 148.0, 110.0],
            motion_vector_strength: [0.0, 0.0, 0.0, 1.0],
            rotation_params: [0.0, 0.12, 0.18, 0.0],
            color_adjust_a: [0.0; 4],
            color_adjust_b: [0.0; 4],
            grain_params: [0.0; 4],
            screen_blur: [0.0; 4],
            screen_card: [12.0, 10.0, 136.0, 100.0],
            screen_reach: [0.0; 4],
        };
        let path = [0.0, 1.0, 0.0, 0.0];
        let pan = [1.0, -24.0, 16.0, 0.0];
        let zoom = [2.0, 0.25, 0.3, -0.35];
        let flick = [32.0, 21.0, 1.0, 1.0];
        let zoomed = [105.0, 70.0, 20.0, 28.0];
        vec![
            ("still", still),
            (
                "flick unrotated",
                CursorUniforms {
                    motion_vector_strength: [32.0, 0.0, 1.0, 1.0],
                    rotation_params: [0.0; 4],
                    ..still
                },
            ),
            (
                "flick",
                CursorUniforms {
                    motion_vector_strength: flick,
                    ..still
                },
            ),
            (
                "flick path",
                CursorUniforms {
                    motion_vector_strength: flick,
                    screen_reach: path,
                    ..still
                },
            ),
            (
                "pan",
                CursorUniforms {
                    screen_blur: pan,
                    ..still
                },
            ),
            (
                "pan path",
                CursorUniforms {
                    screen_blur: pan,
                    screen_reach: path,
                    ..still
                },
            ),
            (
                "pan and flick",
                CursorUniforms {
                    motion_vector_strength: [28.0, -17.0, 1.0, 1.0],
                    screen_blur: pan,
                    ..still
                },
            ),
            (
                "pan and flick path",
                CursorUniforms {
                    motion_vector_strength: [28.0, -17.0, 1.0, 1.0],
                    screen_blur: pan,
                    screen_reach: path,
                    ..still
                },
            ),
            (
                "zoom",
                CursorUniforms {
                    position_size: zoomed,
                    screen_blur: zoom,
                    screen_reach: [28.0, 0.0, 0.0, 0.0],
                    ..still
                },
            ),
            (
                "zoom path",
                CursorUniforms {
                    position_size: zoomed,
                    screen_blur: zoom,
                    screen_reach: [28.0, 1.0, 0.0, 0.0],
                    ..still
                },
            ),
            (
                "zoom and flick",
                CursorUniforms {
                    position_size: zoomed,
                    motion_vector_strength: [24.0, 16.0, 1.0, 1.0],
                    screen_blur: zoom,
                    screen_reach: [28.0, 0.0, 0.0, 0.0],
                    ..still
                },
            ),
            (
                "zoom and flick path",
                CursorUniforms {
                    position_size: zoomed,
                    motion_vector_strength: [24.0, 16.0, 1.0, 1.0],
                    screen_blur: zoom,
                    screen_reach: [28.0, 1.0, 0.0, 0.0],
                    ..still
                },
            ),
            (
                "zoom centred on a pixel",
                CursorUniforms {
                    screen_blur: [2.0, (80.5 - 12.0) / 136.0, (60.5 - 10.0) / 100.0, 0.4],
                    screen_reach: [24.0, 1.0, 0.0, 0.0],
                    ..still
                },
            ),
            (
                "clipped by the card and graded",
                CursorUniforms {
                    position_size: [9.0, 50.0, 20.0, 28.0],
                    motion_vector_strength: [-20.0, 10.0, 1.0, 0.85],
                    screen_blur: [1.0, 18.0, -9.0, 0.0],
                    screen_reach: path,
                    color_adjust_a: [0.2, 0.15, 0.1, 0.05],
                    color_adjust_b: [0.05, 0.1, 0.1, 0.2],
                    grain_params: [0.15, 3.0, 1.0, 0.0],
                    ..still
                },
            ),
        ]
    }

    fn max_channel_difference(a: &[u8], b: &[u8]) -> u8 {
        a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
    }

    #[test]
    fn skipping_empty_blur_taps_leaves_every_mode_unchanged() {
        let Some(harness) = CursorShaderHarness::new() else {
            return;
        };
        for (shader, entry) in [
            (CURSOR_SHADER, "fs_main"),
            (CURSOR_SOFTWARE_GL_SHADER, "fs_preview"),
        ] {
            let culled = Statics::with_shader(&harness.device, shader, entry);
            let every_tap =
                Statics::with_shader(&harness.device, &without_tap_culling(shader), entry);
            for (name, uniforms) in blur_cases() {
                let expected = harness.render(&every_tap, &uniforms);
                let actual = harness.render(&culled, &uniforms);
                assert!(
                    expected.chunks_exact(4).any(|pixel| pixel[3] > 0),
                    "{entry} {name}: nothing drawn"
                );
                let difference = max_channel_difference(&actual, &expected);
                assert!(
                    difference <= 1,
                    "{entry} {name}: {difference}/255 from sampling every tap"
                );
            }
        }
    }
}
