use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use super::SourceBindGroups;
use crate::ProjectUniforms;
use crate::camera3d::{CAMERA3D_BLUR_BASE_HEIGHT, camera3d_inverse_homography};
use cap_project::Camera3DBlurMode;

/// Which blur kernel runs this frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Camera3DBlurKind {
    /// Separable gaussian: horizontal pass then vertical pass.
    Gaussian,
    /// Single-pass ring-disc bokeh.
    Bokeh,
}

/// Warps the composed content texture through the timeline's 3D camera pose
/// and applies a screen-space focus blur.
/// See `shaders/camera3d.wgsl` and `shaders/camera3d-blur.wgsl`.
pub struct Camera3DLayer {
    warp_active: bool,
    blur_kind: Option<Camera3DBlurKind>,
    sampler: wgpu::Sampler,
    warp_uniforms_buffer: wgpu::Buffer,
    warp_pipeline: Camera3DPipeline,
    cached_warp_uniforms: Option<Camera3DUniforms>,
    // Separate H/V buffers: both passes are encoded before submission, so a
    // single buffer would make the H pass read the V parameters.
    blur_h_buffer: wgpu::Buffer,
    blur_v_buffer: wgpu::Buffer,
    blur_pipeline: Camera3DBlurPipeline,
    cached_blur_uniforms: Option<(Camera3DBlurUniforms, Camera3DBlurUniforms)>,
    bind_groups: SourceBindGroups,
}

impl Camera3DLayer {
    pub fn new(device: &wgpu::Device) -> Self {
        let make_blur_buffer = |label: &str| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&[Camera3DBlurUniforms::default()]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        Self {
            warp_active: false,
            blur_kind: None,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            }),
            warp_uniforms_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Camera3D Uniform Buffer"),
                contents: bytemuck::cast_slice(&[Camera3DUniforms::default()]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            }),
            warp_pipeline: Camera3DPipeline::new(device),
            cached_warp_uniforms: None,
            blur_h_buffer: make_blur_buffer("Camera3D Blur H Uniform Buffer"),
            blur_v_buffer: make_blur_buffer("Camera3D Blur V Uniform Buffer"),
            blur_pipeline: Camera3DBlurPipeline::new(device),
            cached_blur_uniforms: None,
            bind_groups: SourceBindGroups::default(),
        }
    }

    /// Whether the warp pass should run this frame.
    pub fn is_active(&self) -> bool {
        self.warp_active
    }

    pub fn blur_kind(&self) -> Option<Camera3DBlurKind> {
        self.blur_kind
    }

    pub fn prepare(&mut self, queue: &wgpu::Queue, uniforms: &ProjectUniforms) {
        self.warp_active = false;
        self.blur_kind = None;

        let Some(frame) = uniforms.camera3d else {
            return;
        };
        let (out_w, out_h) = (uniforms.output_size.0.max(1), uniforms.output_size.1.max(1));
        let aspect = out_w as f64 / out_h as f64;

        if let Some(pose) = frame.pose
            && let Some(homography) =
                camera3d_inverse_homography(&pose, aspect, uniforms.camera3d_zoom.as_ref())
        {
            let rows = homography.inverse_rows;
            let (hx, hy) = homography.half_extents;
            let warp_uniforms = Camera3DUniforms {
                inv_row0: [rows[0][0], rows[0][1], rows[0][2], 0.0],
                inv_row1: [rows[1][0], rows[1][1], rows[1][2], hx],
                inv_row2: [rows[2][0], rows[2][1], rows[2][2], hy],
            };

            if self.cached_warp_uniforms.as_ref() != Some(&warp_uniforms) {
                queue.write_buffer(
                    &self.warp_uniforms_buffer,
                    0,
                    bytemuck::cast_slice(&[warp_uniforms]),
                );
                self.cached_warp_uniforms = Some(warp_uniforms);
            }
            self.warp_active = true;
        }

        if let Some(blur) = frame.blur {
            // Strength is authored at 1080p output height; scale so preview
            // and export produce the same look.
            let strength_px = (blur.strength * out_h as f64 / CAMERA3D_BLUR_BASE_HEIGHT) as f32;
            let mode = match blur.mode {
                Camera3DBlurMode::None => return,
                Camera3DBlurMode::Radial => 1.0,
                Camera3DBlurMode::Directional => 2.0,
                Camera3DBlurMode::TiltShift => 3.0,
            };
            let params = |pass: f32| Camera3DBlurUniforms {
                params0: [pass, mode, strength_px, blur.falloff as f32],
                params1: [
                    blur.focus_x as f32,
                    blur.focus_y as f32,
                    blur.focus_size as f32,
                    blur.angle as f32,
                ],
                params2: [blur.dir_position as f32, out_w as f32, out_h as f32, 0.0],
            };
            let (h, v) = if blur.bokeh {
                // Bokeh is single-pass; only the "V" slot is used.
                (params(2.0), params(2.0))
            } else {
                (params(0.0), params(1.0))
            };

            if self.cached_blur_uniforms.as_ref() != Some(&(h, v)) {
                if !blur.bokeh {
                    // Bokeh never reads the H buffer (lib.rs only runs the V
                    // pass for it), so skip the redundant upload.
                    queue.write_buffer(&self.blur_h_buffer, 0, bytemuck::cast_slice(&[h]));
                }
                queue.write_buffer(&self.blur_v_buffer, 0, bytemuck::cast_slice(&[v]));
                self.cached_blur_uniforms = Some((h, v));
            }
            self.blur_kind = Some(if blur.bokeh {
                Camera3DBlurKind::Bokeh
            } else {
                Camera3DBlurKind::Gaussian
            });
        }
    }

    pub fn retain_views(&mut self, views: [&wgpu::TextureView; 2]) {
        self.bind_groups.retain_views(views);
    }

    #[cfg(test)]
    pub fn bind_groups_created(&self) -> usize {
        self.bind_groups.created()
    }

    pub fn render(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        device: &wgpu::Device,
        content_texture: &wgpu::TextureView,
    ) {
        let bind_group =
            self.bind_groups
                .get_or_create(&self.warp_uniforms_buffer, content_texture, || {
                    self.warp_pipeline.bind_group(
                        device,
                        &self.warp_uniforms_buffer,
                        content_texture,
                        &self.sampler,
                    )
                });
        pass.set_pipeline(&self.warp_pipeline.render_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Horizontal gaussian pass (or the single bokeh pass, which uses the V
    /// buffer via [`Self::render_blur_v`] instead).
    pub fn render_blur_h(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        device: &wgpu::Device,
        source_texture: &wgpu::TextureView,
    ) {
        self.render_blur(pass, device, false, source_texture);
    }

    pub fn render_blur_v(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        device: &wgpu::Device,
        source_texture: &wgpu::TextureView,
    ) {
        self.render_blur(pass, device, true, source_texture);
    }

    fn render_blur(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        device: &wgpu::Device,
        vertical: bool,
        source_texture: &wgpu::TextureView,
    ) {
        let buffer = if vertical {
            &self.blur_v_buffer
        } else {
            &self.blur_h_buffer
        };
        let bind_group = self.bind_groups.get_or_create(buffer, source_texture, || {
            self.blur_pipeline
                .bind_group(device, buffer, source_texture, &self.sampler)
        });
        pass.set_pipeline(&self.blur_pipeline.render_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, Default, PartialEq)]
struct Camera3DUniforms {
    inv_row0: [f32; 4],
    inv_row1: [f32; 4],
    inv_row2: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, Default, PartialEq)]
struct Camera3DBlurUniforms {
    params0: [f32; 4],
    params1: [f32; 4],
    params2: [f32; 4],
}

fn make_bind_group_layout(device: &wgpu::Device, label: &str) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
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
    })
}

fn make_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: wgpu::ShaderModuleDescriptor<'_>,
    layout: &wgpu::BindGroupLayout,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(shader);
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[layout],
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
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
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[],
                zero_initialize_workgroup_memory: false,
            },
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

fn make_bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    uniform_buffer: &wgpu::Buffer,
    texture_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(texture_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

struct Camera3DPipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    render_pipeline: wgpu::RenderPipeline,
}

impl Camera3DPipeline {
    fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = make_bind_group_layout(device, "camera3d Bind Group Layout");
        let render_pipeline = make_pipeline(
            device,
            "Camera3D Pipeline",
            wgpu::ShaderModuleDescriptor {
                label: Some("Camera3D Shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/camera3d.wgsl").into()),
            },
            &bind_group_layout,
            // The content texture is premultiplied; composite it over the
            // background that's already in the target.
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        Self {
            bind_group_layout,
            render_pipeline,
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        uniform_buffer: &wgpu::Buffer,
        texture_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        make_bind_group(
            device,
            "Camera3D Bind Group",
            &self.bind_group_layout,
            uniform_buffer,
            texture_view,
            sampler,
        )
    }
}

struct Camera3DBlurPipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    render_pipeline: wgpu::RenderPipeline,
}

impl Camera3DBlurPipeline {
    fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = make_bind_group_layout(device, "camera3d-blur Bind Group Layout");
        let render_pipeline = make_pipeline(
            device,
            "Camera3D Blur Pipeline",
            wgpu::ShaderModuleDescriptor {
                label: Some("Camera3D Blur Shader"),
                source: wgpu::ShaderSource::Wgsl(
                    include_str!("../shaders/camera3d-blur.wgsl").into(),
                ),
            },
            &bind_group_layout,
            wgpu::BlendState::REPLACE,
        );
        Self {
            bind_group_layout,
            render_pipeline,
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        uniform_buffer: &wgpu::Buffer,
        texture_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        make_bind_group(
            device,
            "Camera3D Blur Bind Group",
            &self.bind_group_layout,
            uniform_buffer,
            texture_view,
            sampler,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHADER: &str = include_str!("../shaders/camera3d-blur.wgsl");

    #[test]
    fn gaussian_recurrence_matches_normalized_kernel() {
        for coc in [1.0_f32, 2.0, 5.0, 20.0, 60.0, 120.0, 240.0] {
            let radius = (coc as usize).min(160);
            let sigma = coc * 0.5;
            let step_ratio = (-1.0 / (2.0 * sigma * sigma)).exp();
            let step_delta = step_ratio * step_ratio;
            let mut w = 1.0;
            let mut d = step_ratio;
            let mut weights = vec![1.0_f32];
            let mut exact = vec![1.0_f64];
            for i in 1..=radius {
                w *= d;
                d *= step_delta;
                weights.push(w);
                exact.push((-0.5 * (i as f64 / f64::from(sigma)).powi(2)).exp());
            }

            let total = 1.0 + 2.0 * weights[1..].iter().sum::<f32>();
            let exact_total = 1.0 + 2.0 * exact[1..].iter().sum::<f64>();
            let error: f64 = weights
                .iter()
                .zip(&exact)
                .enumerate()
                .map(|(i, (w, target))| {
                    let multiplicity = if i == 0 { 1.0 } else { 2.0 };
                    multiplicity * (f64::from(w / total) - target / exact_total).abs()
                })
                .sum();
            eprintln!("CoC {coc}, radius {radius}, normalized L1 error {error:e}");
            assert!(
                error <= 1.0 / 255.0,
                "CoC {coc}, normalized L1 error {error}"
            );
        }
    }

    #[test]
    fn bokeh_taps_match_disc_rings() {
        let (_, table) = SHADER.split_once("const BOKEH_TAPS:").unwrap();
        let (table, _) = table.split_once(");").unwrap();
        let mut taps = table.split("vec3<f32>(").skip(1);
        for ring in 1..=3 {
            let r = f64::from(ring) / 3.0;
            for j in 0..5 * ring {
                let angle = std::f64::consts::TAU * f64::from(j) / f64::from(5 * ring);
                let expected = [angle.cos() * r, -angle.sin() * r, 0.7 + 0.3 * r];
                let (values, _) = taps.next().unwrap().split_once(')').unwrap();
                let actual: Vec<f64> = values
                    .split(',')
                    .map(|v| v.trim().parse().unwrap())
                    .collect();
                assert_eq!(actual.len(), 3);
                for (value, target) in actual.iter().zip(expected) {
                    assert!(
                        (value - target).abs() < 1e-7,
                        "ring {ring}, tap {j}, {actual:?}"
                    );
                }
            }
        }
        assert!(taps.next().is_none());
    }

    fn test_pattern(width: u32, height: u32) -> Vec<u8> {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let pixel = if (x % 37, y % 41) == (1, 2) {
                    [255; 4]
                } else {
                    [
                        255 * ((x + y) % 2) as u8,
                        (255 * x / (width - 1)) as u8,
                        (255 * y / (height - 1)) as u8,
                        if (x / 23 + y / 29) % 2 == 0 { 255 } else { 0 },
                    ]
                };
                pixels.extend_from_slice(&pixel);
            }
        }
        pixels
    }

    fn check_gpu_parity(passes: &[f32], cases: &[(u32, u32, &[f32])]) {
        let instance = crate::create_wgpu_instance_sync();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("Skipping Camera3D blur parity, no GPU adapter");
            return;
        };
        eprintln!("Camera3D blur adapter {:?}", adapter.get_info());
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let layer = Camera3DLayer::new(&device);
        let blur = &layer.blur_pipeline;
        let (bindings_and_vertex, _) = SHADER.split_once("fn blur_amount").unwrap();
        let reference = make_pipeline(
            &device,
            "Reference Camera3D blur",
            wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    format!("{bindings_and_vertex}{REFERENCE}").into(),
                ),
            },
            &blur.bind_group_layout,
            wgpu::BlendState::REPLACE,
        );
        for &(width, height, strengths) in cases {
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let desc = wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            };
            let pixels = test_pattern(width, height);
            let source = device.create_texture_with_data(
                &queue,
                &desc,
                wgpu::util::TextureDataOrder::LayerMajor,
                &pixels,
            );
            let source_view = source.create_view(&Default::default());
            let target = device.create_texture(&wgpu::TextureDescriptor {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                ..desc
            });
            let target_view = target.create_view(&Default::default());
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 2 * pixels.len() as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let group =
                blur.bind_group(&device, &layer.blur_h_buffer, &source_view, &layer.sampler);

            let compare = |uniforms: Camera3DBlurUniforms| {
                queue.write_buffer(&layer.blur_h_buffer, 0, bytemuck::bytes_of(&uniforms));
                let mut encoder = device.create_command_encoder(&Default::default());
                for (index, pipeline) in [&reference, &blur.render_pipeline].into_iter().enumerate()
                {
                    let mut passes = crate::LayerPasses {
                        encoder: &mut encoder,
                        open: None,
                        split: false,
                    };
                    let pass =
                        passes.pass(&target_view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    pass.draw(0..3, 0..1);
                    passes.encoder().copy_texture_to_buffer(
                        target.as_image_copy(),
                        wgpu::TexelCopyBufferInfo {
                            buffer: &readback,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset: (index * pixels.len()) as u64,
                                bytes_per_row: Some(width * 4),
                                rows_per_image: None,
                            },
                        },
                        size,
                    );
                }
                queue.submit([encoder.finish()]);
                readback
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, |result| result.unwrap());
                device.poll(wgpu::PollType::Wait).unwrap();
                let data = readback.slice(..).get_mapped_range();
                let (expected, actual) = data.split_at(pixels.len());
                let [pass, mode, strength, _] = uniforms.params0;
                let mut max_diff = [0_u8; 4];
                for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
                    let channel = &mut max_diff[i % 4];
                    *channel = (*channel).max(a.abs_diff(*b));
                }
                if pass != 2.0 && strength < 1.0 {
                    assert!(
                        expected == pixels,
                        "subpixel Gaussian changed source pixels"
                    );
                    assert_eq!(max_diff, [0; 4]);
                } else {
                    assert!(expected != pixels, "reference did not blur {uniforms:?}");
                }
                drop(data);
                readback.unmap();
                eprintln!(
                    "{width}x{height} pass {pass} mode {mode} strength {strength} max RGBA {max_diff:?}"
                );
                // Hardware linear filtering uses 8-bit sub-texel weights, so an alternating 0/255
                // 1px checkerboard can differ by two levels at large radii even with exact exp().
                let red_limit = if pass != 2.0 && strength >= 40.0 {
                    2
                } else {
                    1
                };
                assert!(
                    max_diff[0] <= red_limit && max_diff[1..].iter().all(|&d| d <= 1),
                    "{uniforms:?}, max RGBA differences {max_diff:?}"
                );
            };

            for (mode, angle) in [(1.0, 0.0), (2.0, -1.3), (3.0, 0.35)] {
                for &strength in strengths {
                    for &pass in passes {
                        compare(Camera3DBlurUniforms {
                            params0: [pass, mode, strength, 0.0],
                            params1: [0.48, 0.72, 0.12, angle],
                            params2: [0.1, width as f32, height as f32, 0.0],
                        });
                    }
                }
            }
        }
    }

    #[test]
    fn gaussian_matches_reference_on_gpu() {
        check_gpu_parity(
            &[0.0, 1.0],
            &[
                (384, 1080, &[0.75, 1.0, 2.0, 5.0, 19.0, 40.0, 60.0]),
                (384, 2160, &[120.0]),
                (384, 4320, &[240.0]),
            ],
        );
    }

    #[test]
    fn bokeh_matches_reference_on_gpu() {
        check_gpu_parity(&[2.0], &[(512, 288, &[2.0, 19.0, 60.0])]);
    }

    const REFERENCE: &str = r#"
fn blur_amount(gl_uv: vec2<f32>) -> f32 {
    let mode = u.params0.y;
    let strength = u.params0.z;
    let falloff = u.params0.w;
    let resolution = u.params2.yz;
    let aspect = resolution.x / max(resolution.y, 1.0);

    let widen = 1.0 + falloff * 3.0;
    let curve = mix(2.0, 0.7, falloff);

    if (mode == 2.0) {
        let angle = u.params1.w;
        let dir = vec2<f32>(cos(angle), sin(angle));
        var diff = gl_uv - vec2<f32>(0.5);
        diff.x = diff.x * aspect;
        let projected = dot(diff, dir);
        let reach = aspect * 0.5 + 0.5;
        let threshold = mix(-reach, reach, u.params2.x);
        let d = max(projected - threshold, 0.0);
        let t = smoothstep(0.0, 0.7 * widen, d);
        return pow(t, curve) * strength;
    }

    var diff = gl_uv - u.params1.xy;
    diff.x = diff.x * aspect;

    var dist = 0.0;
    if (mode == 3.0) {
        let angle = u.params1.w;
        let perp = vec2<f32>(sin(angle), cos(angle));
        let d = abs(dot(diff, perp));
        let band = u.params1.z * 0.5;
        dist = max(d - band, 0.0);
    } else {
        dist = length(diff);
    }

    let edge = u.params1.z * 0.5;
    let t = smoothstep(0.0, (edge + 0.35) * widen, dist - edge);
    return pow(t, curve) * strength;
}

fn gaussian(gl_uv: vec2<f32>, screen_uv: vec2<f32>, horizontal: bool) -> vec4<f32> {
    let coc = blur_amount(gl_uv);
    let center = textureSampleLevel(t_source, s_source, screen_uv, 0.0);
    if (coc < 0.5) {
        return center;
    }

    let resolution = u.params2.yz;
    let texel = 1.0 / max(resolution, vec2<f32>(1.0));
    let radius_cap = min(resolution.y * (40.0 / 1080.0), 160.0);
    let radius = i32(min(coc, radius_cap));
    let sigma = coc * 0.5;
    let inv_sigma2 = 1.0 / (2.0 * sigma * sigma);

    var color = vec4<f32>(0.0);
    var total = 0.0;
    for (var i = -radius; i <= radius; i++) {
        let fi = f32(i);
        let weight = exp(-fi * fi * inv_sigma2);
        var offset: vec2<f32>;
        if (horizontal) {
            offset = vec2<f32>(texel.x * fi, 0.0);
        } else {
            offset = vec2<f32>(0.0, texel.y * fi);
        }
        color += textureSampleLevel(t_source, s_source, screen_uv + offset, 0.0) * weight;
        total += weight;
    }
    return color / max(total, 1e-6);
}

fn bokeh(gl_uv: vec2<f32>, screen_uv: vec2<f32>) -> vec4<f32> {
    let coc = blur_amount(gl_uv);
    let center = textureSampleLevel(t_source, s_source, screen_uv, 0.0);
    if (coc < 0.5) {
        return center;
    }

    let resolution = u.params2.yz;
    let texel = 1.0 / max(resolution, vec2<f32>(1.0));
    let aspect = resolution.x / max(resolution.y, 1.0);
    let ring_step = coc / 3.0;

    var acc = center;
    var wsum = 1.0;
    for (var ring = 1; ring <= 3; ring++) {
        let ring_samples = ring * 5;
        let r = f32(ring) * ring_step;
        let ring_weight = mix(1.0, f32(ring) / 3.0, 0.3);
        for (var j = 0; j < 15; j++) {
            if (j >= ring_samples) {
                break;
            }
            let a = 6.28318530718 * f32(j) / f32(ring_samples);
            let offset = vec2<f32>(cos(a) / aspect, sin(a)) * r * texel.y;
            let s = textureSampleLevel(t_source, s_source, screen_uv + vec2<f32>(offset.x, -offset.y), 0.0);
            let luma = dot(s.rgb, vec3<f32>(0.299, 0.587, 0.114));
            let gain = 1.0 + smoothstep(0.7, 1.0, luma) * 1.5;
            acc += s * ring_weight * gain;
            wsum += ring_weight * gain;
        }
    }
    return acc / wsum;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let gl_uv = vec2<f32>(in.screen_uv.x, 1.0 - in.screen_uv.y);
    let pass_kind = u.params0.x;
    if (pass_kind == 2.0) {
        return bokeh(gl_uv, in.screen_uv);
    }
    return gaussian(gl_uv, in.screen_uv, pass_kind == 0.0);
}
"#;
}
