use bytemuck::{Pod, Zeroable};

use super::SourceBindGroups;
use crate::{LayerPasses, ProjectUniforms, RenderSession};

pub struct BlurLayer {
    pub blur_amount: f64,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    pipeline: BlurPipeline,
    output: (u32, u32),
    scale: u32,
    reduced: Option<ReducedBlur>,
    result: Option<(BlurResultKey, wgpu::Texture)>,
    bind_groups: SourceBindGroups,
}

/// Everything the blurred background depends on. While it matches, the
/// previous frame's blurred background is still exact and two full-frame
/// gaussian passes collapse into one texture copy. On a software rasterizer
/// those passes are most of the frame's cost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurResultKey {
    pub background_generation: u64,
    pub blur_amount_bits: u64,
    pub output_size: (u32, u32),
    pub texture_size: (u32, u32),
}

impl BlurLayer {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            blur_amount: 0.0,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            }),
            uniforms: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Background blur uniforms"),
                size: size_of::<BlurUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            pipeline: BlurPipeline::new(device),
            output: (0, 0),
            scale: 1,
            reduced: None,
            result: None,
            bind_groups: SourceBindGroups::default(),
        }
    }

    pub fn cached_result(&self, key: BlurResultKey) -> Option<&wgpu::Texture> {
        self.result
            .as_ref()
            .filter(|(cached, _)| *cached == key)
            .map(|(_, texture)| texture)
    }

    pub fn clear_result(&mut self) {
        self.result = None;
    }

    #[cfg(test)]
    pub fn has_cached_result(&self) -> bool {
        self.result.is_some()
    }

    pub fn store_result(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        key: BlurResultKey,
        source: &wgpu::Texture,
    ) {
        let size = source.size();
        let reusable = self
            .result
            .take()
            .map(|(_, texture)| texture)
            .filter(|texture| texture.size() == size && texture.format() == source.format());
        let texture = reusable.unwrap_or_else(|| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Blurred Background Cache"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: source.format(),
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        });
        encoder.copy_texture_to_texture(source.as_image_copy(), texture.as_image_copy(), size);
        self.result = Some((key, texture));
    }

    pub fn prepare(&mut self, queue: &wgpu::Queue, uniforms: &ProjectUniforms) {
        self.prepare_blur(
            queue,
            uniforms.output_size,
            uniforms.project.background.blur,
        );
    }

    fn prepare_blur(&mut self, queue: &wgpu::Queue, output: (u32, u32), amount: f64) {
        if self.output == output && self.blur_amount == amount {
            return;
        }
        let strength = amount as f32 / 100.0;
        let sigma = strength * output.1 as f32 * 0.025;
        // Keep sigma above two reduced texels when shrinking. Four bilinear samples cover at most a 4x4 area.
        let scale = match sigma {
            s if s > 8.0 => 4,
            s if s > 4.0 => 2,
            _ => 1,
        };
        if self.output != output || self.scale != scale {
            self.reduced = None;
        }
        self.output = output;
        self.scale = scale;
        self.blur_amount = if strength > 0.001 { amount } else { 0.0 };
        if self.blur_amount > 0.0 {
            let uniforms = BlurUniforms::new(sigma, scale);
            queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
        }
    }

    pub fn retain_views(&mut self, views: [&wgpu::TextureView; 2]) {
        self.bind_groups.retain_views(views);
    }

    #[cfg(test)]
    pub fn bind_groups_created(&self) -> usize {
        self.bind_groups.created()
    }

    pub(crate) fn render(
        &mut self,
        device: &wgpu::Device,
        passes: &mut LayerPasses<'_>,
        session: &RenderSession,
    ) {
        if self.blur_amount == 0.0 {
            return;
        }
        let current = session.current_texture_view();
        let mut draw = |pipeline: &wgpu::RenderPipeline,
                        source: &wgpu::TextureView,
                        target: &wgpu::TextureView,
                        groups: &mut SourceBindGroups| {
            let group = groups.get_or_create(&self.uniforms, source, || {
                self.pipeline
                    .bind_group(device, &self.uniforms, source, &self.sampler)
            });
            let pass = passes.pass(target, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        };
        if self.scale == 1 {
            let other = session.other_texture_view();
            draw(
                &self.pipeline.horizontal,
                current,
                other,
                &mut self.bind_groups,
            );
            draw(
                &self.pipeline.vertical,
                other,
                current,
                &mut self.bind_groups,
            );
            return;
        }

        let reduced = self.reduced.get_or_insert_with(|| {
            let size = [self.output.0, self.output.1].map(|n| n.div_ceil(self.scale) + 2);
            ReducedBlur {
                image: reduced_view(device, size),
                scratch: reduced_view(device, size),
                groups: SourceBindGroups::default(),
            }
        });
        let ReducedBlur {
            image,
            scratch,
            groups,
        } = reduced;
        draw(&self.pipeline.reduce, current, image, &mut self.bind_groups);
        draw(&self.pipeline.horizontal, image, scratch, groups);
        draw(&self.pipeline.vertical, scratch, image, groups);
        draw(&self.pipeline.upsample, image, current, groups);
    }
}

struct ReducedBlur {
    image: wgpu::TextureView,
    scratch: wgpu::TextureView,
    groups: SourceBindGroups,
}

fn reduced_view(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Background blur level"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurUniforms {
    sigma: f32,
    scale: u32,
}

impl BlurUniforms {
    fn new(sigma: f32, scale: u32) -> Self {
        let sigma = sigma / scale as f32;
        // Box filtering and bilinear reconstruction contribute about 0.25 square texels of variance.
        let sigma = if scale == 1 {
            sigma
        } else {
            (sigma * sigma - 0.25).sqrt()
        };
        Self { sigma, scale }
    }
}

struct BlurPipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    horizontal: wgpu::RenderPipeline,
    vertical: wgpu::RenderPipeline,
    reduce: wgpu::RenderPipeline,
    upsample: wgpu::RenderPipeline,
}

impl BlurPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("background-blur Bind Group Layout"),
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
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Background Blur Shader"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../shaders/background-blur.wgsl").into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Background Blur Pipeline Layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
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
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(wgpu::BlendState::REPLACE),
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
        Self {
            horizontal: pipeline("fs_horizontal"),
            vertical: pipeline("fs_vertical"),
            reduce: pipeline("fs_reduce"),
            upsample: pipeline("fs_upsample"),
            bind_group_layout,
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        uniform_buffer: &wgpu::Buffer,
        texture_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("BackgroundBlur Bind Group"),
            layout: &self.bind_group_layout,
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
}

#[cfg(test)]
mod tests;
