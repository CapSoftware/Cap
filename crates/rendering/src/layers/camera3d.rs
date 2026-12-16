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

    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn make_texture(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("camera3d blur test"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage,
            view_formats: &[],
        })
    }

    fn readback(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let padded = (width * 4).div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("camera3d blur readback"),
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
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
        queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait())
            .expect("gpu poll failed");
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range();
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
        }
        out
    }

    fn run_blur_pass(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipe: &Camera3DBlurPipeline,
        sampler: &wgpu::Sampler,
        src_view: &wgpu::TextureView,
        dst: &wgpu::Texture,
        uniforms: Camera3DBlurUniforms,
    ) -> Vec<u8> {
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bg = pipe.bind_group(device, &buf, src_view, sampler);
        let dst_view = dst.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipe.render_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([enc.finish()]);
        let size = dst.size();
        readback(device, queue, dst, size.width, size.height)
    }

    #[test]
    fn camera3d_blur_gaussian_and_bokeh_match_reference() {
        let Some((device, queue)) = test_device() else {
            eprintln!("no GPU adapter available, skipping camera3d blur test");
            return;
        };
        let (w, h) = (320u32, 180u32);
        let src = make_texture(
            &device,
            w,
            h,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let dst = make_texture(
            &device,
            w,
            h,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let spot = x % 11 == 0 && y % 9 == 0;
                pixels[i] = if spot {
                    255
                } else {
                    ((x * 17 + y * 31) % 256) as u8
                };
                pixels[i + 1] = if spot {
                    248
                } else {
                    ((x * 7 + y * 53) % 256) as u8
                };
                pixels[i + 2] = if spot {
                    240
                } else {
                    ((x * 29 + y * 13) % 256) as u8
                };
                pixels[i + 3] = 255;
            }
        }
        queue.write_texture(
            src.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let src_view = src.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pipe = Camera3DBlurPipeline::new(&device);

        for (pass, horizontal) in [(0.0_f32, true), (1.0_f32, false)] {
            for strength in [0.75_f32, 3.0, 4.0, 5.0, 15.0] {
                let uniforms = Camera3DBlurUniforms {
                    params0: [pass, 1.0, strength, 0.0],
                    params1: [0.5, 0.5, 0.0, 0.0],
                    params2: [0.5, w as f32, h as f32, 0.0],
                };
                let out =
                    run_blur_pass(&device, &queue, &pipe, &sampler, &src_view, &dst, uniforms);
                let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
                for (px, py) in [(1i32, 1i32), (w as i32 - 2, h as i32 - 2)] {
                    let gl_x = (px as f32 + 0.5) / w as f32;
                    let gl_y = 1.0 - (py as f32 + 0.5) / h as f32;
                    let aspect = w as f32 / h as f32;
                    let dist = (((gl_x - 0.5) * aspect).powi(2) + (gl_y - 0.5).powi(2)).sqrt();
                    let t = (dist / 0.35).clamp(0.0, 1.0);
                    let smooth = t * t * (3.0 - 2.0 * t);
                    let coc = smooth * smooth * strength;
                    let radius = coc.min((h as f32 * (40.0 / 1080.0)).min(160.0)) as i32;
                    let sigma = coc * 0.5;
                    let inv_s2 = 1.0 / (2.0 * sigma * sigma);
                    let mut acc = [0.0_f32; 3];
                    let mut wsum = 0.0_f32;
                    for i in -radius..=radius {
                        let weight = (-(i as f32 * i as f32) * inv_s2).exp();
                        let sx = if horizontal {
                            (px + i).clamp(0, w as i32 - 1) as usize
                        } else {
                            px as usize
                        };
                        let sy = if horizontal {
                            py as usize
                        } else {
                            (py + i).clamp(0, h as i32 - 1) as usize
                        };
                        let si = (sy * w as usize + sx) * 4;
                        for c in 0..3 {
                            acc[c] += f32::from(pixels[si + c]) * weight;
                        }
                        wsum += weight;
                    }
                    let oi = (py as usize * w as usize + px as usize) * 4;
                    for c in 0..3 {
                        let expected = (acc[c] / wsum).round() as u8;
                        assert!(
                            out[oi + c].abs_diff(expected) <= 1,
                            "gaussian pass={pass} ({px},{py}) strength={strength} ch={c}: got={} expected={expected}",
                            out[oi + c]
                        );
                    }
                }
                if strength < 1.0 {
                    assert_eq!(
                        &out[center_idx..center_idx + 3],
                        &pixels[center_idx..center_idx + 3]
                    );
                }
            }
        }

        let bokeh_uniforms = Camera3DBlurUniforms {
            params0: [2.0, 1.0, 9.0, 0.0],
            params1: [0.5, 0.5, 0.2, 0.0],
            params2: [0.5, w as f32, h as f32, 0.0],
        };
        let bokeh_out = run_blur_pass(
            &device,
            &queue,
            &pipe,
            &sampler,
            &src_view,
            &dst,
            bokeh_uniforms,
        );
        let focus_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
        assert_eq!(
            &bokeh_out[focus_idx..focus_idx + 4],
            &pixels[focus_idx..focus_idx + 4]
        );
        let sample_bilinear = |u: f32, v: f32| -> [f32; 3] {
            let fx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let fy = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
            let x0 = fx.floor() as usize;
            let y0 = fy.floor() as usize;
            let x1 = (x0 + 1).min(w as usize - 1);
            let y1 = (y0 + 1).min(h as usize - 1);
            let tx = fx - x0 as f32;
            let ty = fy - y0 as f32;
            let mut rgb = [0.0_f32; 3];
            for (c, out) in rgb.iter_mut().enumerate() {
                let p = |x, y| f32::from(pixels[(y * w as usize + x) * 4 + c]) / 255.0;
                let top = p(x0, y0) * (1.0 - tx) + p(x1, y0) * tx;
                let bot = p(x0, y1) * (1.0 - tx) + p(x1, y1) * tx;
                *out = top * (1.0 - ty) + bot * ty;
            }
            rgb
        };
        let (bx, by) = (12usize, 12usize);
        let u_coord = (bx as f32 + 0.5) / w as f32;
        let v_coord = (by as f32 + 0.5) / h as f32;
        let aspect = w as f32 / h as f32;
        let dx = (u_coord - 0.5) * aspect;
        let dy = (1.0 - v_coord) - 0.5;
        let edge = 0.1_f32;
        let t = (((dx * dx + dy * dy).sqrt() - edge) / (edge + 0.35)).clamp(0.0, 1.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        let coc = smooth * smooth * 9.0;
        let mut acc = sample_bilinear(u_coord, v_coord);
        let mut wsum = 1.0_f32;
        for ring in 1..=3 {
            let n = ring * 5;
            let r = ring as f32 * (coc / 3.0);
            let rw = 1.0 * 0.7 + (ring as f32 / 3.0) * 0.3;
            for j in 0..n {
                let a = std::f32::consts::TAU * j as f32 / n as f32;
                let ox = a.cos() / aspect * r / h as f32;
                let oy = -a.sin() * r / h as f32;
                let s = sample_bilinear(u_coord + ox, v_coord + oy);
                let luma = s[0] * 0.299 + s[1] * 0.587 + s[2] * 0.114;
                let g = ((luma - 0.7) / 0.3).clamp(0.0, 1.0);
                let gain = 1.0 + g * g * (3.0 - 2.0 * g) * 1.5;
                let weight = rw * gain;
                for c in 0..3 {
                    acc[c] += s[c] * weight;
                }
                wsum += weight;
            }
        }
        let bi = (by * w as usize + bx) * 4;
        for c in 0..3 {
            let expected = ((acc[c] / wsum).clamp(0.0, 1.0) * 255.0).round() as u8;
            assert!(
                bokeh_out[bi + c].abs_diff(expected) <= 2,
                "bokeh ch={c}: got={} expected={expected}",
                bokeh_out[bi + c]
            );
        }
    }
}
