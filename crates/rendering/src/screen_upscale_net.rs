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

struct Stripes {
    texels: u64,
    tiles: u64,
    params_slots: usize,
    #[cfg(test)]
    features: [wgpu::Buffer; 2],
    params: wgpu::Buffer,
    classify_bind_group: wgpu::BindGroup,
    deep_bind_groups: Vec<wgpu::BindGroup>,
    shallow_bind_groups: Vec<wgpu::BindGroup>,
}

struct Layouts {
    classify_group0: wgpu::BindGroupLayout,
    first_group0: wgpu::BindGroupLayout,
    body_group0: wgpu::BindGroupLayout,
    last_group0: wgpu::BindGroupLayout,
    source_only_group1: wgpu::BindGroupLayout,
    source_target_group1: wgpu::BindGroupLayout,
}

/// A 2x upscaler for screen content: 3x3 convolutions at the source
/// resolution with a readout over every layer that predicts one residual per
/// 2x2 output sub-pixel, added to a bilinear 2x upscale.
pub struct ScreenUpscaleNet {
    classify: wgpu::ComputePipeline,
    first: wgpu::ComputePipeline,
    body: wgpu::ComputePipeline,
    last: wgpu::ComputePipeline,
    layouts: Layouts,
    params_stride: u32,
    deep: Weights,
    shallow: Weights,
    stripes: Option<Stripes>,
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

fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let exp_unbiased = exp - 127;
    if exp_unbiased > 15 {
        return sign | 0x7c00;
    }
    if exp_unbiased < -25 {
        return sign;
    }
    if exp_unbiased < -14 {
        let shift = (-14 - exp_unbiased) as u32;
        let full = 0x0080_0000 | mant;
        let half_lsb = 1u32 << (shift + 12);
        let rounded = full + half_lsb - 1 + ((full >> (shift + 13)) & 1);
        return sign | ((rounded >> (shift + 13)) as u16);
    }
    let half_exp = (exp_unbiased + 15) as u32;
    let round_bit = 0x0000_1000u32;
    let rounded = mant + round_bit - 1 + ((mant >> 13) & 1);
    if (rounded & 0x0080_0000) != 0 {
        let next_exp = half_exp + 1;
        if next_exp >= 31 {
            return sign | 0x7c00;
        }
        return sign | ((next_exp as u16) << 10);
    }
    sign | ((half_exp as u16) << 10) | ((rounded >> 13) as u16)
}

fn uniform_entry(binding: u32, dynamic: bool, min_size: Option<u64>) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: min_size.and_then(std::num::NonZeroU64::new),
        },
        count: None,
    }
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl Layouts {
    fn new(device: &wgpu::Device) -> Self {
        let params_size = Some(std::mem::size_of::<Params>() as u64);
        let make_group0 = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let classify_group0 = make_group0(
            "Screen upscale classify group 0",
            &[uniform_entry(0, true, params_size), storage_entry(7, false)],
        );
        let first_group0 = make_group0(
            "Screen upscale first group 0",
            &[
                uniform_entry(0, true, params_size),
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(4, false),
                storage_entry(5, true),
                storage_entry(6, false),
                storage_entry(7, false),
            ],
        );
        let body_group0 = make_group0(
            "Screen upscale body group 0",
            &[
                uniform_entry(0, true, params_size),
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(4, false),
                storage_entry(5, true),
                storage_entry(6, false),
                storage_entry(7, false),
            ],
        );
        let last_group0 = make_group0(
            "Screen upscale last group 0",
            &[
                uniform_entry(0, true, params_size),
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(5, true),
                storage_entry(6, false),
                storage_entry(7, false),
            ],
        );
        let source_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let target_entry = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::Rgba8Unorm,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let source_only_group1 =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Screen upscale source group 1"),
                entries: &[source_entry],
            });
        let source_target_group1 =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Screen upscale finish group 1"),
                entries: &[source_entry, target_entry],
            });
        Self {
            classify_group0,
            first_group0,
            body_group0,
            last_group0,
            source_only_group1,
            source_target_group1,
        }
    }
}

impl ScreenUpscaleNet {
    pub fn new(device: &wgpu::Device) -> Self {
        let use_f16 = device.features().contains(wgpu::Features::SHADER_F16);
        let module = device.create_shader_module(if use_f16 {
            wgpu::include_wgsl!("shaders/screen-upscale-net-f16.wgsl")
        } else {
            wgpu::include_wgsl!("shaders/screen-upscale-net.wgsl")
        });
        let layouts = Layouts::new(device);
        let pipeline = |entry_point: &str, group_layouts: &[&wgpu::BindGroupLayout]| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry_point),
                bind_group_layouts: group_layouts,
                push_constant_ranges: &[],
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let weight_buffer = |label: &str, data: &[f32]| {
            if use_f16 {
                let half_data: Vec<u16> = data.iter().copied().map(f32_to_f16_bits).collect();
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::cast_slice(&half_data),
                    usage: wgpu::BufferUsages::STORAGE,
                })
            } else {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::cast_slice(data),
                    usage: wgpu::BufferUsages::STORAGE,
                })
            }
        };
        let storage = |label: &str, data: &[f32]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(data),
                usage: wgpu::BufferUsages::STORAGE,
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
                    let mut bias = bias.clone();
                    if index == 0 {
                        bias.extend_from_slice(&tensors.readout_bias);
                    }
                    (
                        weight_buffer(
                            "Screen upscale weights",
                            &pack(weights, inputs, CHANNELS, 9),
                        ),
                        storage("Screen upscale bias", &bias),
                    )
                })
                .collect();
            let per_layer = 2 * CHANNELS;
            let readout: Vec<f32> = (0..layers)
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
            Weights {
                convs,
                readout: weight_buffer("Screen upscale readout", &readout),
            }
        };

        let align = device.limits().min_uniform_buffer_offset_alignment.max(64);
        let params_stride = (std::mem::size_of::<Params>() as u32).div_ceil(align) * align;

        Self {
            classify: pipeline(
                "classify",
                &[&layouts.classify_group0, &layouts.source_only_group1],
            ),
            first: pipeline(
                "first",
                &[&layouts.first_group0, &layouts.source_only_group1],
            ),
            body: pipeline("body", &[&layouts.body_group0]),
            last: pipeline(
                "last",
                &[&layouts.last_group0, &layouts.source_target_group1],
            ),
            layouts,
            params_stride,
            deep: weights(DEEP_WEIGHTS, DEEP_LAYERS),
            shallow: weights(SHALLOW_WEIGHTS, SHALLOW_LAYERS),
            stripes: None,
            max_stripe_texels: MAX_STRIPE_TEXELS,
            flat_range: FLAT_RANGE,
        }
    }

    fn build_network_bind_groups(
        device: &wgpu::Device,
        layouts: &Layouts,
        weights: &Weights,
        params: &wgpu::Buffer,
        features: &[wgpu::Buffer; 2],
        residual: &wgpu::Buffer,
        flat_tiles: &wgpu::Buffer,
    ) -> Vec<wgpu::BindGroup> {
        let params_binding = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: params,
            offset: 0,
            size: std::num::NonZeroU64::new(std::mem::size_of::<Params>() as u64),
        });
        let count = weights.convs.len();
        weights
            .convs
            .iter()
            .enumerate()
            .map(|(layer, (layer_weights, bias))| {
                let last = layer + 1 == count;
                let layout = if layer == 0 {
                    &layouts.first_group0
                } else if last {
                    &layouts.last_group0
                } else {
                    &layouts.body_group0
                };
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params_binding.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: layer_weights.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: bias.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: weights.readout.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: residual.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: flat_tiles.as_entire_binding(),
                    },
                ];
                if layer > 0 {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 3,
                        resource: features[(layer - 1) % 2].as_entire_binding(),
                    });
                }
                if !last {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 4,
                        resource: features[layer % 2].as_entire_binding(),
                    });
                }
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Screen upscale pass"),
                    layout,
                    entries: &entries,
                })
            })
            .collect()
    }

    fn ensure_stripes(&mut self, device: &wgpu::Device, width: u32, rows: u32, min_slots: usize) {
        let mut texels = u64::from(width) * u64::from(rows);
        let mut tiles = u64::from(width.div_ceil(TILE[0])) * u64::from(rows.div_ceil(TILE[1]));
        let mut slots = min_slots.max(1);
        if let Some(stripes) = &self.stripes {
            if stripes.texels >= texels && stripes.tiles >= tiles && stripes.params_slots >= slots {
                return;
            }
            texels = texels.max(stripes.texels);
            tiles = tiles.max(stripes.tiles);
            slots = slots.max(stripes.params_slots);
        }
        let buffer = |label: &str, bytes: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes.max(16),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let features = [
            buffer("Screen upscale features", texels * FEATURE_BYTES),
            buffer("Screen upscale features", texels * FEATURE_BYTES),
        ];
        let residual = buffer("Screen upscale residual", texels * RESIDUAL_BYTES);
        let flat_tiles = buffer("Screen upscale flat tiles", tiles * 4);
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Screen upscale params"),
            size: (slots as u64) * u64::from(self.params_stride),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let classify_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Screen upscale classify"),
            layout: &self.layouts.classify_group0,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &params,
                        offset: 0,
                        size: std::num::NonZeroU64::new(std::mem::size_of::<Params>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: flat_tiles.as_entire_binding(),
                },
            ],
        });
        let deep_bind_groups = Self::build_network_bind_groups(
            device,
            &self.layouts,
            &self.deep,
            &params,
            &features,
            &residual,
            &flat_tiles,
        );
        let shallow_bind_groups = Self::build_network_bind_groups(
            device,
            &self.layouts,
            &self.shallow,
            &params,
            &features,
            &residual,
            &flat_tiles,
        );
        self.stripes = Some(Stripes {
            texels,
            tiles,
            params_slots: slots,
            #[cfg(test)]
            features,
            params,
            classify_bind_group,
            deep_bind_groups,
            shallow_bind_groups,
        });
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
        let stripe_count = height.div_ceil(stripe_rows) as usize;
        let layer_count = if deep {
            self.deep.layers()
        } else {
            self.shallow.layers()
        };
        let reach = layer_count as i32;
        let slots_needed = stripe_count * layer_count;
        self.ensure_stripes(device, width, buffer_rows, slots_needed);
        let Some(stripes) = &self.stripes else {
            return;
        };

        let stride = self.params_stride as usize;
        let mut params_bytes = vec![0u8; slots_needed * stride];
        let mut stripe_tiles = Vec::with_capacity(stripe_count);
        let mut start = rect[1];
        let mut slot = 0usize;
        while start < rect[3] {
            let end = (start + stripe_rows).min(rect[3]);
            let buffer_start = start.saturating_sub(HALO).max(rect[1]);
            let buffer_end = (end + HALO).min(rect[3]);
            let rows = buffer_end - buffer_start;
            let tiles = [width.div_ceil(TILE[0]), rows.div_ceil(TILE[1])];
            stripe_tiles.push((tiles, slot));
            for layer in 0..layer_count {
                let p = Params {
                    size: [width, rows],
                    source_origin: [rect[0] as i32, buffer_start as i32],
                    source_max: [source_size[0] as i32 - 1, source_size[1] as i32 - 1],
                    write_rows: [start - buffer_start, end - buffer_start],
                    out_origin: [0, (buffer_start - rect[1]) as i32],
                    tiles,
                    flat_range: self.flat_range,
                    reach,
                    layer: layer as u32,
                    pad: 0,
                };
                let off = slot * stride;
                params_bytes[off..off + std::mem::size_of::<Params>()]
                    .copy_from_slice(bytemuck::bytes_of(&p));
                slot += 1;
            }
            start = end;
        }
        let params_staging = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Screen upscale params staging"),
            contents: &params_bytes,
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        encoder.copy_buffer_to_buffer(
            &params_staging,
            0,
            &stripes.params,
            0,
            params_bytes.len() as u64,
        );

        let source_textures = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Screen upscale source textures"),
            layout: &self.layouts.source_only_group1,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(source),
            }],
        });
        let finish_textures = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Screen upscale finish textures"),
            layout: &self.layouts.source_target_group1,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(target),
                },
            ],
        });

        let layer_bind_groups = if deep {
            &stripes.deep_bind_groups
        } else {
            &stripes.shallow_bind_groups
        };

        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Screen upscale network"),
            timestamp_writes: None,
        });
        for (tiles, base_slot) in stripe_tiles {
            let offset0 = (base_slot as u32) * self.params_stride;
            pass.set_pipeline(&self.classify);
            pass.set_bind_group(0, &stripes.classify_bind_group, &[offset0]);
            pass.set_bind_group(1, &source_textures, &[]);
            pass.dispatch_workgroups(tiles[0], tiles[1], 1);

            for (layer, bind) in layer_bind_groups.iter().enumerate() {
                let offset = ((base_slot + layer) as u32) * self.params_stride;
                let last = layer + 1 == layer_count;
                let pipeline = if layer == 0 {
                    &self.first
                } else if last {
                    &self.last
                } else {
                    &self.body
                };
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind, &[offset]);
                if layer == 0 {
                    pass.set_bind_group(1, &source_textures, &[]);
                } else if last {
                    pass.set_bind_group(1, &finish_textures, &[]);
                }
                pass.dispatch_workgroups(tiles[0], tiles[1], 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upscale(
        stripe_texels: u64,
        flat_range: f32,
        pixels: &[u8],
        size: [u32; 2],
        deep: bool,
        allow_f16: bool,
    ) -> Option<Vec<u8>> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: crate::force_software_wgpu_adapter(),
            ..Default::default()
        }))
        .ok()?;
        let required_features = if allow_f16 {
            adapter.features() & wgpu::Features::SHADER_F16
        } else {
            wgpu::Features::empty()
        };
        if allow_f16 && !required_features.contains(wgpu::Features::SHADER_F16) {
            eprintln!("adapter lacks SHADER_F16; allow_f16=true falls back to f32");
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features,
            ..Default::default()
        }))
        .ok()?;
        let extent = |width, height| wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let source = device.create_texture_with_data(
            &queue,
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
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent(size[0] * 2, size[1] * 2),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row_bytes = size[0] * 2 * 4;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row_bytes * size[1] * 2),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut net = ScreenUpscaleNet::new(&device);
        net.max_stripe_texels = stripe_texels;
        net.flat_range = flat_range;
        let mut encoder = device.create_command_encoder(&Default::default());
        net.encode(
            &device,
            &mut encoder,
            (&source.create_view(&Default::default()), size),
            [0, 0, size[0], size[1]],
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
            extent(size[0] * 2, size[1] * 2),
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::Wait).ok()?;
        let data = slice.get_mapped_range().to_vec();
        Some(data)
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

    fn noisy_pattern(size: [u32; 2]) -> Vec<u8> {
        let mut state = 0x9e37_79b9u32;
        (0..size[0] * size[1])
            .flat_map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                [
                    (state & 0xff) as u8,
                    ((state >> 8) & 0xff) as u8,
                    ((state >> 16) & 0xff) as u8,
                    255,
                ]
            })
            .collect()
    }

    #[test]
    fn gpu_matches_both_networks() {
        let size = [64u32, 24];
        for (pixels, max_diff) in [
            (pattern(size), 1.0 / 255.0 + 1e-4),
            (noisy_pattern(size), 1.5 / 255.0 + 1e-4),
        ] {
            for allow_f16 in [false, true] {
                for (deep, bytes, layers) in [
                    (true, DEEP_WEIGHTS, DEEP_LAYERS),
                    (false, SHALLOW_WEIGHTS, SHALLOW_LAYERS),
                ] {
                    gpu_matches(&pixels, size, deep, bytes, layers, allow_f16, max_diff);
                }
            }
        }
    }

    fn gpu_matches(
        pixels: &[u8],
        size: [u32; 2],
        deep: bool,
        bytes: &[u8],
        layers: usize,
        allow_f16: bool,
        max_diff: f32,
    ) {
        let Some(gpu) = upscale(u64::MAX, -1.0, pixels, size, deep, allow_f16) else {
            eprintln!("skipping screen upscale GPU test: no wgpu adapter available");
            return;
        };
        let expected = cpu_network(pixels, size, bytes, layers);
        let mut worst = 0.0f32;
        let mut u8_worst = 0u8;
        for (g, e) in gpu.chunks(4).zip(expected.chunks(3)) {
            for c in 0..3 {
                worst = worst.max((g[c] as f32 / 255.0 - e[c]).abs());
                let eu = (e[c].clamp(0.0, 1.0) * 255.0).round() as u8;
                u8_worst = u8_worst.max(g[c].abs_diff(eu));
            }
        }
        assert!(
            u8_worst <= 1 && worst <= max_diff,
            "allow_f16={allow_f16} deep={deep} worst difference {worst} u8_worst {u8_worst}"
        );
    }

    #[test]
    fn multiple_encodes_share_one_encoder_across_depths() {
        let instance = crate::create_wgpu_instance_sync();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: crate::force_software_wgpu_adapter(),
                ..Default::default()
            }))
        else {
            eprintln!("skipping multi-encode screen upscale test: no wgpu adapter available");
            return;
        };
        let size = [64u32, 24];
        let pixels = pattern(size);
        let extent = |w, h| wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        for allow_f16 in [false, true] {
            let required_features = if allow_f16 {
                adapter.features() & wgpu::Features::SHADER_F16
            } else {
                wgpu::Features::empty()
            };
            if allow_f16 && !required_features.contains(wgpu::Features::SHADER_F16) {
                eprintln!("adapter lacks SHADER_F16; allow_f16=true falls back to f32");
            }
            let Ok((device, queue)) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    required_features,
                    ..Default::default()
                }))
            else {
                return;
            };
            let source = device.create_texture_with_data(
                &queue,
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
                &pixels,
            );
            let make_target = || {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: extent(size[0] * 2, size[1] * 2),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                })
            };
            let target_deep = make_target();
            let target_shallow = make_target();
            let row_bytes = size[0] * 2 * 4;
            let buf_bytes = u64::from(row_bytes * size[1] * 2);
            let make_readback = || {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: buf_bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                })
            };
            let rb_deep = make_readback();
            let rb_shallow = make_readback();
            let src_view = source.create_view(&Default::default());
            let mut net = ScreenUpscaleNet::new(&device);
            let mut encoder = device.create_command_encoder(&Default::default());
            net.encode(
                &device,
                &mut encoder,
                (&src_view, size),
                [0, 0, size[0], size[1]],
                &target_deep.create_view(&Default::default()),
                true,
            );
            net.encode(
                &device,
                &mut encoder,
                (&src_view, size),
                [0, 0, size[0], size[1]],
                &target_shallow.create_view(&Default::default()),
                false,
            );
            for (tex, rb) in [(&target_deep, &rb_deep), (&target_shallow, &rb_shallow)] {
                encoder.copy_texture_to_buffer(
                    tex.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: rb,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row_bytes),
                            rows_per_image: None,
                        },
                    },
                    extent(size[0] * 2, size[1] * 2),
                );
            }
            queue.submit([encoder.finish()]);
            rb_deep.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            rb_shallow.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::PollType::Wait).expect("poll");
            let got_deep = rb_deep.slice(..).get_mapped_range().to_vec();
            let got_shallow = rb_shallow.slice(..).get_mapped_range().to_vec();
            let exp_deep =
                upscale(u64::MAX, FLAT_RANGE, &pixels, size, true, allow_f16).expect("single deep");
            let exp_shallow = upscale(u64::MAX, FLAT_RANGE, &pixels, size, false, allow_f16)
                .expect("single shallow");
            assert_eq!(got_deep, exp_deep, "allow_f16={allow_f16} deep mismatch");
            assert_eq!(
                got_shallow, exp_shallow,
                "allow_f16={allow_f16} shallow mismatch"
            );
        }
    }

    #[test]
    fn stripe_buffers_stay_within_budget_across_shapes() {
        let instance = crate::create_wgpu_instance_sync();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: crate::force_software_wgpu_adapter(),
                ..Default::default()
            }))
        else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let mut net = ScreenUpscaleNet::new(&device);
        for (width, height) in [(512u32, 1800u32), (3000, 512), (512, 1800)] {
            let rows = buffer_rows(width, height, MAX_STRIPE_TEXELS);
            net.ensure_stripes(&device, width, rows, 1);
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
        for allow_f16 in [false, true] {
            let Some(whole) = upscale(u64::MAX, FLAT_RANGE, &pixels, size, true, allow_f16) else {
                eprintln!("skipping screen upscale seam test: no wgpu adapter available");
                return;
            };
            let striped =
                upscale(1, FLAT_RANGE, &pixels, size, true, allow_f16).expect("second render");
            assert_eq!(whole.len(), (size[0] * size[1] * 16) as usize);
            assert_eq!(whole, striped, "allow_f16={allow_f16}");
        }
    }

    #[test]
    fn flat_tiles_keep_the_flat_colour() {
        let size = [64u32, 32];
        let pixels = pattern(size);
        for allow_f16 in [false, true] {
            let Some(out) = upscale(u64::MAX, FLAT_RANGE, &pixels, size, false, allow_f16) else {
                eprintln!("skipping screen upscale flat-tile test: no wgpu adapter available");
                return;
            };
            for y in 0..size[1] * 2 {
                for x in 0..8 {
                    let i = ((y * size[0] * 2 + x) * 4) as usize;
                    assert_eq!(
                        &out[i..i + 3],
                        &[40, 44, 52],
                        "allow_f16={allow_f16} texel {x},{y}"
                    );
                }
            }
        }
    }

    #[test]
    fn f32_to_f16_rounding_and_weights() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(-0.0), 0x8000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
        assert_eq!(f32_to_f16_bits(65520.0), 0x7c00);
        assert_eq!(f32_to_f16_bits(-70000.0), 0xfc00);
        assert_eq!(f32_to_f16_bits(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16_bits(f32::NEG_INFINITY), 0xfc00);
        assert_ne!(f32_to_f16_bits(f32::NAN) & 0x03ff, 0);
        assert_eq!(f32_to_f16_bits(2.0f32.powi(-25)), 0x0000);
        assert_eq!(f32_to_f16_bits(2.0f32.powi(-25).next_up()), 0x0001);
        assert_eq!(f32_to_f16_bits(2.0f32.powi(-24)), 0x0001);
        assert_eq!(f32_to_f16_bits(2.0f32.powi(-14) - 2.0f32.powi(-25)), 0x0400);
        assert_eq!(f32_to_f16_bits(1.0 + 2.0f32.powi(-11)), 0x3c00);
        assert_eq!(f32_to_f16_bits(1.0 + 3.0 * 2.0f32.powi(-11)), 0x3c02);

        for bytes in [DEEP_WEIGHTS, SHALLOW_WEIGHTS] {
            for w in decode_weights(bytes) {
                let h = f32_to_f16_bits(w);
                assert_ne!(h & 0x7c00, 0x7c00, "weight {w} overflowed f16");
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
