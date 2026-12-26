use bytemuck::{Pod, Zeroable};
use cap_project::AnimatedGradientConfig;
use wgpu::util::DeviceExt;

use crate::ProjectUniforms;

const MAX_SURFACE_DIMENSION: u32 = 1280;
const TAU: f32 = std::f32::consts::TAU;

#[inline]
fn wgsl_fract(x: f32) -> f32 {
    x - x.floor()
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct AnimatedGradientUniforms {
    stops: [[f32; 4]; 5],
    flow: [f32; 4],
    lighting: [f32; 4],
    texture: [f32; 4],
    motion: [f32; 4],
    output: [f32; 4],
    /// 1 to draw an ordered dither of the palette, then the dither's cell in
    /// output pixels.
    dither: [f32; 4],
    flow_basis: [f32; 4],
    surface_extra: [f32; 4],
    grain_hash: [u32; 4],
    wave_ab: [[f32; 4]; 12],
    phase_amp: [[f32; 4]; 12],
}

/// The dither's cell in output pixels: `size` is set against a 1080p frame,
/// so the pattern keeps its look at every export size and in the preview.
fn dither_cell(size: f32, output: (u32, u32)) -> f32 {
    (size * output.1.min(output.0) as f32 / 1080.0)
        .round()
        .max(1.0)
}

struct PrecomputedHarmonics {
    wave_ab: [[f32; 4]; 12],
    base_phases: [[f32; 2]; 12],
    norm_amps: [[f32; 2]; 12],
}

fn precompute_harmonic_fields(motion_z: f32, motion_w: f32, detail: u32) -> PrecomputedHarmonics {
    let mut wave_ab = [[0.0; 4]; 12];
    let mut base_phases = [[0.0; 2]; 12];
    let mut norm_amps = [[0.0; 2]; 12];

    let mut weight = 0.0f32;
    let mut amp = 1.0f32;
    for _ in 0..detail {
        weight += amp;
        amp *= 0.52;
    }

    for (field_idx, seed_offset) in [0.137f32, 0.713f32].into_iter().enumerate() {
        let base = field_idx * 6;
        let seed = motion_z * 0.7548777 + motion_w * 0.5698403 + seed_offset;
        let mut amplitude = 1.0f32;
        let mut frequency = 0.36f32;
        for level in 0..detail as usize {
            let index = level as f32;
            let angle = TAU * wgsl_fract(seed * 0.1732051 + index * 0.381966);
            let (sin_a, cos_a) = angle.sin_cos();
            let wave_a_x = cos_a * frequency;
            let wave_a_y = sin_a * frequency;
            let wave_b_x = -sin_a * frequency * 1.17;
            let wave_b_y = cos_a * frequency * 1.17;
            wave_ab[base + level] = [
                TAU * wave_a_x,
                TAU * wave_a_y,
                TAU * wave_b_x,
                TAU * wave_b_y,
            ];
            let phase_a = TAU * wgsl_fract(seed * 0.618034 + index * 0.4142136);
            let phase_b = TAU * wgsl_fract(seed * 0.2718282 + index * 0.7320508 + 0.37);
            base_phases[base + level] = [phase_a, phase_b];
            norm_amps[base + level] = [amplitude * 0.62 / weight, amplitude * 0.38 / weight];
            amplitude *= 0.52;
            frequency *= 1.86;
        }
    }

    PrecomputedHarmonics {
        wave_ab,
        base_phases,
        norm_amps,
    }
}

fn fill_phase_amp(
    phase_amp: &mut [[f32; 4]; 12],
    base_phases: &[[f32; 2]; 12],
    norm_amps: &[[f32; 2]; 12],
    time: f32,
    detail: u32,
) {
    for (field_idx, field_time) in [time, time * 0.79].into_iter().enumerate() {
        let base = field_idx * 6;
        for level in 0..detail as usize {
            let index = level as f32;
            let [pa, pb] = base_phases[base + level];
            let [aa, ab] = norm_amps[base + level];
            phase_amp[base + level] = [
                pa + field_time * (0.82 + index * 0.11),
                pb - field_time * (0.57 + index * 0.08),
                aa,
                ab,
            ];
        }
    }
}

fn grain_seed_time(motion_z: f32, motion_w: f32, time: f32) -> u32 {
    let seed_low = (motion_z.max(0.0) * 1024.0).round() as u32;
    let seed_high = (motion_w.max(0.0) * 1024.0).round() as u32;
    let seed = seed_low | (seed_high << 16);
    let time_cell = (time.abs() * 24.0).floor().max(0.0) as u32;
    seed ^ time_cell.wrapping_mul(0xc2b2ae35)
}

impl AnimatedGradientUniforms {
    fn same_surface(&self, other: &Self) -> bool {
        self.stops == other.stops
            && self.flow[2..4] == other.flow[2..4]
            && self.lighting == other.lighting
            && self.flow_basis == other.flow_basis
            && self.surface_extra[0] == other.surface_extra[0]
            && self.surface_extra[3] == other.surface_extra[3]
            && self.grain_hash[1..3] == other.grain_hash[1..3]
            && self.wave_ab == other.wave_ab
            && self.phase_amp == other.phase_amp
    }

    fn build(
        config: &AnimatedGradientConfig,
        output: (u32, u32),
        seconds: f64,
    ) -> (Self, [[f32; 2]; 12], [[f32; 2]; 12]) {
        let mut stops = [[0.0; 4]; 5];
        for (output, stop) in stops.iter_mut().zip(&config.color_stops) {
            *output = [
                stop.color[0] as f32 / 255.0,
                stop.color[1] as f32 / 255.0,
                stop.color[2] as f32 / 255.0,
                stop.position / 100.0,
            ];
        }
        let flow_angle = config.direction.to_radians();
        let (dir_y, dir_x) = flow_angle.sin_cos();
        let projection_span = (dir_x.abs() + dir_y.abs()).max(0.00001);
        let out_x = output.0 as f32;
        let out_y = output.1 as f32;
        let aspect = out_x.max(1.0) / out_y.max(1.0);
        let time = (seconds * f64::from(config.motion_speed) / 50.0) as f32;
        let motion_z = (config.seed & 65535) as f32 / 1024.0;
        let motion_w = (config.seed >> 16) as f32 / 1024.0;
        let detail = config.detail.round().clamp(1.0, 6.0) as u32;
        let stop_count = (config.color_stops.len() as f32).round().clamp(2.0, 5.0) as u32;
        let PrecomputedHarmonics {
            wave_ab,
            base_phases,
            norm_amps,
        } = precompute_harmonic_fields(motion_z, motion_w, detail);
        let mut phase_amp = [[0.0; 4]; 12];
        fill_phase_amp(&mut phase_amp, &base_phases, &norm_amps, time, detail);
        let exposure = config.exposure / 100.0;
        let ripple_size = (config.ripples * 0.03).max(0.05);
        let uniforms = Self {
            stops,
            flow: [
                flow_angle,
                config.flow_scale,
                config.flow_strength / 100.0,
                config.curvature / 100.0,
            ],
            lighting: [
                config.relief / 100.0,
                config.light / 100.0,
                config.shade / 100.0,
                config.ripples * 0.03,
            ],
            texture: [
                config.grain_amount / 100.0,
                config.grain_size,
                exposure,
                config.contrast / 100.0,
            ],
            motion: [time, config.vibrance / 100.0, motion_z, motion_w],
            output: [out_x, out_y, config.color_stops.len() as f32, config.detail],
            dither: [
                f32::from(u8::from(
                    config.style == cap_project::AnimatedGradientStyle::Dither,
                )),
                dither_cell(config.dither_size, output),
                0.0,
                0.0,
            ],
            flow_basis: [dir_x, dir_y, 1.0 / projection_span, aspect],
            surface_extra: [
                config.flow_scale.max(0.2),
                exposure.exp2(),
                config.grain_size.max(0.5),
                1.0 / ripple_size,
            ],
            grain_hash: [
                grain_seed_time(motion_z, motion_w, time),
                detail,
                stop_count,
                0,
            ],
            wave_ab,
            phase_amp,
        };
        (uniforms, base_phases, norm_amps)
    }

    #[cfg(test)]
    fn new(config: &AnimatedGradientConfig, output: (u32, u32), seconds: f64) -> Self {
        Self::build(config, output, seconds).0
    }
}

pub struct AnimatedGradientLayer {
    config: AnimatedGradientConfig,
    motion_speed: f64,
    uniforms: AnimatedGradientUniforms,
    base_phases: [[f32; 2]; 12],
    norm_amps: [[f32; 2]; 12],
    buffer: wgpu::Buffer,
    surface_pipeline: wgpu::RenderPipeline,
    surface_bind_group: wgpu::BindGroup,
    composite_pipeline: wgpu::RenderPipeline,
    composite_layout: wgpu::BindGroupLayout,
    composite_bind_group: wgpu::BindGroup,
    surface_view: wgpu::TextureView,
    surface_size: (u32, u32),
    sampler: wgpu::Sampler,
    surface_dirty: bool,
}

fn surface_size(output: (u32, u32)) -> (u32, u32) {
    let scale = (MAX_SURFACE_DIMENSION as f64 / output.0.max(output.1).max(1) as f64).min(1.0);
    (
        (output.0 as f64 * scale).round().max(1.0) as u32,
        (output.1 as f64 * scale).round().max(1.0) as u32,
    )
}

impl AnimatedGradientLayer {
    pub fn new(
        device: &wgpu::Device,
        config: AnimatedGradientConfig,
        project: &ProjectUniforms,
    ) -> Self {
        let normalized = config.normalized();
        let (uniforms, base_phases, norm_amps) = AnimatedGradientUniforms::build(
            &normalized,
            project.output_size,
            f64::from(project.frame_number) / f64::from(project.frame_rate.max(1)),
        );
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Animated gradient uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let surface_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Animated gradient surface layout"),
            entries: &[uniform_entry],
        });
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Animated gradient composite layout"),
            entries: &[
                uniform_entry,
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
        let shader =
            device.create_shader_module(wgpu::include_wgsl!("../shaders/animated-gradient.wgsl"));
        let pipeline = |layout: &wgpu::BindGroupLayout, entry, format| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Animated gradient pipeline layout"),
                bind_group_layouts: &[layout],
                push_constant_ranges: &[],
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        };
        let surface_pipeline = pipeline(
            &surface_layout,
            "fs_surface",
            wgpu::TextureFormat::Rgba16Float,
        );
        let composite_pipeline = pipeline(
            &composite_layout,
            "fs_main",
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let surface_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Animated gradient surface bind group"),
            layout: &surface_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Animated gradient sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let surface_size = surface_size(project.output_size);
        let surface_view = Self::surface_view(device, surface_size);
        let composite_bind_group =
            Self::composite_bind_group(device, &composite_layout, &buffer, &surface_view, &sampler);
        Self {
            config,
            motion_speed: f64::from(normalized.motion_speed) / 50.0,
            uniforms,
            base_phases,
            norm_amps,
            buffer,
            surface_pipeline,
            surface_bind_group,
            composite_pipeline,
            composite_layout,
            composite_bind_group,
            surface_view,
            surface_size,
            sampler,
            surface_dirty: true,
        }
    }

    fn surface_view(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Animated gradient surface"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }

    fn composite_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Animated gradient composite bind group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: AnimatedGradientConfig,
        project: &ProjectUniforms,
    ) {
        let seconds = f64::from(project.frame_number) / f64::from(project.frame_rate.max(1));
        let mut uniforms = self.uniforms;
        if self.config != config {
            let normalized = config.normalized();
            let (built, base_phases, norm_amps) =
                AnimatedGradientUniforms::build(&normalized, project.output_size, seconds);
            uniforms = built;
            self.base_phases = base_phases;
            self.norm_amps = norm_amps;
            self.motion_speed = f64::from(normalized.motion_speed) / 50.0;
            self.config = config;
        }
        let time = (seconds * self.motion_speed) as f32;
        if uniforms.motion[0] != time {
            uniforms.motion[0] = time;
            let detail = uniforms.grain_hash[1];
            fill_phase_amp(
                &mut uniforms.phase_amp,
                &self.base_phases,
                &self.norm_amps,
                time,
                detail,
            );
            uniforms.grain_hash[0] = grain_seed_time(uniforms.motion[2], uniforms.motion[3], time);
        }
        let out_x = project.output_size.0 as f32;
        let out_y = project.output_size.1 as f32;
        uniforms.output[0] = out_x;
        uniforms.output[1] = out_y;
        uniforms.flow_basis[3] = out_x.max(1.0) / out_y.max(1.0);
        uniforms.dither[1] =
            dither_cell(self.config.dither_size.clamp(1.0, 8.0), project.output_size);
        if uniforms != self.uniforms {
            if !self.uniforms.same_surface(&uniforms) {
                self.surface_dirty = true;
            }
            queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniforms));
            self.uniforms = uniforms;
        }
        let size = surface_size(project.output_size);
        if self.surface_size != size {
            self.surface_view = Self::surface_view(device, size);
            self.composite_bind_group = Self::composite_bind_group(
                device,
                &self.composite_layout,
                &self.buffer,
                &self.surface_view,
                &self.sampler,
            );
            self.surface_size = size;
            self.surface_dirty = true;
        }
    }

    pub fn render_surface(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.surface_dirty {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Animated gradient surface pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.surface_view,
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
        pass.set_pipeline(&self.surface_pipeline);
        pass.set_bind_group(0, &self.surface_bind_group, &[]);
        pass.draw(0..3, 0..1);
        self.surface_dirty = false;
    }

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.composite_pipeline);
        pass.set_bind_group(0, &self.composite_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{
        BackgroundSource, CursorEvents, ProjectConfiguration, RecordingMeta, RecordingMetaInner,
        StudioRecordingMeta, XY,
    };

    use crate::{
        BackgroundLayer, DecodedSegmentFrames, RenderOptions, RenderVideoConstants,
        ZoomTransformTimeline,
        frame_pipeline::{RenderSession, finish_encoder, flush_pending_readback},
    };

    #[test]
    fn bounded_surface_preserves_aspect_and_small_outputs() {
        assert_eq!(surface_size((3840, 2160)), (1280, 720));
        assert_eq!(surface_size((2160, 3840)), (720, 1280));
        assert_eq!(surface_size((320, 180)), (320, 180));
        assert_eq!(surface_size((0, 0)), (1, 1));
    }

    #[test]
    fn motion_is_deterministic_and_zero_speed_freezes_it() {
        let mut config = AnimatedGradientConfig::default();
        let at = |config: &AnimatedGradientConfig, seconds| {
            AnimatedGradientUniforms::new(config, (1920, 1080), seconds)
        };
        assert_eq!(at(&config, 2.0), at(&config, 2.0));
        assert_ne!(at(&config, 2.0), at(&config, 3.0));
        config.motion_speed = 0.0;
        assert_eq!(at(&config, 0.0), at(&config, 7200.0));
        assert_eq!(std::mem::size_of::<AnimatedGradientUniforms>(), 608);
    }

    async fn test_constants() -> RenderVideoConstants {
        let meta: StudioRecordingMeta = serde_json::from_value(serde_json::json!({
            "display": { "path": "synthetic.mp4", "fps": 30 }
        }))
        .unwrap();
        let recording = RecordingMeta {
            platform: None,
            project_path: Default::default(),
            pretty_name: "Animated gradient test".into(),
            sharing: None,
            inner: RecordingMetaInner::Studio(Box::new(meta.clone())),
            upload: None,
        };
        RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: XY::new(320, 180),
                camera_size: None,
                preserve_screen_alpha: false,
            },
            recording,
            meta,
        )
        .await
        .unwrap()
    }

    fn test_uniforms(constants: &RenderVideoConstants, frame: u32) -> ProjectUniforms {
        let project = std::sync::Arc::new(ProjectConfiguration::default());
        let cursor = CursorEvents::default();
        let frames = DecodedSegmentFrames {
            screen_size: constants.options.screen_size,
            screen_frame: None,
            camera_frame: None,
            segment_time: frame as f32 / 30.0,
            recording_time: frame as f32 / 30.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let mut zoom = ZoomTransformTimeline::from_project(
            &project,
            &cursor,
            60.0,
            constants.options.screen_size,
        );
        zoom.ensure_precomputed_until(60.0);
        let mut uniforms = ProjectUniforms::new(
            constants,
            &project,
            frame,
            30,
            XY::new(320, 180),
            &cursor,
            &frames,
            60.0,
            &zoom,
        );
        uniforms.output_size = (320, 180);
        uniforms
    }

    async fn pixels(
        layer: &mut BackgroundLayer,
        constants: &RenderVideoConstants,
        config: &AnimatedGradientConfig,
        frame: u32,
    ) -> Vec<u8> {
        background_pixels(
            layer,
            constants,
            BackgroundSource::AnimatedGradient {
                config: config.clone(),
            },
            frame,
            30,
            (320, 180),
        )
        .await
    }

    async fn background_pixels(
        layer: &mut BackgroundLayer,
        constants: &RenderVideoConstants,
        source: BackgroundSource,
        frame: u32,
        frame_rate: u32,
        size: (u32, u32),
    ) -> Vec<u8> {
        let mut uniforms = test_uniforms(constants, frame);
        uniforms.frame_rate = frame_rate;
        uniforms.output_size = size;
        layer
            .prepare(constants, &uniforms, source.into())
            .await
            .unwrap();
        let mut session = RenderSession::new(&constants.device, size.0, size.1);
        let mut encoder = constants.device.create_command_encoder(&Default::default());
        layer.render_surface(&mut encoder);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Animated gradient test"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: session.current_texture_view(),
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
            layer.render(&mut pass);
        }
        assert!(
            finish_encoder(
                &mut session,
                &constants.device,
                &constants.queue,
                &uniforms,
                encoder,
            )
            .await
            .unwrap()
            .is_none()
        );
        let frame = flush_pending_readback(&mut session, &constants.device)
            .await
            .unwrap()
            .unwrap();
        frame
            .data
            .chunks_exact(frame.padded_bytes_per_row as usize)
            .flat_map(|row| row[..size.0 as usize * 4].iter().copied())
            .collect()
    }

    #[tokio::test]
    #[ignore = "requires a graphics adapter"]
    async fn gpu_motion_seeking_freeze_and_color_stop_edges() {
        let constants = test_constants().await;
        let config = AnimatedGradientConfig::default();
        let mut layer = BackgroundLayer::new(&constants.device);
        let first = pixels(&mut layer, &constants, &config, 0).await;
        let later = pixels(&mut layer, &constants, &config, 900).await;
        assert_ne!(first, later);
        assert_eq!(first, pixels(&mut layer, &constants, &config, 0).await);
        if let Some(directory) = std::env::var_os("CAP_GRADIENT_TEST_OUTPUT") {
            std::fs::create_dir_all(&directory).unwrap();
            for (name, data) in [
                ("gradient-start.png", &first),
                ("gradient-later.png", &later),
            ] {
                image::RgbaImage::from_raw(320, 180, data.clone())
                    .unwrap()
                    .save(std::path::Path::new(&directory).join(name))
                    .unwrap();
            }
        }
        let frozen = AnimatedGradientConfig {
            motion_speed: 0.0,
            ..config
        };
        assert_eq!(
            pixels(&mut layer, &constants, &frozen, 0).await,
            pixels(&mut layer, &constants, &frozen, 900).await
        );
        let edges = AnimatedGradientConfig {
            color_stops: vec![
                cap_project::AnimatedGradientStop {
                    color: [255, 0, 0],
                    position: 25.0,
                },
                cap_project::AnimatedGradientStop {
                    color: [0, 0, 255],
                    position: 75.0,
                },
            ],
            direction: 0.0,
            flow_strength: 0.0,
            curvature: 0.0,
            relief: 0.0,
            light: 0.0,
            shade: 0.0,
            grain_amount: 0.0,
            ..frozen
        };
        let result = pixels(&mut layer, &constants, &edges, 0).await;
        assert_eq!(&result[..4], &[255, 0, 0, 255]);
        assert_eq!(&result[319 * 4..320 * 4], &[0, 0, 255, 255]);
        assert!(result.chunks_exact(4).all(|pixel| pixel[3] == 255));
    }

    #[tokio::test]
    #[ignore = "requires a graphics adapter"]
    async fn gpu_switching_backgrounds_resizing_and_frame_rate_parity() {
        let constants = test_constants().await;
        let mut layer = BackgroundLayer::new(&constants.device);
        let animated = BackgroundSource::AnimatedGradient {
            config: AnimatedGradientConfig::default(),
        };
        let legacy_sources = [
            BackgroundSource::Color {
                value: [33, 40, 66],
                alpha: 255,
            },
            BackgroundSource::Gradient {
                from: [31, 54, 190],
                to: [237, 116, 194],
                angle: 45,
                noise_intensity: None,
                noise_scale: None,
                animated: None,
                animation_speed: None,
            },
        ];
        for legacy in legacy_sources {
            let original =
                background_pixels(&mut layer, &constants, legacy.clone(), 0, 30, (320, 180)).await;
            let at_30fps =
                background_pixels(&mut layer, &constants, animated.clone(), 60, 30, (320, 180))
                    .await;
            let at_60fps = background_pixels(
                &mut layer,
                &constants,
                animated.clone(),
                120,
                60,
                (320, 180),
            )
            .await;
            assert_eq!(at_30fps, at_60fps);
            assert_ne!(original, at_30fps);
            let resized =
                background_pixels(&mut layer, &constants, animated.clone(), 60, 30, (180, 320))
                    .await;
            assert_eq!(resized.len(), 180 * 320 * 4);
            assert_eq!(
                at_30fps,
                background_pixels(&mut layer, &constants, animated.clone(), 60, 30, (320, 180))
                    .await
            );
            assert_eq!(
                original,
                background_pixels(&mut layer, &constants, legacy, 900, 30, (320, 180)).await
            );
        }
    }

    #[test]
    fn composite_only_uniform_changes_keep_surface_clean() {
        let base_config = AnimatedGradientConfig::default().normalized();
        let base = AnimatedGradientUniforms::new(&base_config, (1920, 1080), 0.0);

        let composite_variants = [
            AnimatedGradientConfig {
                exposure: base_config.exposure + 25.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                contrast: base_config.contrast + 20.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                vibrance: base_config.vibrance - 30.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                grain_amount: base_config.grain_amount + 15.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                grain_size: base_config.grain_size + 1.5,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                style: cap_project::AnimatedGradientStyle::Smooth,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                dither_size: base_config.dither_size + 2.0,
                ..base_config.clone()
            },
        ];

        for variant in composite_variants {
            let next = AnimatedGradientUniforms::new(&variant.normalized(), (1920, 1080), 0.0);
            assert_ne!(base, next);
            assert!(base.same_surface(&next));
        }

        let speed_only = AnimatedGradientConfig {
            motion_speed: base_config.motion_speed + 25.0,
            ..base_config.clone()
        };
        assert_eq!(
            base,
            AnimatedGradientUniforms::new(&speed_only.normalized(), (1920, 1080), 0.0)
        );

        for output in [(1280, 720), (3840, 2160)] {
            let next = AnimatedGradientUniforms::new(&base_config, output, 0.0);
            assert_ne!(base, next);
            assert!(base.same_surface(&next));
        }
    }

    #[test]
    fn surface_input_changes_require_surface_rerender() {
        let base_config = AnimatedGradientConfig::default().normalized();
        let base = AnimatedGradientUniforms::new(&base_config, (1920, 1080), 1.0);

        let mut recolored = base_config.clone();
        recolored.color_stops[0].color = [255, 0, 128];
        let surface_variants = [
            recolored,
            AnimatedGradientConfig {
                direction: base_config.direction + 15.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                flow_scale: base_config.flow_scale + 0.5,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                flow_strength: base_config.flow_strength + 10.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                curvature: base_config.curvature + 10.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                relief: base_config.relief + 10.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                light: base_config.light + 10.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                shade: base_config.shade + 10.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                ripples: base_config.ripples - 10.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                detail: 3.0,
                ..base_config.clone()
            },
            AnimatedGradientConfig {
                seed: base_config.seed.wrapping_add(1),
                ..base_config.clone()
            },
        ];

        for variant in surface_variants {
            let next = AnimatedGradientUniforms::new(&variant.normalized(), (1920, 1080), 1.0);
            assert_ne!(base, next);
            assert!(!base.same_surface(&next));
        }

        let rotated_aspect = AnimatedGradientUniforms::new(&base_config, (1080, 1920), 1.0);
        assert!(!base.same_surface(&rotated_aspect));

        let advanced_time = AnimatedGradientUniforms::new(&base_config, (1920, 1080), 1.5);
        assert!(!base.same_surface(&advanced_time));
    }

    #[test]
    fn hoisted_harmonic_uniforms_match_shader_formula_and_update_with_time() {
        for detail in [1.0f32, 3.0, 6.0] {
            for seed in [0u32, 42, u32::MAX] {
                let config = AnimatedGradientConfig {
                    detail,
                    seed,
                    ..AnimatedGradientConfig::default()
                }
                .normalized();
                let (mut u, base_phases, norm_amps) =
                    AnimatedGradientUniforms::build(&config, (1920, 1080), 4.25);
                let detail_u = detail.round().clamp(1.0, 6.0) as u32;
                assert_eq!(u.grain_hash[1], detail_u);

                let coord = [0.37f32, -0.21f32];
                for (field_idx, (seed_offset, field_time)) in
                    [(0.137f32, u.motion[0]), (0.713f32, u.motion[0] * 0.79)]
                        .into_iter()
                        .enumerate()
                {
                    let mut ref_val = 0.0f32;
                    let mut ref_gx = 0.0f32;
                    let mut ref_gy = 0.0f32;
                    let mut amp = 1.0f32;
                    let mut freq = 0.36f32;
                    let mut weight = 0.0f32;
                    let seed_val = u.motion[2] * 0.7548777 + u.motion[3] * 0.5698403 + seed_offset;
                    for level in 0..detail_u {
                        let idx = level as f32;
                        let angle = TAU * wgsl_fract(seed_val * 0.1732051 + idx * 0.381966);
                        let (dy, dx) = angle.sin_cos();
                        let wax = dx * freq;
                        let way = dy * freq;
                        let wbx = -dy * freq * 1.17;
                        let wby = dx * freq * 1.17;
                        let pa = TAU * wgsl_fract(seed_val * 0.618034 + idx * 0.4142136);
                        let pb = TAU * wgsl_fract(seed_val * 0.2718282 + idx * 0.7320508 + 0.37);
                        let ta = TAU * (coord[0] * wax + coord[1] * way)
                            + pa
                            + field_time * (0.82 + idx * 0.11);
                        let tb = TAU * (coord[0] * wbx + coord[1] * wby) + pb
                            - field_time * (0.57 + idx * 0.08);
                        ref_val += amp * (ta.sin() * 0.62 + tb.cos() * 0.38);
                        ref_gx += amp * TAU * (ta.cos() * wax * 0.62 - tb.sin() * wbx * 0.38);
                        ref_gy += amp * TAU * (ta.cos() * way * 0.62 - tb.sin() * wby * 0.38);
                        weight += amp;
                        amp *= 0.52;
                        freq *= 1.86;
                    }
                    ref_val /= weight;
                    ref_gx /= weight;
                    ref_gy /= weight;

                    let base = field_idx * 6;
                    let mut opt_val = 0.0f32;
                    let mut opt_gx = 0.0f32;
                    let mut opt_gy = 0.0f32;
                    for level in 0..detail_u as usize {
                        let w = u.wave_ab[base + level];
                        let p = u.phase_amp[base + level];
                        let ta = coord[0] * w[0] + coord[1] * w[1] + p[0];
                        let tb = coord[0] * w[2] + coord[1] * w[3] + p[1];
                        opt_val += ta.sin() * p[2] + tb.cos() * p[3];
                        opt_gx += ta.cos() * w[0] * p[2] - tb.sin() * w[2] * p[3];
                        opt_gy += ta.cos() * w[1] * p[2] - tb.sin() * w[3] * p[3];
                    }
                    assert!((opt_val - ref_val).abs() < 1e-5);
                    assert!((opt_gx - ref_gx).abs() < 1e-4);
                    assert!((opt_gy - ref_gy).abs() < 1e-4);
                }

                for seconds in [0.0, 0.02, 0.05, 1.5, 4.25] {
                    let time = (seconds * f64::from(config.motion_speed) / 50.0) as f32;
                    u.motion[0] = time;
                    fill_phase_amp(&mut u.phase_amp, &base_phases, &norm_amps, time, detail_u);
                    u.grain_hash[0] = grain_seed_time(u.motion[2], u.motion[3], time);
                    let fresh = AnimatedGradientUniforms::new(&config, (1920, 1080), seconds);
                    assert_eq!(u, fresh);
                    let seed_low = (u.motion[2].max(0.0) * 1024.0).round() as u32;
                    let seed_high = (u.motion[3].max(0.0) * 1024.0).round() as u32;
                    let expected_seed = seed_low | (seed_high << 16);
                    let expected_cell = (time.abs() * 24.0).floor().max(0.0) as u32;
                    assert_eq!(
                        u.grain_hash[0],
                        expected_seed ^ expected_cell.wrapping_mul(0xc2b2ae35)
                    );
                }
            }
        }
    }
}
