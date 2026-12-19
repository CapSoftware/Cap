use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

const CHANNELS: usize = 8;
const SUBPIXELS: usize = 4;
const _: () = assert!(CHANNELS == 8, "the shader is written for 8 channels");

/// The two networks: a deeper one where the screen is magnified 1.8x
/// or more, and a shallower one below that, where the visible source (and so
/// the work) is larger and depth adds little.
const DEEP_LAYERS: usize = 5;
const SHALLOW_LAYERS: usize = 3;
const DEEP_WEIGHTS: &[u8] = include_bytes!("models/screen-upscale.bin");
const SHALLOW_WEIGHTS: &[u8] = include_bytes!("models/screen-upscale-shallow.bin");
const _: () = assert!(DEEP_WEIGHTS.len() == parameters(DEEP_LAYERS) * 4);
const _: () = assert!(SHALLOW_WEIGHTS.len() == parameters(SHALLOW_LAYERS) * 4);
// The first and last layers run as separate passes.
const _: () = assert!(SHALLOW_LAYERS >= 2 && DEEP_LAYERS >= 2);
pub const DEEP_FROM_MAGNIFICATION: f32 = 1.8;

const fn parameters(layers: usize) -> usize {
    (3 * CHANNELS * 9 + CHANNELS)
        + (layers - 1) * (2 * CHANNELS * CHANNELS * 9 + CHANNELS)
        + (2 * CHANNELS * layers * SUBPIXELS + SUBPIXELS)
}

/// Texels each side of an output texel that the deeper network reads.
/// Stripes overlap by this much so they join without seams.
pub const HALO: u32 = DEEP_LAYERS as u32;
/// Texels in one stripe's buffers (the halo rows included). Each texel takes
/// two feature buffers of eight f16 values and four f16 residuals: 40 bytes.
const MAX_STRIPE_TEXELS: u64 = 1 << 20;
const FEATURE_BYTES: u64 = 16;
const RESIDUAL_BYTES: u64 = 8;
const TILE: [u32; 2] = [16, 8];
/// Source range (8-bit levels) at or below which a tile keeps the plain
/// bilinear result. The 2x2 clamp already pins such tiles to their range.
const FLAT_RANGE: f32 = 4.0 / 255.0;

#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct Params {
    size: [u32; 2],
    source_origin: [i32; 2],
    source_max: [i32; 2],
    write_rows: [u32; 2],
    out_origin: [i32; 2],
    tiles: [u32; 2],
    flat_range: f32,
    reach: i32,
    layer: u32,
    pad: u32,
}

const PARAM_SIZE: u64 = size_of::<Params>() as u64;

struct Weights {
    convs: Vec<(wgpu::Buffer, wgpu::Buffer)>,
    readout: wgpu::Buffer,
}

impl Weights {
    fn layers(&self) -> usize {
        self.convs.len()
    }
}

/// Buffer rows for a stripe of a `width`-texel rect: as many as fit `budget`
/// texels, at least enough for a tile row plus the halo, at most the whole
/// rect.
fn buffer_rows(width: u32, height: u32, budget: u64) -> u32 {
    let fitting = (budget / u64::from(width)).min(u64::from(u32::MAX)) as u32;
    (height + 2 * HALO).min(fitting.max(2 * HALO + TILE[1]))
}

/// Stripe buffers, sized in texels and tiles rather than by shape: the
/// shaders index by the current stripe's own width, so any stripe whose
/// texel and tile counts fit can reuse them.
struct Stripes {
    texels: u64,
    tiles: u64,
    features: [wgpu::Buffer; 2],
    residual: wgpu::Buffer,
    flat_tiles: wgpu::Buffer,
    params_buffer: wgpu::Buffer,
    params_slots: usize,
    classify_bind_group: wgpu::BindGroup,
    deep_bind_groups: Vec<wgpu::BindGroup>,
    shallow_bind_groups: Vec<wgpu::BindGroup>,
}

/// A 2x upscaler for screen content: 3x3 convolutions at the source
/// resolution with a readout over every layer that predicts one residual per
/// 2x2 output sub-pixel, added to a bilinear 2x upscale.
pub struct ScreenUpscaleNet {
    classify: wgpu::ComputePipeline,
    first: wgpu::ComputePipeline,
    body: wgpu::ComputePipeline,
    last: wgpu::ComputePipeline,
    source_layout: wgpu::BindGroupLayout,
    finish_layout: wgpu::BindGroupLayout,
    deep: Weights,
    shallow: Weights,
    stripes: Option<Stripes>,
    param_stride: usize,
    params_staging: Vec<u8>,
    stripe_tiles: Vec<[u32; 2]>,
    max_stripe_texels: u64,
    flat_range: f32,
}

/// Packs a `[out][in][taps]` convolution into the shader's layout: one
/// column-major 4x4 block per (output group, input group, tap), so
/// `block * input` adds that tap's contribution to four output channels.
fn pack(weights: &[f32], inputs: usize, outputs: usize, taps: usize) -> Vec<f32> {
    let in_groups = inputs.div_ceil(4);
    let out_groups = outputs.div_ceil(4);
    let mut blocks = vec![0.0; out_groups * in_groups * taps * 16];
    for out_group in 0..out_groups {
        for in_group in 0..in_groups {
            for tap in 0..taps {
                let block = ((out_group * in_groups + in_group) * taps + tap) * 16;
                for column in 0..4 {
                    let input = in_group * 4 + column;
                    for row in 0..4 {
                        let output = out_group * 4 + row;
                        if input < inputs && output < outputs {
                            blocks[block + column * 4 + row] =
                                weights[(output * inputs + input) * taps + tap];
                        }
                    }
                }
            }
        }
    }
    blocks
}

fn decode_weights(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .collect()
}

/// The tensors in file order: each convolution's weights and bias,
/// then the readout's weights (`[subpixel][layer][positive, negative][channel]`)
/// and bias.
struct Tensors {
    convs: Vec<(Vec<f32>, Vec<f32>)>,
    readout: Vec<f32>,
    readout_bias: Vec<f32>,
}

fn tensors(bytes: &[u8], layers: usize) -> Tensors {
    let all = decode_weights(bytes);
    assert_eq!(all.len(), parameters(layers), "weights for {layers} layers");
    let mut cursor = 0;
    let mut take = |count: usize| {
        let slice = all[cursor..cursor + count].to_vec();
        cursor += count;
        slice
    };
    let mut convs = vec![(take(CHANNELS * 3 * 9), take(CHANNELS))];
    for _ in 1..layers {
        convs.push((take(CHANNELS * 2 * CHANNELS * 9), take(CHANNELS)));
    }
    let readout = take(SUBPIXELS * 2 * CHANNELS * layers);
    let readout_bias = take(SUBPIXELS);
    Tensors {
        convs,
        readout,
        readout_bias,
    }
}

impl ScreenUpscaleNet {
    pub fn new(device: &wgpu::Device) -> Self {
        let module =
            device.create_shader_module(wgpu::include_wgsl!("shaders/screen-upscale-net.wgsl"));
        let layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let source = entry(
            0,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        );
        let target = entry(
            1,
            wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::Rgba8Unorm,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
        );
        let source_layout = layout("Screen upscale source", &[source]);
        let finish_layout = layout("Screen upscale finish", &[source, target]);
        let params = entry(
            0,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(PARAM_SIZE),
            },
        );
        let uniform = |binding| {
            entry(
                binding,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            )
        };
        let storage = |binding, read_only| {
            entry(
                binding,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            )
        };
        let kernels = uniform(1);
        let bias = uniform(2);
        let input = storage(3, true);
        let features = storage(4, false);
        let readout = uniform(5);
        let residual = storage(6, false);
        let flat_tiles = storage(7, false);
        let pipeline = |entry_point: &str,
                        buffers: &[wgpu::BindGroupLayoutEntry],
                        textures: Option<&wgpu::BindGroupLayout>| {
            let buffers = layout(entry_point, buffers);
            let mut bind_group_layouts = vec![&buffers];
            bind_group_layouts.extend(textures);
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry_point),
                bind_group_layouts: &bind_group_layouts,
                push_constant_ranges: &[],
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: wgpu::PipelineCompilationOptions {
                    // Naga's single-lane HLSL clear is costly under FXC. Every shared read follows a synchronized write.
                    zero_initialize_workgroup_memory: false,
                    ..Default::default()
                },
                cache: None,
            })
        };
        let buffer = |label: &str, data: &[f32]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(data),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };

        let weights = |bytes: &[u8], layers: usize| {
            let tensors = tensors(bytes, layers);
            let convs = tensors
                .convs
                .iter()
                .enumerate()
                .map(|(index, (weights, bias))| {
                    let inputs = if index == 0 { 3 } else { 2 * CHANNELS };
                    let mut packed = pack(weights, inputs, CHANNELS, 9);
                    packed.resize(72 * 16, 0.0);
                    let mut bias = bias.clone();
                    if index == 0 {
                        bias.extend_from_slice(&tensors.readout_bias);
                    }
                    bias.resize(12, 0.0);
                    (
                        buffer("Screen upscale weights", &packed),
                        buffer("Screen upscale bias", &bias),
                    )
                })
                .collect();
            let per_layer = 2 * CHANNELS;
            let mut readout: Vec<f32> = (0..layers)
                .flat_map(|layer| {
                    let slice: Vec<f32> = (0..SUBPIXELS)
                        .flat_map(|subpixel| {
                            let start = (subpixel * layers + layer) * per_layer;
                            tensors.readout[start..start + per_layer].to_vec()
                        })
                        .collect();
                    pack(&slice, per_layer, SUBPIXELS, 1)
                })
                .collect();
            readout.resize(20 * 16, 0.0);
            Weights {
                convs,
                readout: buffer("Screen upscale readout", &readout),
            }
        };

        Self {
            classify: pipeline("classify", &[params, flat_tiles], Some(&source_layout)),
            first: pipeline(
                "first",
                &[
                    params, kernels, bias, features, readout, residual, flat_tiles,
                ],
                Some(&source_layout),
            ),
            body: pipeline(
                "body",
                &[
                    params, kernels, bias, input, features, readout, residual, flat_tiles,
                ],
                None,
            ),
            last: pipeline(
                "last",
                &[params, kernels, bias, input, readout, residual, flat_tiles],
                Some(&finish_layout),
            ),
            source_layout,
            finish_layout,
            deep: weights(DEEP_WEIGHTS, DEEP_LAYERS),
            shallow: weights(SHALLOW_WEIGHTS, SHALLOW_LAYERS),
            stripes: None,
            param_stride: size_of::<Params>()
                .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as usize),
            params_staging: Vec::new(),
            stripe_tiles: Vec::new(),
            max_stripe_texels: MAX_STRIPE_TEXELS,
            flat_range: FLAT_RANGE,
        }
    }

    fn ensure_stripes(&mut self, device: &wgpu::Device, width: u32, rows: u32, slots: usize) {
        let texels = u64::from(width) * u64::from(rows);
        let tiles = u64::from(width.div_ceil(TILE[0])) * u64::from(rows.div_ceil(TILE[1]));
        let previous = self.stripes.as_ref();
        if previous
            .is_some_and(|s| s.texels >= texels && s.tiles >= tiles && s.params_slots >= slots)
        {
            return;
        }
        let buffer = |label: &str, bytes: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes.max(16),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let (texels, features, residual) = if let Some(s) = previous.filter(|s| s.texels >= texels)
        {
            (s.texels, s.features.clone(), s.residual.clone())
        } else {
            let features = [
                buffer("Screen upscale features", texels * FEATURE_BYTES),
                buffer("Screen upscale features", texels * FEATURE_BYTES),
            ];
            let residual = buffer("Screen upscale residual", texels * RESIDUAL_BYTES);
            (texels, features, residual)
        };
        let (tiles, flat_tiles) = if let Some(s) = previous.filter(|s| s.tiles >= tiles) {
            (s.tiles, s.flat_tiles.clone())
        } else {
            (tiles, buffer("Screen upscale flat tiles", tiles * 4))
        };
        let (params_slots, params_buffer) =
            if let Some(s) = previous.filter(|s| s.params_slots >= slots) {
                (s.params_slots, s.params_buffer.clone())
            } else {
                let params = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Screen upscale params"),
                    size: (slots * self.param_stride) as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                (slots, params)
            };
        let group = |pipeline: &wgpu::ComputePipeline, entries: &[wgpu::BindGroupEntry<'_>]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Screen upscale pass"),
                layout: &pipeline.get_bind_group_layout(0),
                entries,
            })
        };
        let params = wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &params_buffer,
                offset: 0,
                size: wgpu::BufferSize::new(PARAM_SIZE),
            }),
        };
        fn storage(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        let classify_bind_group = group(&self.classify, &[params.clone(), storage(7, &flat_tiles)]);
        let layer_groups = |weights: &Weights| {
            weights
                .convs
                .iter()
                .enumerate()
                .map(|(layer, (kernel, bias))| {
                    let mut entries = vec![
                        params.clone(),
                        storage(1, kernel),
                        storage(2, bias),
                        storage(5, &weights.readout),
                        storage(6, &residual),
                        storage(7, &flat_tiles),
                    ];
                    if layer > 0 {
                        entries.push(storage(3, &features[(layer - 1) % 2]));
                    }
                    if layer + 1 < weights.layers() {
                        entries.push(storage(4, &features[layer % 2]));
                    }
                    group(self.layer_pipeline(layer, weights.layers()), &entries)
                })
                .collect()
        };
        self.stripes = Some(Stripes {
            classify_bind_group,
            deep_bind_groups: layer_groups(&self.deep),
            shallow_bind_groups: layer_groups(&self.shallow),
            texels,
            tiles,
            features,
            residual,
            flat_tiles,
            params_buffer,
            params_slots,
        });
    }

    fn layer_pipeline(&self, layer: usize, layers: usize) -> &wgpu::ComputePipeline {
        if layer == 0 {
            &self.first
        } else if layer + 1 == layers {
            &self.last
        } else {
            &self.body
        }
    }

    /// Records the network over the source texels `rect` (`[x0, y0, x1, y1]`)
    /// of `source` (a view and its size), writing the 2x result to `target`
    /// from its origin. `target` must be a storage-bindable `Rgba8Unorm`
    /// texture of at least twice `rect`'s size. `deep` picks the deeper
    /// network.
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        (source, source_size): (&wgpu::TextureView, [u32; 2]),
        rect: [u32; 4],
        target: &wgpu::TextureView,
        deep: bool,
    ) {
        let width = rect[2].saturating_sub(rect[0]);
        let height = rect[3].saturating_sub(rect[1]);
        if width == 0 || height == 0 || source_size[0] == 0 || source_size[1] == 0 {
            return;
        }
        let buffer_rows = buffer_rows(width, height, self.max_stripe_texels);
        let stripe_rows = buffer_rows - 2 * HALO;
        let layers = if deep {
            self.deep.layers()
        } else {
            self.shallow.layers()
        };
        let stripe_count = height.div_ceil(stripe_rows) as usize;
        let slots = stripe_count * layers;
        self.ensure_stripes(device, width, buffer_rows, slots);
        let Some(stripes) = &self.stripes else {
            return;
        };
        let bind_groups = if deep {
            &stripes.deep_bind_groups
        } else {
            &stripes.shallow_bind_groups
        };

        self.params_staging.resize(slots * self.param_stride, 0);
        self.stripe_tiles.clear();
        for (stripe, params) in self
            .params_staging
            .chunks_exact_mut(layers * self.param_stride)
            .enumerate()
        {
            let start = rect[1] + stripe as u32 * stripe_rows;
            let end = (start + stripe_rows).min(rect[3]);
            let buffer_start = start.saturating_sub(HALO).max(rect[1]);
            let buffer_end = (end + HALO).min(rect[3]);
            let rows = buffer_end - buffer_start;
            let tiles = [width.div_ceil(TILE[0]), rows.div_ceil(TILE[1])];
            self.stripe_tiles.push(tiles);
            let mut p = Params {
                size: [width, rows],
                source_origin: [rect[0] as i32, buffer_start as i32],
                source_max: [source_size[0] as i32 - 1, source_size[1] as i32 - 1],
                write_rows: [start - buffer_start, end - buffer_start],
                out_origin: [0, (buffer_start - rect[1]) as i32],
                tiles,
                flat_range: self.flat_range,
                reach: layers as i32,
                layer: 0,
                pad: 0,
            };
            for (layer, slot) in params.chunks_exact_mut(self.param_stride).enumerate() {
                p.layer = layer as u32;
                slot[..size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(&p));
            }
        }
        let staging = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Screen upscale params staging"),
            contents: &self.params_staging,
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        encoder.copy_buffer_to_buffer(
            &staging,
            0,
            &stripes.params_buffer,
            0,
            self.params_staging.len() as u64,
        );

        let source_entry = wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(source),
        };
        let source_textures = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Screen upscale source"),
            layout: &self.source_layout,
            entries: std::slice::from_ref(&source_entry),
        });
        let finish_textures = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Screen upscale finish"),
            layout: &self.finish_layout,
            entries: &[
                source_entry,
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(target),
                },
            ],
        });

        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Screen upscale network"),
            timestamp_writes: None,
        });
        let mut offset = 0;
        for &[x, y] in &self.stripe_tiles {
            pass.set_pipeline(&self.classify);
            pass.set_bind_group(0, &stripes.classify_bind_group, &[offset]);
            pass.set_bind_group(1, &source_textures, &[]);
            pass.dispatch_workgroups(x, y, 1);
            for (layer, group) in bind_groups.iter().enumerate() {
                pass.set_pipeline(self.layer_pipeline(layer, layers));
                pass.set_bind_group(0, group, &[offset]);
                if layer == 0 {
                    pass.set_bind_group(1, &source_textures, &[]);
                } else if layer + 1 == layers {
                    pass.set_bind_group(1, &finish_textures, &[]);
                }
                pass.dispatch_workgroups(x, y, 1);
                offset += self.param_stride as u32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: crate::force_software_wgpu_adapter(),
            ..Default::default()
        }))
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn upscale(
        stripe_texels: u64,
        flat_range: f32,
        pixels: &[u8],
        size: [u32; 2],
        deep: bool,
    ) -> Option<Vec<u8>> {
        let (device, queue) = test_device()?;
        let mut net = ScreenUpscaleNet::new(&device);
        net.max_stripe_texels = stripe_texels;
        net.flat_range = flat_range;
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = encode_upscale(
            &device,
            &queue,
            &mut encoder,
            &mut net,
            (pixels, size),
            [0, 0, size[0], size[1]],
            deep,
        );
        queue.submit([encoder.finish()]);
        Some(read_pixels(&device, &readback, size[0]))
    }

    fn encode_upscale(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        net: &mut ScreenUpscaleNet,
        (pixels, size): (&[u8], [u32; 2]),
        rect: [u32; 4],
        deep: bool,
    ) -> wgpu::Buffer {
        let extent = |width, height| wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let source = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: extent(size[0], size[1]),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            pixels,
        );
        let output = extent((rect[2] - rect[0]) * 2, (rect[3] - rect[1]) * 2);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: output,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row_bytes = (output.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row_bytes * output.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        net.encode(
            device,
            encoder,
            (&source.create_view(&Default::default()), size),
            rect,
            &target.create_view(&Default::default()),
            deep,
        );
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: None,
                },
            },
            output,
        );
        readback
    }

    fn read_pixels(device: &wgpu::Device, readback: &wgpu::Buffer, width: u32) -> Vec<u8> {
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::Wait).expect("readback");
        let row_bytes = width * 2 * 4;
        let pitch = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        slice
            .get_mapped_range()
            .chunks_exact(pitch as usize)
            .flat_map(|row| &row[..row_bytes as usize])
            .copied()
            .collect()
    }

    fn pattern(size: [u32; 2]) -> Vec<u8> {
        (0..size[0] * size[1])
            .flat_map(|i| {
                let (x, y) = (i % size[0], i / size[0]);
                let text = ((x / 3 + y / 4) % 5 == 0) as u8 * 200;
                let flat = x < size[0] / 3;
                if flat {
                    [40, 44, 52, 255]
                } else {
                    [text, (x * 4) as u8, (y * 3) as u8 ^ text, 255]
                }
            })
            .collect()
    }

    fn cpu_network(pixels: &[u8], size: [u32; 2], bytes: &[u8], layers: usize) -> Vec<f32> {
        let (w, h) = (size[0] as i32, size[1] as i32);
        let at = |x: i32, y: i32| (y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize;
        let image: Vec<[f32; 3]> = pixels
            .chunks(4)
            .map(|p| {
                [
                    p[0] as f32 / 255.0,
                    p[1] as f32 / 255.0,
                    p[2] as f32 / 255.0,
                ]
            })
            .collect();
        let tensors = tensors(bytes, layers);
        let conv =
            |input: &dyn Fn(usize, usize) -> f32, inputs: usize, weights: &[f32], bias: &[f32]| {
                let mut out = vec![0.0f32; (w * h) as usize * CHANNELS];
                for y in 0..h {
                    for x in 0..w {
                        for (o, &b) in bias.iter().enumerate() {
                            let mut acc = b;
                            for i in 0..inputs {
                                for tap in 0..9 {
                                    let (sx, sy) = (x + tap as i32 % 3 - 1, y + tap as i32 / 3 - 1);
                                    if sx >= 0 && sy >= 0 && sx < w && sy < h {
                                        acc += weights[(o * inputs + i) * 9 + tap]
                                            * input((sy * w + sx) as usize, i);
                                    }
                                }
                            }
                            out[(y * w + x) as usize * CHANNELS + o] = acc;
                        }
                    }
                }
                out
            };
        let crelu = |features: &[f32], texel: usize, i: usize| {
            let v = features[texel * CHANNELS + i % CHANNELS];
            if i < CHANNELS {
                v.max(0.0)
            } else {
                (-v).max(0.0)
            }
        };
        let mut outputs = vec![conv(
            &|texel, i| image[texel][i],
            3,
            &tensors.convs[0].0,
            &tensors.convs[0].1,
        )];
        for (weights, bias) in &tensors.convs[1..] {
            let previous = outputs.last().expect("layer").clone();
            outputs.push(conv(
                &|texel, i| crelu(&previous, texel, i),
                2 * CHANNELS,
                weights,
                bias,
            ));
        }
        let mut out = vec![0.0f32; (w * h * 4 * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let texel = (y * w + x) as usize;
                for (s, &readout_bias) in tensors.readout_bias.iter().enumerate() {
                    let mut r = readout_bias;
                    for (layer, features) in outputs.iter().enumerate() {
                        for i in 0..2 * CHANNELS {
                            r += tensors.readout[(s * layers + layer) * 2 * CHANNELS + i]
                                * crelu(features, texel, i);
                        }
                    }
                    let (dx, dy) = ((s & 1) as i32 * 2 - 1, (s >> 1) as i32 * 2 - 1);
                    let taps = [at(x, y), at(x + dx, y), at(x, y + dy), at(x + dx, y + dy)];
                    let weights = [0.5625, 0.1875, 0.1875, 0.0625];
                    let (ox, oy) = (2 * x + (s & 1) as i32, 2 * y + (s >> 1) as i32);
                    let first = ((oy * 2 * w + ox) * 3) as usize;
                    for (c, slot) in out[first..first + 3].iter_mut().enumerate() {
                        let values = taps.map(|t| image[t][c]);
                        let base: f32 = values.iter().zip(weights).map(|(v, k)| v * k).sum();
                        let lo = values.iter().copied().fold(1.0f32, f32::min);
                        let hi = values.iter().copied().fold(0.0f32, f32::max);
                        *slot = (base + r).clamp(lo, hi);
                    }
                }
            }
        }
        out
    }

    #[test]
    fn gpu_matches_both_networks() {
        gpu_matches([64, 24]);
    }

    #[test]
    fn gpu_matches_unaligned_sizes() {
        gpu_matches([37, 23]);
        gpu_matches([17, 9]);
    }

    fn gpu_matches(size: [u32; 2]) {
        let pixels = pattern(size);
        for (deep, bytes, layers) in [
            (true, DEEP_WEIGHTS, DEEP_LAYERS),
            (false, SHALLOW_WEIGHTS, SHALLOW_LAYERS),
        ] {
            let Some(gpu) = upscale(u64::MAX, -1.0, &pixels, size, deep) else {
                return;
            };
            let expected = cpu_network(&pixels, size, bytes, layers);
            assert_eq!(gpu.len(), (size[0] * size[1] * 16) as usize);
            let worst = gpu
                .chunks_exact(4)
                .zip(expected.chunks_exact(3))
                .flat_map(|(g, e)| (0..3).map(move |c| (g[c] as f32 / 255.0 - e[c]).abs()))
                .fold(0.0f32, f32::max);
            assert!(
                worst <= 1.0 / 255.0 + 1e-4,
                "{size:?}, {layers} layers, worst difference {worst}"
            );
        }
    }

    #[test]
    fn repeated_multi_stripe_and_mode_switches_match_reference() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let mut net = ScreenUpscaleNet::new(&device);
        net.max_stripe_texels = 1;
        let size = [80, 56];
        let pixels = pattern(size);
        let mut encoders = [(); 2].map(|_| device.create_command_encoder(&Default::default()));
        let cases = [
            (0, false, [37, 23]),
            (0, true, [64, 40]),
            (0, false, [64, 40]),
            (1, true, [37, 23]),
            (1, false, [64, 40]),
            (1, true, [64, 48]),
        ];
        let mut cached = None;
        let outputs = cases.map(|(encoder, deep, [width, height])| {
            let result = encode_upscale(
                &device,
                &queue,
                &mut encoders[encoder],
                &mut net,
                (&pixels, size),
                [5, 7, 5 + width, 7 + height],
                deep,
            );
            let stripes = net.stripes.as_ref().expect("stripes");
            let layers = if deep { DEEP_LAYERS } else { SHALLOW_LAYERS };
            let slots = height.div_ceil(TILE[1]) as usize * layers;
            assert!(stripes.params_slots >= slots);
            if let Some((texels, tiles, capacity, group)) = &cached
                && stripes.texels == *texels
                && stripes.tiles == *tiles
                && slots <= *capacity
            {
                assert_eq!(&stripes.classify_bind_group, group);
            } else {
                cached = Some((
                    stripes.texels,
                    stripes.tiles,
                    stripes.params_slots,
                    stripes.classify_bind_group.clone(),
                ));
            }
            result
        });
        queue.submit(encoders.map(wgpu::CommandEncoder::finish));

        net.max_stripe_texels = u64::MAX;
        for ((_, deep, [width, height]), output) in cases.into_iter().zip(outputs) {
            let cropped: Vec<u8> = pixels
                .chunks_exact(size[0] as usize * 4)
                .skip(7)
                .take(height as usize)
                .flat_map(|row| &row[5 * 4..(5 + width as usize) * 4])
                .copied()
                .collect();
            let mut encoder = device.create_command_encoder(&Default::default());
            let reference = encode_upscale(
                &device,
                &queue,
                &mut encoder,
                &mut net,
                (&cropped, [width, height]),
                [0, 0, width, height],
                deep,
            );
            queue.submit([encoder.finish()]);
            assert_eq!(
                read_pixels(&device, &output, width),
                read_pixels(&device, &reference, width),
                "{width}x{height}, deep={deep}"
            );
        }
    }

    #[test]
    fn stripe_buffers_stay_within_budget_across_shapes() {
        let Some((device, _queue)) = test_device() else {
            return;
        };
        let mut net = ScreenUpscaleNet::new(&device);
        for (width, height) in [(512u32, 1800u32), (3000, 512), (512, 1800)] {
            let rows = buffer_rows(width, height, MAX_STRIPE_TEXELS);
            net.ensure_stripes(&device, width, rows, DEEP_LAYERS);
            let stripes = net.stripes.as_ref().expect("stripes");
            assert!(
                stripes.features[0].size() <= MAX_STRIPE_TEXELS * FEATURE_BYTES,
                "{width}x{height}"
            );
            assert!(stripes.texels >= u64::from(width) * u64::from(rows));
        }
    }

    #[test]
    fn stripes_join_without_seams() {
        let size = [64u32, 72];
        let pixels = pattern(size);
        let Some(whole) = upscale(u64::MAX, FLAT_RANGE, &pixels, size, true) else {
            return;
        };
        let striped = upscale(1, FLAT_RANGE, &pixels, size, true).expect("second render");
        assert_eq!(whole.len(), (size[0] * size[1] * 16) as usize);
        assert_eq!(whole, striped);
    }

    #[test]
    fn flat_tiles_keep_the_flat_colour() {
        let size = [64u32, 32];
        let pixels = pattern(size);
        let Some(out) = upscale(u64::MAX, FLAT_RANGE, &pixels, size, false) else {
            return;
        };
        for y in 0..size[1] * 2 {
            for x in 0..8 {
                let i = ((y * size[0] * 2 + x) * 4) as usize;
                assert_eq!(&out[i..i + 3], &[40, 44, 52], "texel {x},{y}");
            }
        }
    }

    #[test]
    fn weights_cover_every_layer() {
        for (bytes, layers) in [
            (DEEP_WEIGHTS, DEEP_LAYERS),
            (SHALLOW_WEIGHTS, SHALLOW_LAYERS),
        ] {
            let tensors = tensors(bytes, layers);
            assert_eq!(tensors.convs.len(), layers);
            assert_eq!(tensors.readout_bias.len(), SUBPIXELS);
            assert!(decode_weights(bytes).iter().all(|w| w.is_finite()));
        }
    }

    #[test]
    fn packing_places_each_weight_in_its_block() {
        let (inputs, outputs, taps) = (3, 6, 9);
        let weights: Vec<f32> = (0..inputs * outputs * taps).map(|i| i as f32).collect();
        let blocks = pack(&weights, inputs, outputs, taps);
        assert_eq!(blocks.len(), 2 * taps * 16);
        for output in 0..outputs {
            for input in 0..inputs {
                for tap in 0..taps {
                    let block = ((output / 4) * taps + tap) * 16;
                    assert_eq!(
                        blocks[block + input * 4 + output % 4],
                        weights[(output * inputs + input) * taps + tap]
                    );
                }
            }
        }
    }
}
