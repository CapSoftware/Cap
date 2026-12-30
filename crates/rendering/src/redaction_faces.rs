//! Hides faces on a display frame: each picture a face is in, or a soft oval
//! around the face, is blurred or pixelated in its own colours.

use bytemuck::{Pod, Zeroable};
use cap_project::RedactStyle;
use wgpu::util::DeviceExt;

/// One face's mask, normalized to the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceMask {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The corner radius as a share of the shorter side; `None` for an oval.
    pub radius: Option<f32>,
    /// The face's width as a share of the mask's.
    pub face: f32,
    /// The part of the frame (x0, y0, x1, y1) the mask stays inside.
    pub within: [f32; 4],
    pub highlighted: bool,
}

/// How far the colours are spread, as a share of the face's width, so that no
/// feature of it is left at any size.
const BLUR: f32 = 0.3;
const PIXELATE: f32 = 0.24;
/// The spread of the smooth weights the shader joins cells with, in cells.
const CELL_SPREAD: f32 = 0.645;
/// Blocks along the shorter side of a pixelated mask.
const BLOCKS: f32 = 8.;
/// How far an oval fades out past its edge, as a share of the face's width.
const FEATHER: f32 = 0.2;

const HIGHLIGHTED: u32 = 1;
const TEXT: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
struct GpuMask {
    origin: [f32; 2],
    size: [f32; 2],
    within: [f32; 4],
    radius: f32,
    feather: f32,
    cell: f32,
    block: f32,
    cols: u32,
    rows: u32,
    first_cell: u32,
    first_near: u32,
    near_count: u32,
    flags: u32,
    _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    frame_size: [f32; 2],
    mask_count: u32,
    cell_count: u32,
}

impl GpuMask {
    fn new(mask: &FaceMask, style: RedactStyle, width: f32, height: f32, first_cell: u32) -> Self {
        let size = [mask.w * width, mask.h * height];
        let short = size[0].min(size[1]);
        let face = mask.face * size[0];
        let (spread, block) = match style {
            RedactStyle::Blur => (BLUR, 0.),
            RedactStyle::Pixelate => (PIXELATE, (short / BLOCKS).round().max(3.)),
        };
        let cell = (spread * face / CELL_SPREAD).max(2.);
        let feather = if mask.radius.is_some() {
            0.
        } else {
            FEATHER * face
        };
        let cells = |length: f32| ((length + 2. * feather) / cell).ceil().max(1.) as u32;
        let [x0, y0, x1, y1] = mask.within;
        Self {
            origin: [mask.x * width, mask.y * height],
            size,
            within: [x0 * width, y0 * height, x1 * width, y1 * height],
            radius: mask.radius.map_or(-1., |radius| radius * short),
            feather,
            cell,
            block,
            cols: cells(size[0]),
            rows: cells(size[1]),
            first_cell,
            first_near: 0,
            near_count: 0,
            flags: if mask.highlighted { HIGHLIGHTED } else { 0 },
            _pad: [0; 2],
        }
    }

    fn text(origin: [u32; 2], size: [u32; 2], width: f32, height: f32) -> Self {
        Self {
            origin: origin.map(|v| v as f32),
            size: size.map(|v| v as f32),
            within: [0., 0., width, height],
            flags: TEXT,
            ..Self::zeroed()
        }
    }

    fn meets(&self, other: &Self) -> bool {
        (0..2).all(|i| {
            self.origin[i] - self.feather < other.origin[i] + other.size[i] + other.feather
                && other.origin[i] - other.feather < self.origin[i] + self.size[i] + self.feather
        })
    }
}

/// GPU passes that hide faces on a display frame in place.
pub(crate) struct FaceHider {
    sum_pipeline: wgpu::ComputePipeline,
    draw_pipeline: wgpu::RenderPipeline,
}

impl FaceHider {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Redaction faces"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/redaction_faces.wgsl").into()),
        });
        let sum_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Redaction face colours"),
            layout: None,
            module: &shader,
            entry_point: Some("sum_cells"),
            compilation_options: Default::default(),
            cache: None,
        });
        let draw_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Redaction faces"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        Self {
            sum_pipeline,
            draw_pipeline,
        }
    }

    /// Records the passes that hide `faces` on `texture` everywhere but on
    /// `text`, the boxes (origin and size in pixels) hidden there already.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        faces: &[FaceMask],
        style: RedactStyle,
        text: &[([u32; 2], [u32; 2])],
    ) {
        let (width, height) = (texture.width() as f32, texture.height() as f32);
        let mut cell_count = 0;
        let mut masks = faces
            .iter()
            .map(|face| {
                let mask = GpuMask::new(face, style, width, height, cell_count);
                cell_count += mask.cols * mask.rows;
                mask
            })
            .collect::<Vec<_>>();
        let text = text
            .iter()
            .map(|(origin, size)| GpuMask::text(*origin, *size, width, height));
        masks.extend(text);
        let mut near = Vec::new();
        for i in 0..faces.len() {
            let first = near.len();
            let others = (0..masks.len()).filter(|j| *j != i && masks[i].meets(&masks[*j]));
            near.extend(others.map(|j| j as u32));
            masks[i].first_near = first as u32;
            masks[i].near_count = (near.len() - first) as u32;
        }
        near.push(0);
        let buffer = |label, contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE;
        let mask_buffer = buffer("Redaction faces", bytemuck::cast_slice(&masks), storage);
        let near_buffer = buffer("Redaction near faces", bytemuck::cast_slice(&near), storage);
        let params = GpuParams {
            frame_size: [width, height],
            mask_count: masks.len() as u32,
            cell_count,
        };
        let params = buffer(
            "Redaction face params",
            bytemuck::bytes_of(&params),
            wgpu::BufferUsages::UNIFORM,
        );
        let cells = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Redaction face colours"),
            size: u64::from(cell_count) * 16,
            usage: storage,
            mapped_at_creation: false,
        });
        let view = texture.create_view(&Default::default());
        let shared = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: mask_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: near_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: params.as_entire_binding(),
            },
        ];
        let group = |layout, entries: &[wgpu::BindGroupEntry]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Redaction faces"),
                layout: &layout,
                entries: &[&shared, entries].concat(),
            })
        };
        let sum_group = group(
            self.sum_pipeline.get_bind_group_layout(0),
            &[
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: cells.as_entire_binding(),
                },
            ],
        );
        let draw_group = group(
            self.draw_pipeline.get_bind_group_layout(0),
            &[wgpu::BindGroupEntry {
                binding: 5,
                resource: cells.as_entire_binding(),
            }],
        );
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Redaction face colours"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.sum_pipeline);
            pass.set_bind_group(0, &sum_group, &[]);
            pass.dispatch_workgroups(cell_count.div_ceil(64), 1, 1);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Redaction faces"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&self.draw_pipeline);
        pass.set_bind_group(0, &draw_group, &[]);
        pass.draw(0..6, 0..faces.len() as u32);
    }
}
