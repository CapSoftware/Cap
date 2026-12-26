use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use super::SourceBindGroups;
use crate::{MaskRenderMode, PreparedMask, RenderSession, mask::BLUR_REACH_SIGMAS};

const PIXELATE_MODE: u32 = 0;
const HIGHLIGHT_MODE: u32 = 1;
const BLUR_HORIZONTAL_MODE: u32 = 2;
const BLUR_VERTICAL_MODE: u32 = 3;
const SOLID_MODE: u32 = 4;
const REDUCE_MODE: u32 = 5;
const BLUR_COMPOSITE_MODE: u32 = 6;

const REDUCED_LEVELS: usize = 8;
/// The blur's 25 taps span six standard deviations, so up to this many texels
/// of standard deviation they sit no more than a texel apart.
const BLUR_MAX_SIGMA_TEXELS: f32 = 4.0;
/// A pixelation cell is averaged from 4x4 taps, which cover it while it spans
/// fewer than eight texels of the copy it reads.
const PIXEL_MIN_CELL_TEXELS: f32 = 4.0;
/// What reducing and enlarging a copy already blurs, in squared texels of
/// that copy. Taken off the blur drawn on it, never more than is there.
const REDUCED_COPY_VARIANCE: f32 = 0.4;
/// Texels a pass may read beyond the ones it writes, with room for rounding.
const READ_MARGIN: f32 = 3.0;

pub struct MaskLayer {
    sampler: wgpu::Sampler,
    pipeline: MaskPipeline,
    /// One uniform buffer per mask pass in a frame. Every pass of a frame is
    /// encoded before it is submitted, so passes cannot share a buffer.
    uniform_buffers: Vec<(wgpu::Buffer, MaskUniforms)>,
    next_uniform_buffer: usize,
    bind_groups: SourceBindGroups,
    reduced: Option<Reduced>,
    reduced_bind_groups: SourceBindGroups,
}

/// Half-size copies of the frame, each half the one before. A blur or a
/// pixelation reads the copy whose texels match its strength, so its cost
/// does not grow with the strength and every texel under it is averaged in.
struct Reduced {
    output: [u32; 2],
    levels: Vec<ReducedLevel>,
}

struct ReducedLevel {
    size: [u32; 2],
    copy: wgpu::TextureView,
    scratch: wgpu::TextureView,
    _textures: [wgpu::Texture; 2],
}

impl Reduced {
    fn new(device: &wgpu::Device, output: [u32; 2]) -> Self {
        let mut levels = Vec::with_capacity(REDUCED_LEVELS);
        let mut size = output;
        while levels.len() < REDUCED_LEVELS {
            size = size.map(|side| side.div_ceil(2).max(1));
            let textures = ["Mask Reduced Copy", "Mask Reduced Scratch"].map(|label| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
            });
            levels.push(ReducedLevel {
                size,
                copy: textures[0].create_view(&Default::default()),
                scratch: textures[1].create_view(&Default::default()),
                _textures: textures,
            });
            if size == [1, 1] {
                break;
            }
        }
        Self { output, levels }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Region {
    min: [f32; 2],
    max: [f32; 2],
}

impl Region {
    fn of(mask: &PreparedMask) -> Self {
        let center = [mask.center.x, mask.center.y];
        let half = [mask.size.x * 0.5, mask.size.y * 0.5];
        Self {
            min: [center[0] - half[0], center[1] - half[1]],
            max: [center[0] + half[0], center[1] + half[1]],
        }
    }

    fn inner(mask: &PreparedMask) -> Self {
        let center = [mask.center.x, mask.center.y];
        let half =
            [mask.size.x * 0.5, mask.size.y * 0.5].map(|half| (half - mask.feather).max(0.0));
        Self {
            min: [center[0] - half[0], center[1] - half[1]],
            max: [center[0] + half[0], center[1] + half[1]],
        }
    }

    fn cells(self, cell: f32, output: [u32; 2]) -> [f32; 2] {
        [0, 1].map(|axis| {
            let side = (self.max[axis] - self.min[axis]) * output[axis] as f32;
            (side / cell + 1e-3).floor().max(1.0)
        })
    }

    fn expanded(self, by: [f32; 2]) -> Self {
        Self {
            min: [self.min[0] - by[0], self.min[1] - by[1]],
            max: [self.max[0] + by[0], self.max[1] + by[1]],
        }
    }

    fn expanded_texels(self, texels: f32, size: [u32; 2]) -> Self {
        self.expanded([texels / size[0] as f32, texels / size[1] as f32])
    }

    /// Left, top, width and height of the texels it touches in a texture of
    /// `size`: the whole texture if it is not finite, so a pass with a broken
    /// rectangle draws too much, never too little.
    fn scissor(self, size: [u32; 2]) -> [u32; 4] {
        let bounds = [0, 1].map(|axis| {
            let side = size[axis] as f32;
            let (min, max) = (self.min[axis] * side, self.max[axis] * side);
            if !min.is_finite() || !max.is_finite() {
                return (0, size[axis]);
            }
            let start = min.floor().clamp(0.0, side) as u32;
            let end = max.ceil().clamp(0.0, side) as u32;
            (start, end.saturating_sub(start))
        });
        [bounds[0].0, bounds[1].0, bounds[0].1, bounds[1].1]
    }
}

struct MaskPass<'a> {
    source: &'a wgpu::TextureView,
    /// Reduced copies outlive a frame, the session's textures may not: their
    /// bind groups are kept apart.
    source_is_reduced: bool,
    target: &'a wgpu::TextureView,
    target_size: [u32; 2],
    blended: bool,
    load: wgpu::LoadOp<wgpu::Color>,
    region: Option<Region>,
    uniforms: MaskUniforms,
}

impl<'a> MaskPass<'a> {
    fn composite(
        mask: &PreparedMask,
        frame: &'a wgpu::TextureView,
        source: &'a wgpu::TextureView,
        source_is_reduced: bool,
        mode: u32,
    ) -> Self {
        let output = [mask.output_size.x, mask.output_size.y];
        Self {
            source,
            source_is_reduced,
            target: frame,
            target_size: output,
            blended: true,
            load: wgpu::LoadOp::Load,
            region: Some(Region::of(mask).expanded_texels(1.0, output)),
            uniforms: MaskUniforms::from_mask(mask, mode),
        }
    }

    fn reduced(
        source: &'a wgpu::TextureView,
        target: &'a wgpu::TextureView,
        target_size: [u32; 2],
        region: Region,
        uniforms: MaskUniforms,
    ) -> Self {
        Self {
            source,
            source_is_reduced: true,
            target,
            target_size,
            blended: false,
            load: wgpu::LoadOp::Load,
            region: Some(region),
            uniforms,
        }
    }
}

/// The copy to read for a strength: the strongest effects read the smallest
/// copy, and so does a strength that is not a number.
fn level_for(steps: f32, levels: usize) -> usize {
    if steps.is_finite() {
        (steps.max(1.0) as usize).clamp(1, levels)
    } else {
        levels
    }
}

fn blur_level(sigma: f32, levels: usize) -> usize {
    level_for((sigma / BLUR_MAX_SIGMA_TEXELS).log2().ceil(), levels)
}

fn pixel_level(cell: f32, levels: usize) -> usize {
    level_for((cell / PIXEL_MIN_CELL_TEXELS).log2().floor(), levels)
}

impl MaskLayer {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            }),
            pipeline: MaskPipeline::new(device),
            uniform_buffers: Vec::new(),
            next_uniform_buffer: 0,
            bind_groups: SourceBindGroups::default(),
            reduced: None,
            reduced_bind_groups: SourceBindGroups::default(),
        }
    }

    pub fn begin_frame(&mut self, views: [&wgpu::TextureView; 2]) {
        self.next_uniform_buffer = 0;
        self.bind_groups.retain_views(views);
    }

    #[cfg(test)]
    pub fn bind_groups_created(&self) -> usize {
        self.bind_groups.created() + self.reduced_bind_groups.created()
    }

    #[cfg(test)]
    pub fn uniform_buffer_count(&self) -> usize {
        self.uniform_buffers.len()
    }

    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        session: &mut RenderSession,
        encoder: &mut wgpu::CommandEncoder,
        mask: &PreparedMask,
    ) {
        let frame = session.current_texture_view().clone();
        let other = session.other_texture_view().clone();
        if self.render_onto(device, queue, encoder, mask, &frame, &other) {
            session.swap_textures();
        }
    }

    /// Draws `mask` over `frame`. Returns whether the result is in `other`
    /// instead, for the caller to swap the two.
    fn render_onto(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        mask: &PreparedMask,
        frame: &wgpu::TextureView,
        other: &wgpu::TextureView,
    ) -> bool {
        let output = [mask.output_size.x, mask.output_size.y];
        if output.contains(&0) {
            return false;
        }
        let composite = |source, source_is_reduced, mode| {
            MaskPass::composite(mask, frame, source, source_is_reduced, mode)
        };

        match mask.mode {
            MaskRenderMode::Highlight => {
                self.render_pass(
                    device,
                    queue,
                    encoder,
                    MaskPass {
                        source: frame,
                        source_is_reduced: false,
                        target: other,
                        target_size: output,
                        blended: false,
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        region: None,
                        uniforms: MaskUniforms::from_mask(mask, HIGHLIGHT_MODE),
                    },
                );
                true
            }
            MaskRenderMode::Solid => {
                self.render_pass(device, queue, encoder, composite(other, false, SOLID_MODE));
                false
            }
            MaskRenderMode::Pixelate => {
                let inner = Region::inner(mask);
                let cells = inner.cells(mask.effect_size.max(1.0), output);
                let largest = [0, 1]
                    .map(|axis| {
                        (inner.max[axis] - inner.min[axis]) * output[axis] as f32 / cells[axis]
                    })
                    .into_iter()
                    .fold(mask.effect_size, f32::max);
                let level = pixel_level(largest, self.reduced(device, output).levels.len());
                let (size, copy) = self.reduced_level(level);
                self.reduce(
                    device,
                    queue,
                    encoder,
                    frame,
                    mask,
                    level,
                    inner.expanded_texels(READ_MARGIN, size),
                );
                let mut pass = composite(&copy, true, PIXELATE_MODE);
                pass.uniforms.cells = cells;
                self.render_pass(device, queue, encoder, pass);
                false
            }
            MaskRenderMode::Blur => {
                let sigma = mask.effect_size / BLUR_REACH_SIGMAS;
                let level = blur_level(sigma, self.reduced(device, output).levels.len());
                let (size, copy) = self.reduced_level(level);
                let scratch = self.reduced(device, output).levels[level - 1]
                    .scratch
                    .clone();
                let sigma = sigma * size[1] as f32 / output[1] as f32;
                let reach = BLUR_REACH_SIGMAS
                    * (sigma * sigma - REDUCED_COPY_VARIANCE)
                        .max(REDUCED_COPY_VARIANCE)
                        .sqrt();
                // Both passes read inside the box only, and the second writes
                // everywhere the frame is drawn from.
                let read = Region::inner(mask).expanded_texels(READ_MARGIN, size);
                let drawn = Region::of(mask).expanded_texels(READ_MARGIN, size);
                let blurred_across = read;
                self.reduce(device, queue, encoder, frame, mask, level, read);
                let uniforms = |mode| MaskUniforms {
                    effect_size: reach,
                    ..MaskUniforms::from_mask(mask, mode)
                };
                self.render_pass(
                    device,
                    queue,
                    encoder,
                    MaskPass::reduced(
                        &copy,
                        &scratch,
                        size,
                        blurred_across,
                        uniforms(BLUR_HORIZONTAL_MODE),
                    ),
                );
                self.render_pass(
                    device,
                    queue,
                    encoder,
                    MaskPass::reduced(&scratch, &copy, size, drawn, uniforms(BLUR_VERTICAL_MODE)),
                );
                self.render_pass(
                    device,
                    queue,
                    encoder,
                    composite(&copy, true, BLUR_COMPOSITE_MODE),
                );
                false
            }
        }
    }

    fn reduced(&mut self, device: &wgpu::Device, output: [u32; 2]) -> &Reduced {
        if self
            .reduced
            .as_ref()
            .is_none_or(|reduced| reduced.output != output)
        {
            self.reduced_bind_groups = SourceBindGroups::default();
            self.reduced = None;
        }
        self.reduced
            .get_or_insert_with(|| Reduced::new(device, output))
    }

    fn reduced_level(&self, level: usize) -> ([u32; 2], wgpu::TextureView) {
        let level = &self.reduced.as_ref().expect("reduced copies exist").levels[level - 1];
        (level.size, level.copy.clone())
    }

    #[allow(clippy::too_many_arguments)]
    fn reduce(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::TextureView,
        mask: &PreparedMask,
        level: usize,
        region: Region,
    ) {
        let copies = self.reduced.as_ref().expect("reduced copies exist").levels[..level]
            .iter()
            .map(|level| (level.size, level.copy.clone()))
            .collect::<Vec<_>>();
        let mut regions = vec![region; level];
        for index in (0..level - 1).rev() {
            regions[index] = regions[index + 1].expanded_texels(READ_MARGIN, copies[index + 1].0);
        }
        for (index, (size, copy)) in copies.iter().enumerate() {
            self.render_pass(
                device,
                queue,
                encoder,
                MaskPass {
                    source_is_reduced: index != 0,
                    ..MaskPass::reduced(
                        if index == 0 {
                            frame
                        } else {
                            &copies[index - 1].1
                        },
                        copy,
                        *size,
                        regions[index],
                        MaskUniforms::from_mask(mask, REDUCE_MODE),
                    )
                },
            );
        }
    }

    fn render_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: MaskPass<'_>,
    ) {
        let whole = [0, 0, config.target_size[0], config.target_size[1]];
        let scissor = config
            .region
            .map_or(whole, |region| region.scissor(config.target_size));
        if scissor[2] == 0 || scissor[3] == 0 {
            return;
        }

        let index = self.next_uniform_buffer;
        self.next_uniform_buffer += 1;
        match self.uniform_buffers.get_mut(index) {
            Some((buffer, written)) => {
                if *written != config.uniforms {
                    queue.write_buffer(buffer, 0, bytemuck::cast_slice(&[config.uniforms]));
                    *written = config.uniforms;
                }
            }
            None => self.uniform_buffers.push((
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Mask Uniform Buffer"),
                    contents: bytemuck::cast_slice(&[config.uniforms]),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                }),
                config.uniforms,
            )),
        }
        let uniforms_buffer = &self.uniform_buffers[index].0;

        let bind_groups = if config.source_is_reduced {
            &mut self.reduced_bind_groups
        } else {
            &mut self.bind_groups
        };
        let bind_group = bind_groups.get_or_create(uniforms_buffer, config.source, || {
            self.pipeline
                .bind_group(device, uniforms_buffer, config.source, &self.sampler)
        });

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Mask Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: config.target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: config.load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        pass.set_pipeline(if config.blended {
            &self.pipeline.blend_pipeline
        } else {
            &self.pipeline.render_pipeline
        });
        pass.set_bind_group(0, bind_group, &[]);
        if scissor != whole {
            pass.set_scissor_rect(scissor[0], scissor[1], scissor[2], scissor[3]);
        }
        pass.draw(0..3, 0..1);
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, PartialEq)]
struct MaskUniforms {
    rect_center: [f32; 2],
    rect_size: [f32; 2],
    feather: f32,
    opacity: f32,
    effect_size: f32,
    darkness: f32,
    mode: u32,
    padding0: u32,
    output_size: [f32; 2],
    cells: [f32; 2],
}

impl Default for MaskUniforms {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl MaskUniforms {
    fn from_mask(mask: &PreparedMask, mode: u32) -> Self {
        Self {
            rect_center: [mask.center.x, mask.center.y],
            rect_size: [mask.size.x, mask.size.y],
            feather: mask.feather,
            opacity: mask.opacity,
            effect_size: mask.effect_size,
            darkness: mask.darkness,
            mode,
            padding0: 0,
            output_size: [mask.output_size.x as f32, mask.output_size.y as f32],
            cells: [1.0; 2],
        }
    }
}

pub struct MaskPipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    render_pipeline: wgpu::RenderPipeline,
    blend_pipeline: wgpu::RenderPipeline,
}

impl MaskPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let cached = crate::pipeline_cache::for_device(device).mask(|| {
            let bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Mask Bind Group Layout"),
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
                label: Some("Mask Shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/mask.wgsl").into()),
            });

            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Mask Pipeline Layout"),
                bind_group_layouts: &[&bind_group_layout],
                push_constant_ranges: &[],
            });

            let create_render_pipeline = |label, blend| {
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
                        cull_mode: Some(wgpu::Face::Back),
                        polygon_mode: wgpu::PolygonMode::Fill,
                        unclipped_depth: false,
                        conservative: false,
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: None,
                })
            };
            let render_pipeline =
                create_render_pipeline("Mask Pipeline", wgpu::BlendState::REPLACE);
            let blend_pipeline = create_render_pipeline(
                "Mask Blend Pipeline",
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                },
            );

            crate::pipeline_cache::MaskPipelines {
                bind_group_layout,
                render_pipeline,
                blend_pipeline,
            }
        });

        Self {
            bind_group_layout: cached.bind_group_layout,
            render_pipeline: cached.render_pipeline,
            blend_pipeline: cached.blend_pipeline,
        }
    }

    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        uniform_buffer: &wgpu::Buffer,
        texture_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mask Bind Group"),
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
mod tests {
    use cap_project::XY;

    use super::*;

    const SIZE: [u32; 2] = [256, 128];

    fn region(min: [f32; 2], max: [f32; 2]) -> Region {
        Region { min, max }
    }

    #[test]
    fn a_region_covers_every_texel_it_touches() {
        assert_eq!(
            region([0.25, 0.25], [0.5, 0.75]).scissor([100, 40]),
            [25, 10, 25, 20]
        );
        assert_eq!(
            region([0.333, 0.101], [0.667, 0.899]).scissor([100, 40]),
            [33, 4, 34, 32]
        );
        assert_eq!(
            region([-0.25, 0.875], [0.125, 1.5]).scissor([100, 40]),
            [0, 35, 13, 5]
        );
        assert_eq!(region([-0.5, 0.2], [-0.1, 0.4]).scissor([100, 40])[2], 0);
        assert_eq!(region([0.2, 1.1], [0.4, 1.5]).scissor([100, 40])[3], 0);
        assert_eq!(
            region([f32::NAN, 0.25], [0.5, f32::INFINITY]).scissor([100, 40]),
            [0, 0, 100, 40]
        );
    }

    #[test]
    fn cells_tile_the_box_and_are_never_smaller_than_asked() {
        let wide = region([0.125, 0.25], [0.875, 0.75]);
        assert_eq!(wide.cells(16.0, [256, 128]), [12.0, 4.0]);
        assert_eq!(wide.cells(17.0, [256, 128]), [11.0, 3.0]);
        assert_eq!(wide.cells(64.0, [256, 128]), [3.0, 1.0]);
        assert_eq!(wide.cells(65.0, [256, 128]), [2.0, 1.0]);
        assert_eq!(wide.cells(1.0e6, [256, 128]), [1.0, 1.0]);
        assert_eq!(wide.cells(f32::NAN, [256, 128]), [1.0, 1.0]);
        assert_eq!(
            region([0.5, 0.5], [0.5, 0.5]).cells(8.0, [256, 128]),
            [1.0, 1.0]
        );

        let mut feathered = mask(MaskRenderMode::Pixelate, [0.5, 0.5], [0.8, 0.6], 8.0);
        feathered.feather = 0.05;
        assert_eq!(
            Region::inner(&feathered),
            region([0.15, 0.25], [0.85, 0.75])
        );
        feathered.feather = 0.5;
        assert_eq!(Region::inner(&feathered), region([0.5, 0.5], [0.5, 0.5]));
    }

    #[test]
    fn stronger_effects_read_smaller_copies() {
        for (sigma, level) in [
            (0.5, 1),
            (4.0, 1),
            (8.0, 1),
            (8.1, 2),
            (16.0, 2),
            (33.0, 4),
            (1.0e6, 8),
            (f32::NAN, 8),
            (f32::INFINITY, 8),
        ] {
            assert_eq!(blur_level(sigma, 8), level, "sigma {sigma}");
        }
        for (cell, level) in [
            (1.0, 1),
            (8.0, 1),
            (15.9, 1),
            (16.0, 2),
            (63.0, 3),
            (64.0, 4),
            (1.0e6, 8),
            (f32::NAN, 8),
        ] {
            assert_eq!(pixel_level(cell, 8), level, "cell {cell}");
        }
        assert_eq!(blur_level(1.0e6, 3), 3);
        assert_eq!(pixel_level(1.0e6, 1), 1);
    }

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
        }))
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn mask(mode: MaskRenderMode, center: [f32; 2], size: [f32; 2], effect: f32) -> PreparedMask {
        PreparedMask {
            track: 0,
            center: XY::new(center[0], center[1]),
            size: XY::new(size[0], size[1]),
            feather: 0.0,
            opacity: 1.0,
            effect_size: effect,
            darkness: 0.5,
            mode,
            output_size: XY::new(SIZE[0], SIZE[1]),
        }
    }

    fn feathered(mask: &PreparedMask, feather: f32) -> PreparedMask {
        PreparedMask {
            size: XY::new(mask.size.x + 2.0 * feather, mask.size.y + 2.0 * feather),
            feather,
            ..mask.clone()
        }
    }

    fn image(pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        (0..SIZE[1])
            .flat_map(|y| (0..SIZE[0]).map(move |x| (x, y)))
            .flat_map(|(x, y)| pixel(x, y))
            .collect()
    }

    fn noise(seed: u32) -> Vec<u8> {
        image(|x, y| {
            let value = |channel: u32| {
                (x * 37 + y * 101 + channel * 53 + seed)
                    .wrapping_mul(2_654_435_761)
                    .rotate_right(13) as u8
            };
            [value(0), value(1), value(2), 255]
        })
    }

    fn checker(block: u32) -> Vec<u8> {
        image(|x, y| {
            let value = if (x / block + y / block) % 2 == 0 {
                255
            } else {
                0
            };
            [value, value, value, 255]
        })
    }

    fn draw(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layer: &mut MaskLayer,
        pixels: &[u8],
        masks: &[PreparedMask],
    ) -> Vec<u8> {
        let extent = wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        };
        let textures = [(); 2].map(|()| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        });
        let views = textures
            .each_ref()
            .map(|texture| texture.create_view(&Default::default()));
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SIZE[0] * 4),
            rows_per_image: Some(SIZE[1]),
        };
        queue.write_texture(textures[0].as_image_copy(), pixels, layout, extent);

        let mut encoder = device.create_command_encoder(&Default::default());
        layer.begin_frame([&views[0], &views[1]]);
        let mut frame = 0;
        for mask in masks {
            if layer.render_onto(
                device,
                queue,
                &mut encoder,
                mask,
                &views[frame],
                &views[1 - frame],
            ) {
                frame = 1 - frame;
            }
        }
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: pixels.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            textures[frame].as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout,
            },
            extent,
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("map mask test pixels")
        });
        device
            .poll(wgpu::PollType::Wait)
            .expect("poll mask test device");
        let result = readback.slice(..).get_mapped_range().to_vec();
        readback.unmap();
        result
    }

    fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
        let at = ((y * SIZE[0] + x) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    /// Pixels at least `inset` inside the mask's box when `inset` is
    /// positive, at least `-inset` outside it when negative.
    fn pixels_by_box(mask: &PreparedMask, inset: f32) -> Vec<(u32, u32)> {
        let half = [
            mask.size.x * 0.5 * SIZE[0] as f32,
            mask.size.y * 0.5 * SIZE[1] as f32,
        ];
        let center = [
            mask.center.x * SIZE[0] as f32,
            mask.center.y * SIZE[1] as f32,
        ];
        (0..SIZE[1])
            .flat_map(|y| (0..SIZE[0]).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let inside = (half[0] - (x as f32 + 0.5 - center[0]).abs())
                    .min(half[1] - (y as f32 + 0.5 - center[1]).abs());
                if inset > 0.0 {
                    inside >= inset
                } else {
                    inside <= inset
                }
            })
            .collect()
    }

    const MODES: [(MaskRenderMode, f32); 5] = [
        (MaskRenderMode::Blur, 6.0),
        (MaskRenderMode::Blur, 90.0),
        (MaskRenderMode::Pixelate, 5.0),
        (MaskRenderMode::Pixelate, 40.0),
        (MaskRenderMode::Solid, 0.0),
    ];

    #[test]
    fn effects_change_their_box_and_nothing_else() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        let source = noise(1);
        for (mode, effect) in MODES {
            for (center, size) in [
                ([0.4, 0.5], [0.3, 0.4]),
                ([0.3333, 0.6667], [0.1234, 0.2345]),
                ([0.02, 0.97], [0.13, 0.12]),
            ] {
                let mask = mask(mode, center, size, effect);
                let drawn = draw(
                    &device,
                    &queue,
                    &mut MaskLayer::new(&device),
                    &source,
                    &[mask.clone()],
                );
                for (x, y) in pixels_by_box(&mask, -1.0) {
                    assert_eq!(
                        pixel(&drawn, x, y),
                        pixel(&source, x, y),
                        "{mode:?} {effect} at {center:?} changed ({x}, {y}) outside its box"
                    );
                }
                let inside = pixels_by_box(&mask, 1.0);
                let changed = inside
                    .iter()
                    .filter(|&&(x, y)| pixel(&drawn, x, y) != pixel(&source, x, y))
                    .count();
                assert!(
                    changed * 10 >= inside.len() * 9,
                    "{mode:?} {effect} at {center:?} changed {changed} of {} pixels in its box",
                    inside.len()
                );
            }
        }
    }

    #[test]
    fn a_soft_edge_leaves_the_box_at_full_strength() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        let source = noise(1);
        for (mode, effect) in MODES {
            for (center, size) in [
                ([0.4, 0.5], [0.3, 0.4]),
                ([0.3333, 0.6667], [0.1234, 0.2345]),
                ([0.02, 0.97], [0.13, 0.12]),
            ] {
                let hard = mask(mode, center, size, effect);
                let hard_drawn = draw(
                    &device,
                    &queue,
                    &mut MaskLayer::new(&device),
                    &source,
                    &[hard.clone()],
                );
                for feather in [0.015, 0.06] {
                    let soft = feathered(&hard, feather);
                    let soft_drawn = draw(
                        &device,
                        &queue,
                        &mut MaskLayer::new(&device),
                        &source,
                        &[soft.clone()],
                    );
                    for (x, y) in pixels_by_box(&hard, 1.0) {
                        assert_eq!(
                            pixel(&soft_drawn, x, y),
                            pixel(&hard_drawn, x, y),
                            "{mode:?} {effect} at {center:?} feather {feather} is weaker at ({x}, {y}) in its box"
                        );
                    }
                    for (x, y) in pixels_by_box(&soft, -1.0) {
                        assert_eq!(
                            pixel(&soft_drawn, x, y),
                            pixel(&source, x, y),
                            "{mode:?} {effect} at {center:?} feather {feather} changed ({x}, {y}) beyond its edge"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_solid_mask_keeps_nothing_of_the_frame() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        let mask = mask(MaskRenderMode::Solid, [0.5, 0.5], [0.4, 0.5], 0.0);
        for seed in [1, 2] {
            let drawn = draw(
                &device,
                &queue,
                &mut MaskLayer::new(&device),
                &noise(seed),
                &[mask.clone()],
            );
            for (x, y) in pixels_by_box(&mask, 1.0) {
                assert_eq!(pixel(&drawn, x, y), [0, 0, 0, 255], "({x}, {y})");
            }
        }
    }

    /// Every cell of `cell` pixels in the mask's box, which they tile from its
    /// top left corner: where it starts, and its lowest and highest drawn value.
    fn cells_of(drawn: &[u8], mask: &PreparedMask, cell: u32) -> Vec<([u32; 2], i32, i32)> {
        let side = |center: f32, size: f32, pixels: u32| {
            let start = ((center - size * 0.5) * pixels as f32).round() as u32;
            (0..(size * pixels as f32).round() as u32 / cell).map(move |index| start + index * cell)
        };
        side(mask.center.y, mask.size.y, SIZE[1])
            .flat_map(|top| side(mask.center.x, mask.size.x, SIZE[0]).map(move |left| [left, top]))
            .map(|[left, top]| {
                let values = (left..left + cell)
                    .flat_map(|x| (top..top + cell).map(move |y| i32::from(pixel(drawn, x, y)[0])));
                (
                    [left, top],
                    values.clone().min().unwrap(),
                    values.max().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn a_pixelation_cell_is_the_mean_of_its_pixels() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        let pixelate = |cell: u32, source: &[u8]| {
            let mask = mask(
                MaskRenderMode::Pixelate,
                [0.5, 0.5],
                [0.75, 0.75],
                cell as f32,
            );
            let drawn = draw(
                &device,
                &queue,
                &mut MaskLayer::new(&device),
                source,
                &[mask.clone()],
            );
            let cells = cells_of(&drawn, &mask, cell);
            assert_eq!(
                cells.len() as u32,
                (192 / cell) * (96 / cell),
                "cell {cell}"
            );
            cells
        };

        // One-pixel squares over a ramp: a cell's mean is the ramp at its
        // centre, and no single pixel of the cell has that value.
        let ramp = image(|x, y| {
            let detail = if (x + y) % 2 == 0 { 60 } else { -60 };
            let value = (x as i32 / 2 + 64 + detail) as u8;
            [value, value, value, 255]
        });
        for cell in [6u32, 16, 32] {
            for ([left, top], low, high) in pixelate(cell, &ramp) {
                assert!(
                    high - low <= 1,
                    "cell {cell} at ({left}, {top}) spans {low}..{high}"
                );
                let mean = (left as i32 + cell as i32 / 2) / 2 + 64;
                assert!(
                    (low - mean).abs() <= 6,
                    "cell {cell} at ({left}, {top}) is {low}, its pixels average {mean}"
                );
            }
        }

        // A bright quarter at one side of every cell: the mean is 80, the
        // middle of the cell is 40.
        for cell in [8u32, 16, 32] {
            let quarter = image(|x, _| {
                let value = if x % cell < cell / 4 { 200 } else { 40 };
                [value, value, value, 255]
            });
            for ([left, top], low, high) in pixelate(cell, &quarter) {
                // Pixels at the box's edge count for a little more in the
                // cells that touch it.
                let at_edge = left == 32 || left + cell == 224 || top == 16 || top + cell == 112;
                let allowed = if at_edge { 16 } else { 6 };
                assert!(
                    (low - 80).abs() <= allowed && (high - 80).abs() <= allowed,
                    "cell {cell} at ({left}, {top}) is {low}..{high}, its pixels average 80"
                );
            }
        }
    }

    #[test]
    fn a_blur_averages_detail_at_every_spacing() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        for (reach, block) in [(96.0, 4), (96.0, 1), (48.0, 2), (24.0, 1)] {
            let mask = mask(MaskRenderMode::Blur, [0.5, 0.5], [0.6, 0.6], reach);
            let drawn = draw(
                &device,
                &queue,
                &mut MaskLayer::new(&device),
                &checker(block),
                &[mask.clone()],
            );
            for (x, y) in pixels_by_box(&mask, 1.0) {
                let value = i32::from(pixel(&drawn, x, y)[0]);
                assert!(
                    (value - 127).abs() <= 6,
                    "reach {reach}, squares of {block}: ({x}, {y}) is {value}"
                );
            }
        }
    }

    #[test]
    fn a_blur_is_at_least_as_wide_as_asked() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        let edge = SIZE[0] / 2;
        let source = image(|x, _| {
            let value = if x < edge { 0 } else { 255 };
            [value, value, value, 255]
        });
        for sigma in [3.0f32, 6.0, 11.0, 20.0, 30.0] {
            let mask = mask(
                MaskRenderMode::Blur,
                [0.5, 0.5],
                [0.95, 0.8],
                sigma * BLUR_REACH_SIGMAS,
            );
            let drawn = draw(
                &device,
                &queue,
                &mut MaskLayer::new(&device),
                &source,
                &[mask],
            );
            // A Gaussian edge passes these two values one standard deviation
            // either side of the edge.
            let crossing = |level: f32| {
                let row = (0..SIZE[0])
                    .map(|x| f32::from(pixel(&drawn, x, SIZE[1] / 2)[0]))
                    .collect::<Vec<_>>();
                let after = row.iter().position(|&value| value >= level).unwrap();
                let (low, high) = (row[after - 1], row[after]);
                after as f32 - 1.0 + (level - low) / (high - low)
            };
            let measured = (crossing(255.0 * 0.8413) - crossing(255.0 * 0.1587)) / 2.0;
            assert!(
                measured >= sigma * 0.95 && measured <= sigma * 1.35 + 0.5,
                "asked for a deviation of {sigma}, drew {measured}"
            );
        }
    }

    #[test]
    fn effects_read_nothing_an_earlier_draw_left_behind() {
        let Some((device, queue)) = device() else {
            eprintln!("no usable wgpu adapter available, skipping");
            return;
        };
        let source = noise(1);
        let mut used = MaskLayer::new(&device);
        for (mode, effect) in MODES {
            for (center, size) in [
                ([0.4, 0.5], [0.3, 0.4]),
                ([0.3333, 0.6667], [0.1234, 0.2345]),
                ([0.02, 0.97], [0.13, 0.12]),
                ([0.5, 0.5], [0.02, 0.02]),
                ([0.5, 0.5], [1.0, 1.0]),
                ([0.9, 0.1], [0.5, 0.5]),
            ] {
                let masks = [
                    mask(mode, center, size, effect),
                    feathered(
                        &mask(mode, [0.6, 0.45], [0.3, 0.3], effect * 0.5 + 1.0),
                        0.04,
                    ),
                ];
                let fresh = draw(
                    &device,
                    &queue,
                    &mut MaskLayer::new(&device),
                    &source,
                    &masks,
                );

                // Fill every copy the layer keeps with another picture first.
                let everywhere = [3.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1500.0, 3000.0]
                    .map(|effect| mask(MaskRenderMode::Blur, [0.5, 0.5], [2.0, 2.0], effect));
                draw(&device, &queue, &mut used, &noise(7), &everywhere);
                let reused = draw(&device, &queue, &mut used, &source, &masks);

                assert!(
                    reused == fresh,
                    "{mode:?} {effect} at {center:?} {size:?} drew differently on a used layer"
                );
            }
        }
    }
}
