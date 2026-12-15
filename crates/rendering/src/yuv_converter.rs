use crate::cpu_yuv::{self, YuvMatrix};

#[cfg(target_os = "macos")]
use crate::iosurface_texture::{
    IOSurfaceTextureCache, IOSurfaceTextureError, import_metal_texture_to_wgpu,
};

#[cfg(target_os = "macos")]
use cidre::cv;

#[cfg(target_os = "windows")]
use crate::d3d_texture::{D3D11WgpuInterop, D3DTextureError};

#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};

#[derive(Debug, thiserror::Error)]
pub enum YuvConversionError {
    #[cfg(target_os = "linux")]
    #[error("GPU interop: {0}")]
    GpuInterop(String),
    #[error("{plane} plane size mismatch: expected {expected}, got {actual}")]
    PlaneSizeMismatch {
        plane: &'static str,
        expected: usize,
        actual: usize,
    },
    #[error("{plane} plane stride too small: expected at least {expected}, got {actual}")]
    PlaneStrideTooSmall {
        plane: &'static str,
        expected: u32,
        actual: u32,
    },
    #[error("{dimension} dimension ({value}) exceeds maximum allowed ({max})")]
    DimensionExceedsLimit {
        dimension: &'static str,
        value: u32,
        max: u32,
    },
    #[cfg(target_os = "macos")]
    #[error("IOSurface error: {0}")]
    IOSurfaceError(#[from] IOSurfaceTextureError),
    #[cfg(target_os = "windows")]
    #[error("D3D texture error: {0}")]
    D3DTextureError(#[from] D3DTextureError),
    #[cfg(target_os = "windows")]
    #[error("D3D11 error: {0}")]
    D3D11Error(String),
}

fn upload_plane_with_stride(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    plane_name: &'static str,
) -> Result<(), YuvConversionError> {
    if stride < width {
        return Err(YuvConversionError::PlaneStrideTooSmall {
            plane: plane_name,
            expected: width,
            actual: stride,
        });
    }

    let expected_data_size = (stride * height) as usize;
    if data.len() < expected_data_size {
        return Err(YuvConversionError::PlaneSizeMismatch {
            plane: plane_name,
            expected: expected_data_size,
            actual: data.len(),
        });
    }

    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    Ok(())
}

const MAX_TEXTURE_WIDTH: u32 = 7680;
const MAX_TEXTURE_HEIGHT: u32 = 4320;

// On macOS, IOSurface frames convert straight into the layer textures, so the
// converter's own textures start minimal and only grow for a fallback path.
#[cfg(target_os = "macos")]
const INITIAL_TEXTURE_WIDTH: u32 = TEXTURE_SIZE_PADDING;
#[cfg(target_os = "macos")]
const INITIAL_TEXTURE_HEIGHT: u32 = TEXTURE_SIZE_PADDING;
#[cfg(not(target_os = "macos"))]
const INITIAL_TEXTURE_WIDTH: u32 = 1920;
#[cfg(not(target_os = "macos"))]
const INITIAL_TEXTURE_HEIGHT: u32 = 1080;

const TEXTURE_SIZE_PADDING: u32 = 64;

// The 2x2 block kernel was only measured as a win on Linux; Apple GPUs were slower and Windows is untested.
#[cfg(target_os = "linux")]
const YUV420P_ENTRY_POINT: &str = "main_block";
#[cfg(target_os = "linux")]
const YUV420P_PIXELS_PER_WORKGROUP: u32 = 16;
#[cfg(not(target_os = "linux"))]
const YUV420P_ENTRY_POINT: &str = "main";
#[cfg(not(target_os = "linux"))]
const YUV420P_PIXELS_PER_WORKGROUP: u32 = 8;

#[cfg(target_os = "linux")]
const NV12_ENTRY_POINT: &str = "main_block";
#[cfg(target_os = "linux")]
const NV12_PIXELS_PER_WORKGROUP: u32 = 16;
#[cfg(not(target_os = "linux"))]
const NV12_ENTRY_POINT: &str = "main";
#[cfg(not(target_os = "linux"))]
const NV12_PIXELS_PER_WORKGROUP: u32 = 8;

fn align_dimension(dim: u32) -> u32 {
    dim.div_ceil(TEXTURE_SIZE_PADDING) * TEXTURE_SIZE_PADDING
}

fn validate_dimensions(
    width: u32,
    height: u32,
    gpu_max_texture_size: u32,
) -> Result<(u32, u32, bool), YuvConversionError> {
    let effective_max_width = MAX_TEXTURE_WIDTH.min(gpu_max_texture_size);
    let effective_max_height = MAX_TEXTURE_HEIGHT.min(gpu_max_texture_size);

    if width <= effective_max_width && height <= effective_max_height {
        return Ok((width, height, false));
    }

    let scale_x = effective_max_width as f32 / width as f32;
    let scale_y = effective_max_height as f32 / height as f32;
    let scale = scale_x.min(scale_y).min(1.0);

    if scale < 0.1 {
        return Err(YuvConversionError::DimensionExceedsLimit {
            dimension: "resolution",
            value: width.max(height),
            max: effective_max_width.max(effective_max_height),
        });
    }

    let new_width = ((width as f32 * scale) as u32).max(2) & !1;
    let new_height = ((height as f32 * scale) as u32).max(2) & !1;

    Ok((new_width, new_height, true))
}

struct BindGroupCache {
    nv12_bind_groups: [Option<wgpu::BindGroup>; 2],
    yuv420p_bind_groups: [Option<wgpu::BindGroup>; 2],
    external_nv12_bind_groups: [Option<wgpu::BindGroup>; 2],
    external_yuv420p_bind_groups: [Option<wgpu::BindGroup>; 2],
    cached_width: u32,
    cached_height: u32,
}

impl BindGroupCache {
    fn new() -> Self {
        Self {
            nv12_bind_groups: [None, None],
            yuv420p_bind_groups: [None, None],
            external_nv12_bind_groups: [None, None],
            external_yuv420p_bind_groups: [None, None],
            cached_width: 0,
            cached_height: 0,
        }
    }

    fn invalidate(&mut self) {
        self.nv12_bind_groups = [None, None];
        self.yuv420p_bind_groups = [None, None];
        self.external_nv12_bind_groups = [None, None];
        self.external_yuv420p_bind_groups = [None, None];
        self.cached_width = 0;
        self.cached_height = 0;
    }

    fn invalidate_external(&mut self, slot: usize) {
        if slot < self.external_nv12_bind_groups.len() {
            self.external_nv12_bind_groups[slot] = None;
            self.external_yuv420p_bind_groups[slot] = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_create_external_nv12(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        uv_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
        output_index: usize,
        width: u32,
        height: u32,
    ) -> &wgpu::BindGroup {
        if self.cached_width != width || self.cached_height != height {
            self.invalidate();
            self.cached_width = width;
            self.cached_height = height;
        }

        if self.external_nv12_bind_groups[output_index].is_none() {
            self.external_nv12_bind_groups[output_index] =
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("NV12 Converter External Bind Group (Cached)"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(y_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(uv_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(output_view),
                        },
                    ],
                }));
        }

        self.external_nv12_bind_groups[output_index]
            .as_ref()
            .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_create_external_yuv420p(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        u_view: &wgpu::TextureView,
        v_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
        output_index: usize,
        width: u32,
        height: u32,
    ) -> &wgpu::BindGroup {
        if self.cached_width != width || self.cached_height != height {
            self.invalidate();
            self.cached_width = width;
            self.cached_height = height;
        }

        if self.external_yuv420p_bind_groups[output_index].is_none() {
            self.external_yuv420p_bind_groups[output_index] =
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("YUV420P Converter External Bind Group (Cached)"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(y_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(u_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(v_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(output_view),
                        },
                    ],
                }));
        }

        self.external_yuv420p_bind_groups[output_index]
            .as_ref()
            .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_create_nv12(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        uv_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
        output_index: usize,
        width: u32,
        height: u32,
    ) -> &wgpu::BindGroup {
        if self.cached_width != width || self.cached_height != height {
            self.invalidate();
            self.cached_width = width;
            self.cached_height = height;
        }

        if self.nv12_bind_groups[output_index].is_none() {
            self.nv12_bind_groups[output_index] =
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("NV12 Converter Bind Group (Cached)"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(y_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(uv_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(output_view),
                        },
                    ],
                }));
        }

        self.nv12_bind_groups[output_index].as_ref().unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_create_yuv420p(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        u_view: &wgpu::TextureView,
        v_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
        output_index: usize,
        width: u32,
        height: u32,
    ) -> &wgpu::BindGroup {
        if self.cached_width != width || self.cached_height != height {
            self.invalidate();
            self.cached_width = width;
            self.cached_height = height;
        }

        if self.yuv420p_bind_groups[output_index].is_none() {
            self.yuv420p_bind_groups[output_index] =
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("YUV420P Converter Bind Group (Cached)"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(y_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(u_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(v_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(output_view),
                        },
                    ],
                }));
        }

        self.yuv420p_bind_groups[output_index].as_ref().unwrap()
    }
}

use std::sync::Arc;

/// One compute pipeline per source matrix, compiled on first use, so a
/// project only ever builds the variants its sources need.
struct MatrixPipelines {
    device: wgpu::Device,
    label: &'static str,
    layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    entry_point: &'static str,
    bt601: std::sync::OnceLock<wgpu::ComputePipeline>,
    bt709: std::sync::OnceLock<wgpu::ComputePipeline>,
}

impl MatrixPipelines {
    fn new(
        device: &wgpu::Device,
        label: &'static str,
        layout: wgpu::PipelineLayout,
        module: wgpu::ShaderModule,
        entry_point: &'static str,
    ) -> Self {
        Self {
            device: device.clone(),
            label,
            layout,
            module,
            entry_point,
            bt601: std::sync::OnceLock::new(),
            bt709: std::sync::OnceLock::new(),
        }
    }

    fn get(&self, matrix: YuvMatrix) -> &wgpu::ComputePipeline {
        let cell = match matrix {
            YuvMatrix::Bt601 => &self.bt601,
            YuvMatrix::Bt709 => &self.bt709,
        };
        cell.get_or_init(|| {
            let constants = matrix.shader_constants();
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(self.label),
                    layout: Some(&self.layout),
                    module: &self.module,
                    entry_point: Some(self.entry_point),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    cache: None,
                })
        })
    }
}

pub struct YuvConverterPipelines {
    nv12: MatrixPipelines,
    yuv420p: MatrixPipelines,
    pub nv12_bind_group_layout: wgpu::BindGroupLayout,
    pub yuv420p_bind_group_layout: wgpu::BindGroupLayout,
}

impl YuvConverterPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        tracing::info!("Creating shared YUV converter pipelines (shader compilation)");

        let nv12_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("NV12 to RGBA Converter"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "shaders/nv12_to_rgba.wgsl"
            ))),
        });

        let yuv420p_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("YUV420P to RGBA Converter"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "shaders/yuv420p_to_rgba.wgsl"
            ))),
        });

        let nv12_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("NV12 Converter Bind Group Layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            });

        let yuv420p_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("YUV420P Converter Bind Group Layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            });

        let nv12_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("NV12 Converter Pipeline Layout"),
            bind_group_layouts: &[&nv12_bind_group_layout],
            push_constant_ranges: &[],
        });

        let yuv420p_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("YUV420P Converter Pipeline Layout"),
                bind_group_layouts: &[&yuv420p_bind_group_layout],
                push_constant_ranges: &[],
            });

        let nv12 = MatrixPipelines::new(
            device,
            "NV12 Converter Pipeline",
            nv12_pipeline_layout,
            nv12_shader,
            NV12_ENTRY_POINT,
        );
        let yuv420p = MatrixPipelines::new(
            device,
            "YUV420P Converter Pipeline",
            yuv420p_pipeline_layout,
            yuv420p_shader,
            YUV420P_ENTRY_POINT,
        );
        tracing::info!("Shared YUV converter pipelines created successfully");

        Self {
            nv12,
            yuv420p,
            nv12_bind_group_layout,
            yuv420p_bind_group_layout,
        }
    }
}

/// Conversions whose GPU work can still be pending when a new one starts. The
/// renderer waits for the previous frame only after submitting the next one,
/// and a transition frame converts twice (outgoing, then incoming), so up to
/// three earlier sources may still be sampled.
#[cfg(target_os = "macos")]
const RETAINED_IOSURFACE_SOURCES: usize = 4;

#[cfg(target_os = "macos")]
#[must_use]
pub struct RetainedImageBuf {
    _image_buf: cidre::arc::R<cv::ImageBuf>,
}

#[cfg(target_os = "macos")]
impl RetainedImageBuf {
    fn new(image_buf: &cv::ImageBuf) -> Self {
        Self {
            _image_buf: image_buf.retained(),
        }
    }

    /// Stores `source` in `slot`. The work that sampled the buffer it replaces
    /// has already been submitted, so that buffer is released once the queue
    /// has finished it.
    pub(crate) fn replace(queue: &wgpu::Queue, slot: &mut Option<Self>, source: Option<Self>) {
        if let Some(previous) = std::mem::replace(slot, source) {
            queue.on_submitted_work_done(move || drop(previous));
        }
    }
}

// SAFETY: the buffer is only retained and released, never read, and
// CoreVideo reference counting is thread-safe.
#[cfg(target_os = "macos")]
unsafe impl Send for RetainedImageBuf {}
#[cfg(target_os = "macos")]
unsafe impl Sync for RetainedImageBuf {}

/// A decoder recycles a fixed set of IOSurfaces (about 40 per screen reader
/// and 100 per camera reader), and importing one as new Metal textures for
/// every frame made each command buffer submission map new GPU resources.
/// Each native reader owns one of these and its frames only point at it, so
/// an import keeps its IOSurface alive exactly as long as that reader: frames
/// that outlive a reset (holds, the first frame) fall back to a one-off
/// import rather than pinning the old reader's whole set.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct IOSurfaceImports {
    inner: std::sync::Mutex<IOSurfaceImportsInner>,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct IOSurfaceImportsInner {
    entries: Vec<IOSurfaceImport>,
    uses: u64,
}

#[cfg(target_os = "macos")]
const IOSURFACE_IMPORT_CAPACITY: usize = 128;
#[cfg(target_os = "macos")]
const IOSURFACE_IMPORT_BIND_GROUPS: usize = 4;

#[cfg(target_os = "macos")]
struct IOSurfaceImport {
    surface: cidre::arc::R<cidre::io::Surf>,
    // wgpu IDs can repeat across instances after device loss. The weak
    // reference keeps the pipeline allocation's address unique across resets.
    pipelines: std::sync::Weak<YuvConverterPipelines>,
    width: u32,
    height: u32,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    bind_groups: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    last_used: u64,
}

// SAFETY: IOSurface reference counting is thread-safe and the surface is only
// retained, never read, through this handle; all access is behind the mutex.
#[cfg(target_os = "macos")]
unsafe impl Send for IOSurfaceImports {}
#[cfg(target_os = "macos")]
unsafe impl Sync for IOSurfaceImports {}

#[cfg(target_os = "macos")]
impl IOSurfaceImports {
    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .len()
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_group(
        &self,
        device: &wgpu::Device,
        cache: &IOSurfaceTextureCache,
        pipelines: &Arc<YuvConverterPipelines>,
        io_surface: &cidre::io::Surf,
        width: u32,
        height: u32,
        output_view: &wgpu::TextureView,
    ) -> Result<wgpu::BindGroup, YuvConversionError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.uses += 1;
        let now = inner.uses;
        let index = match inner.entries.iter().position(|entry| {
            std::ptr::eq(entry.surface.as_ref(), io_surface)
                && entry.width == width
                && entry.height == height
                && std::ptr::eq(entry.pipelines.as_ptr(), Arc::as_ptr(pipelines))
        }) {
            Some(index) => index,
            None => {
                let (y_view, uv_view) =
                    import_nv12_planes(device, cache, io_surface, width, height)?;
                inner
                    .entries
                    .retain(|entry| entry.pipelines.strong_count() > 0);
                if inner.entries.len() >= IOSURFACE_IMPORT_CAPACITY
                    && let Some(oldest) = inner
                        .entries
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, entry)| entry.last_used)
                        .map(|(index, _)| index)
                {
                    inner.entries.swap_remove(oldest);
                }
                inner.entries.push(IOSurfaceImport {
                    surface: io_surface.retained(),
                    pipelines: Arc::downgrade(pipelines),
                    width,
                    height,
                    y_view,
                    uv_view,
                    bind_groups: Vec::new(),
                    last_used: now,
                });
                inner.entries.len() - 1
            }
        };
        let entry = &mut inner.entries[index];
        entry.last_used = now;
        if let Some((_, bind_group)) = entry
            .bind_groups
            .iter()
            .find(|(view, _)| view == output_view)
        {
            return Ok(bind_group.clone());
        }
        let bind_group = nv12_iosurface_bind_group(
            device,
            &pipelines.nv12_bind_group_layout,
            &entry.y_view,
            &entry.uv_view,
            output_view,
        );
        if entry.bind_groups.len() >= IOSURFACE_IMPORT_BIND_GROUPS {
            entry.bind_groups.remove(0);
        }
        entry
            .bind_groups
            .push((output_view.clone(), bind_group.clone()));
        Ok(bind_group)
    }
}

#[cfg(target_os = "macos")]
fn import_nv12_planes(
    device: &wgpu::Device,
    cache: &IOSurfaceTextureCache,
    io_surface: &cidre::io::Surf,
    width: u32,
    height: u32,
) -> Result<(wgpu::TextureView, wgpu::TextureView), YuvConversionError> {
    let y_metal_texture = cache.create_y_texture(io_surface, width, height)?;
    let uv_metal_texture = cache.create_uv_texture(io_surface, width, height)?;

    let y_wgpu_texture = import_metal_texture_to_wgpu(
        device,
        &y_metal_texture,
        wgpu::TextureFormat::R8Unorm,
        width,
        height,
        Some("IOSurface Y Plane"),
    )?;

    let uv_wgpu_texture = import_metal_texture_to_wgpu(
        device,
        &uv_metal_texture,
        wgpu::TextureFormat::Rg8Unorm,
        width / 2,
        height / 2,
        Some("IOSurface UV Plane"),
    )?;

    Ok((
        y_wgpu_texture.create_view(&Default::default()),
        uv_wgpu_texture.create_view(&Default::default()),
    ))
}

#[cfg(target_os = "macos")]
fn nv12_iosurface_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    y_view: &wgpu::TextureView,
    uv_view: &wgpu::TextureView,
    output_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("NV12 IOSurface Converter Bind Group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(y_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(uv_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(output_view),
            },
        ],
    })
}

pub struct YuvToRgbaConverter {
    pipelines: Arc<YuvConverterPipelines>,
    matrix: YuvMatrix,
    cpu_rgba_scratch: Vec<u8>,
    y_texture: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_texture: wgpu::Texture,
    uv_view: wgpu::TextureView,
    u_texture: wgpu::Texture,
    u_view: wgpu::TextureView,
    v_texture: wgpu::Texture,
    v_view: wgpu::TextureView,
    output_textures: [wgpu::Texture; 2],
    output_views: [wgpu::TextureView; 2],
    current_output: usize,
    allocated_width: u32,
    allocated_height: u32,
    gpu_max_texture_size: u32,
    bind_group_cache: BindGroupCache,
    #[cfg(target_os = "macos")]
    iosurface_cache: Option<IOSurfaceTextureCache>,
    #[cfg(target_os = "macos")]
    iosurface_sources: [Option<RetainedImageBuf>; RETAINED_IOSURFACE_SOURCES],
    #[cfg(target_os = "macos")]
    next_iosurface_source: usize,
    #[cfg(target_os = "windows")]
    d3d11_staging_texture: Option<ID3D11Texture2D>,
    #[cfg(target_os = "windows")]
    d3d11_staging_width: u32,
    #[cfg(target_os = "windows")]
    d3d11_staging_height: u32,
    #[cfg(target_os = "windows")]
    zero_copy_failed: bool,
    #[cfg(target_os = "windows")]
    d3d11_interop: D3D11WgpuInterop,
    #[cfg(target_os = "linux")]
    cuda_staging: Option<crate::linux_gpu::SharedRing>,
}

impl YuvToRgbaConverter {
    /// The matrix of the frames converted next (see [`YuvMatrix`]).
    pub fn set_matrix(&mut self, matrix: YuvMatrix) {
        self.matrix = matrix;
    }

    pub fn new(device: &wgpu::Device) -> Self {
        let pipelines = Arc::new(YuvConverterPipelines::new(device));
        Self::new_with_shared_pipelines(device, pipelines)
    }

    pub fn new_with_shared_pipelines(
        device: &wgpu::Device,
        pipelines: Arc<YuvConverterPipelines>,
    ) -> Self {
        let gpu_max_texture_size = device.limits().max_texture_dimension_2d;

        tracing::info!(
            gpu_max_texture_size = gpu_max_texture_size,
            "Initializing YUV converter textures (using shared pipelines)"
        );

        let initial_width = INITIAL_TEXTURE_WIDTH;
        let initial_height = INITIAL_TEXTURE_HEIGHT;

        let (y_texture, y_view) = Self::create_y_texture(device, initial_width, initial_height);
        let (uv_texture, uv_view) = Self::create_uv_texture(device, initial_width, initial_height);
        let (u_texture, u_view) = Self::create_u_texture(device, initial_width, initial_height);
        let (v_texture, v_view) = Self::create_v_texture(device, initial_width, initial_height);
        let (output_textures, output_views) =
            Self::create_output_textures(device, initial_width, initial_height);

        Self {
            matrix: YuvMatrix::default(),
            cpu_rgba_scratch: Vec::new(),
            pipelines,
            y_texture,
            y_view,
            uv_texture,
            uv_view,
            u_texture,
            u_view,
            v_texture,
            v_view,
            output_textures,
            output_views,
            current_output: 0,
            allocated_width: initial_width,
            allocated_height: initial_height,
            gpu_max_texture_size,
            bind_group_cache: BindGroupCache::new(),
            #[cfg(target_os = "macos")]
            iosurface_cache: IOSurfaceTextureCache::new(),
            #[cfg(target_os = "macos")]
            iosurface_sources: Default::default(),
            #[cfg(target_os = "macos")]
            next_iosurface_source: 0,
            #[cfg(target_os = "windows")]
            d3d11_staging_texture: None,
            #[cfg(target_os = "windows")]
            d3d11_staging_width: 0,
            #[cfg(target_os = "windows")]
            d3d11_staging_height: 0,
            #[cfg(target_os = "windows")]
            zero_copy_failed: false,
            #[cfg(target_os = "windows")]
            d3d11_interop: D3D11WgpuInterop::new(),
            #[cfg(target_os = "linux")]
            cuda_staging: None,
        }
    }

    /// NV12 straight from NVDEC: device-to-device into a Vulkan-shared
    /// staging buffer, then GPU copies into the plane textures. Nothing
    /// touches system memory.
    #[cfg(target_os = "linux")]
    pub fn convert_nv12_cuda(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &crate::linux_gpu::CudaNv12Frame,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        // There is no CPU copy of a CUDA frame to fall back to, so a failed
        // conversion leaves the previous texture on screen; count it so the
        // caller can reject the render instead of encoding stale frames.
        self.convert_nv12_cuda_into_textures(device, queue, frame)
            .inspect_err(|_| crate::linux_gpu::note_interop_failure())
    }

    #[cfg(target_os = "linux")]
    fn convert_nv12_cuda_into_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &crate::linux_gpu::CudaNv12Frame,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let width = frame.width;
        let height = frame.height;
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        let pitch = u64::from(width.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
        let needed = pitch * u64::from(height) * 3 / 2;
        if self
            .cuda_staging
            .as_ref()
            .is_none_or(|ring| ring.size() < needed)
        {
            self.cuda_staging = Some(
                crate::linux_gpu::SharedRing::new(device, 3, needed, "NV12 CUDA Staging")
                    .map_err(YuvConversionError::GpuInterop)?,
            );
        }
        let ring = self.cuda_staging.as_mut().expect("staging ring");
        let slot = ring.acquire(device).ok_or_else(|| {
            YuvConversionError::GpuInterop("no free CUDA staging slot".to_string())
        })?;
        let base = slot.shared.cuda_ptr;
        let y_rows = height as usize;
        let copied = crate::linux_gpu::copy_plane(
            frame.y,
            frame.y_pitch,
            base,
            pitch as usize,
            width as usize,
            y_rows,
        )
        .and_then(|_| {
            crate::linux_gpu::copy_plane(
                frame.uv,
                frame.uv_pitch,
                base + pitch * u64::from(height),
                pitch as usize,
                width as usize,
                y_rows / 2,
            )
        })
        .and_then(|_| crate::linux_gpu::synchronize());
        if let Err(error) = copied {
            slot.release();
            return Err(YuvConversionError::GpuInterop(error));
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("NV12 CUDA Conversion Encoder"),
        });
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &slot.shared.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch as u32),
                    rows_per_image: Some(height),
                },
            },
            self.y_texture.as_image_copy(),
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &slot.shared.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: pitch * u64::from(height),
                    bytes_per_row: Some(pitch as u32),
                    rows_per_image: Some(height / 2),
                },
            },
            self.uv_texture.as_image_copy(),
            wgpu::Extent3d {
                width: width / 2,
                height: height / 2,
                depth_or_array_layers: 1,
            },
        );

        let output_index = self.current_output;
        let bind_group = self.bind_group_cache.get_or_create_nv12(
            device,
            &self.pipelines.nv12_bind_group_layout,
            &self.y_view,
            &self.uv_view,
            &self.output_views[output_index],
            output_index,
            self.allocated_width,
            self.allocated_height,
        );
        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 CUDA Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                height.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                1,
            );
        }
        queue.submit(std::iter::once(encoder.finish()));
        let released = std::sync::Arc::clone(&slot);
        queue.on_submitted_work_done(move || released.release());

        Ok(self.current_output_view())
    }

    fn create_y_texture(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Y Plane Texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        (texture, view)
    }

    fn create_uv_texture(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("UV Plane Texture"),
            size: wgpu::Extent3d {
                width: width / 2,
                height: height / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        (texture, view)
    }

    fn create_u_texture(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("U Plane Texture"),
            size: wgpu::Extent3d {
                width: width / 2,
                height: height / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        (texture, view)
    }

    fn create_v_texture(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("V Plane Texture"),
            size: wgpu::Extent3d {
                width: width / 2,
                height: height / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        (texture, view)
    }

    fn create_output_textures(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> ([wgpu::Texture; 2], [wgpu::TextureView; 2]) {
        let create_one = |label: &str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };

        let texture_0 = create_one("RGBA Output Texture 0");
        let texture_1 = create_one("RGBA Output Texture 1");
        let view_0 = texture_0.create_view(&Default::default());
        let view_1 = texture_1.create_view(&Default::default());

        ([texture_0, texture_1], [view_0, view_1])
    }

    fn ensure_texture_size(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let required_width = align_dimension(width);
        let required_height = align_dimension(height);

        if required_width <= self.allocated_width && required_height <= self.allocated_height {
            return;
        }

        let new_width = required_width.max(self.allocated_width);
        let new_height = required_height.max(self.allocated_height);

        tracing::info!(
            old_width = self.allocated_width,
            old_height = self.allocated_height,
            new_width = new_width,
            new_height = new_height,
            "Reallocating YUV converter textures for larger video"
        );

        let (y_texture, y_view) = Self::create_y_texture(device, new_width, new_height);
        let (uv_texture, uv_view) = Self::create_uv_texture(device, new_width, new_height);
        let (u_texture, u_view) = Self::create_u_texture(device, new_width, new_height);
        let (v_texture, v_view) = Self::create_v_texture(device, new_width, new_height);
        let (output_textures, output_views) =
            Self::create_output_textures(device, new_width, new_height);

        self.y_texture = y_texture;
        self.y_view = y_view;
        self.uv_texture = uv_texture;
        self.uv_view = uv_view;
        self.u_texture = u_texture;
        self.u_view = u_view;
        self.v_texture = v_texture;
        self.v_view = v_view;
        self.output_textures = output_textures;
        self.output_views = output_views;
        self.allocated_width = new_width;
        self.allocated_height = new_height;
        self.bind_group_cache.invalidate();
    }

    pub fn gpu_max_texture_size(&self) -> u32 {
        self.gpu_max_texture_size
    }

    pub fn prepare_for_dimensions(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(), YuvConversionError> {
        let (effective_width, effective_height, _) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        Ok(())
    }

    fn swap_output_buffer(&mut self) {
        self.current_output = 1 - self.current_output;
    }

    fn current_output_texture(&self) -> &wgpu::Texture {
        &self.output_textures[self.current_output]
    }

    fn current_output_view(&self) -> &wgpu::TextureView {
        &self.output_views[self.current_output]
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        upload_plane_with_stride(queue, &self.y_texture, y_data, width, height, y_stride, "Y")?;

        let half_height = height.div_ceil(2);
        let uv_row_bytes = width.div_ceil(2) * 2;
        if uv_stride < uv_row_bytes {
            return Err(YuvConversionError::PlaneStrideTooSmall {
                plane: "UV",
                expected: uv_row_bytes,
                actual: uv_stride,
            });
        }

        let expected_uv_size = (uv_stride * half_height) as usize;
        if uv_data.len() < expected_uv_size {
            return Err(YuvConversionError::PlaneSizeMismatch {
                plane: "UV",
                expected: expected_uv_size,
                actual: uv_data.len(),
            });
        }

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.uv_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            uv_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(uv_stride),
                rows_per_image: Some(half_height),
            },
            wgpu::Extent3d {
                width: width.div_ceil(2),
                height: half_height,
                depth_or_array_layers: 1,
            },
        );

        let output_index = self.current_output;
        let bind_group = self.bind_group_cache.get_or_create_nv12(
            device,
            &self.pipelines.nv12_bind_group_layout,
            &self.y_view,
            &self.uv_view,
            &self.output_views[output_index],
            output_index,
            self.allocated_width,
            self.allocated_height,
        );

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("NV12 Conversion Encoder"),
        });

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                height.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                1,
            );
        }

        queue.submit(std::iter::once(encoder.finish()));

        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_to_encoder(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        upload_plane_with_stride(queue, &self.y_texture, y_data, width, height, y_stride, "Y")?;

        let half_height = height.div_ceil(2);
        let uv_row_bytes = width.div_ceil(2) * 2;
        if uv_stride < uv_row_bytes {
            return Err(YuvConversionError::PlaneStrideTooSmall {
                plane: "UV",
                expected: uv_row_bytes,
                actual: uv_stride,
            });
        }

        let expected_uv_size = (uv_stride * half_height) as usize;
        if uv_data.len() < expected_uv_size {
            return Err(YuvConversionError::PlaneSizeMismatch {
                plane: "UV",
                expected: expected_uv_size,
                actual: uv_data.len(),
            });
        }

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.uv_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            uv_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(uv_stride),
                rows_per_image: Some(half_height),
            },
            wgpu::Extent3d {
                width: width.div_ceil(2),
                height: half_height,
                depth_or_array_layers: 1,
            },
        );

        let output_index = self.current_output;
        let bind_group = self.bind_group_cache.get_or_create_nv12(
            device,
            &self.pipelines.nv12_bind_group_layout,
            &self.y_view,
            &self.uv_view,
            &self.output_views[output_index],
            output_index,
            self.allocated_width,
            self.allocated_height,
        );

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 Conversion Pass (Batched)"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                height.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                1,
            );
        }

        Ok(self.current_output_view())
    }

    pub fn invalidate_external_target(&mut self, slot: usize) {
        self.bind_group_cache.invalidate_external(slot);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_to_encoder_into(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        target_view: &wgpu::TextureView,
        target_slot: usize,
    ) -> Result<(), YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);

        upload_plane_with_stride(queue, &self.y_texture, y_data, width, height, y_stride, "Y")?;

        let half_height = height.div_ceil(2);
        let uv_row_bytes = width.div_ceil(2) * 2;
        if uv_stride < uv_row_bytes {
            return Err(YuvConversionError::PlaneStrideTooSmall {
                plane: "UV",
                expected: uv_row_bytes,
                actual: uv_stride,
            });
        }

        let expected_uv_size = (uv_stride * half_height) as usize;
        if uv_data.len() < expected_uv_size {
            return Err(YuvConversionError::PlaneSizeMismatch {
                plane: "UV",
                expected: expected_uv_size,
                actual: uv_data.len(),
            });
        }

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.uv_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            uv_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(uv_stride),
                rows_per_image: Some(half_height),
            },
            wgpu::Extent3d {
                width: width.div_ceil(2),
                height: half_height,
                depth_or_array_layers: 1,
            },
        );

        let bind_group = self.bind_group_cache.get_or_create_external_nv12(
            device,
            &self.pipelines.nv12_bind_group_layout,
            &self.y_view,
            &self.uv_view,
            target_view,
            target_slot,
            self.allocated_width,
            self.allocated_height,
        );

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 Direct Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                height.div_ceil(NV12_PIXELS_PER_WORKGROUP),
                1,
            );
        }

        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn convert_nv12_from_iosurface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image_buf: &cv::ImageBuf,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("NV12 IOSurface Conversion Encoder"),
        });

        self.convert_nv12_from_iosurface_to_encoder(device, &mut encoder, image_buf)?;
        queue.submit(std::iter::once(encoder.finish()));

        Ok(self.current_output_view())
    }

    #[cfg(target_os = "macos")]
    pub fn convert_nv12_from_iosurface_to_encoder(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        image_buf: &cv::ImageBuf,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        if self.iosurface_cache.is_none() {
            return Err(IOSurfaceTextureError::NoMetalDevice.into());
        }

        if image_buf.io_surf().is_none() {
            return Err(IOSurfaceTextureError::NoIOSurface.into());
        }

        let width = image_buf.width() as u32;
        let height = image_buf.height() as u32;

        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        self.encode_nv12_from_iosurface(
            device,
            encoder,
            image_buf,
            self.current_output_view(),
            None,
        )?;

        // The Metal textures alias the IOSurface without retaining the pixel
        // buffer, and the decoder recycles released buffers for new pictures.
        // Hold the source until enough later conversions have started that
        // the caller has waited for the GPU work that sampled it.
        self.iosurface_sources[self.next_iosurface_source] = Some(RetainedImageBuf::new(image_buf));
        self.next_iosurface_source = (self.next_iosurface_source + 1) % RETAINED_IOSURFACE_SOURCES;

        Ok(self.current_output_view())
    }

    #[cfg(target_os = "macos")]
    pub fn convert_nv12_from_iosurface_into(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        image_buf: &cv::ImageBuf,
        target: &wgpu::TextureView,
        imports: Option<&IOSurfaceImports>,
    ) -> Result<RetainedImageBuf, YuvConversionError> {
        validate_dimensions(
            image_buf.width() as u32,
            image_buf.height() as u32,
            self.gpu_max_texture_size,
        )?;

        self.encode_nv12_from_iosurface(device, encoder, image_buf, target, imports)?;

        Ok(RetainedImageBuf::new(image_buf))
    }

    #[cfg(target_os = "macos")]
    fn encode_nv12_from_iosurface(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        image_buf: &cv::ImageBuf,
        output_view: &wgpu::TextureView,
        imports: Option<&IOSurfaceImports>,
    ) -> Result<(), YuvConversionError> {
        let io_surface = image_buf
            .io_surf()
            .ok_or(IOSurfaceTextureError::NoIOSurface)?;

        let width = image_buf.width() as u32;
        let height = image_buf.height() as u32;

        let cache = self
            .iosurface_cache
            .as_ref()
            .ok_or(IOSurfaceTextureError::NoMetalDevice)?;
        let layout = &self.pipelines.nv12_bind_group_layout;
        let bind_group = match imports {
            Some(imports) => imports.bind_group(
                device,
                cache,
                &self.pipelines,
                io_surface,
                width,
                height,
                output_view,
            )?,
            None => {
                let (y_view, uv_view) =
                    import_nv12_planes(device, cache, io_surface, width, height)?;
                nv12_iosurface_bind_group(device, layout, &y_view, &uv_view, output_view)
            }
        };

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 IOSurface Conversion Pass (Batched)"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, &bind_group, &[]);
            compute_pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_yuv420p(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        upload_plane_with_stride(queue, &self.y_texture, y_data, width, height, y_stride, "Y")?;

        let half_width = width.div_ceil(2);
        let half_height = height.div_ceil(2);

        upload_plane_with_stride(
            queue,
            &self.u_texture,
            u_data,
            half_width,
            half_height,
            uv_stride,
            "U",
        )?;
        upload_plane_with_stride(
            queue,
            &self.v_texture,
            v_data,
            half_width,
            half_height,
            uv_stride,
            "V",
        )?;

        let output_index = self.current_output;
        let bind_group = self.bind_group_cache.get_or_create_yuv420p(
            device,
            &self.pipelines.yuv420p_bind_group_layout,
            &self.y_view,
            &self.u_view,
            &self.v_view,
            &self.output_views[output_index],
            output_index,
            self.allocated_width,
            self.allocated_height,
        );

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("YUV420P Conversion Encoder"),
        });

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("YUV420P Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.yuv420p.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                height.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                1,
            );
        }

        queue.submit(std::iter::once(encoder.finish()));

        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_yuv420p_to_encoder(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        upload_plane_with_stride(queue, &self.y_texture, y_data, width, height, y_stride, "Y")?;

        let half_width = width.div_ceil(2);
        let half_height = height.div_ceil(2);

        upload_plane_with_stride(
            queue,
            &self.u_texture,
            u_data,
            half_width,
            half_height,
            uv_stride,
            "U",
        )?;
        upload_plane_with_stride(
            queue,
            &self.v_texture,
            v_data,
            half_width,
            half_height,
            uv_stride,
            "V",
        )?;

        let output_index = self.current_output;
        let bind_group = self.bind_group_cache.get_or_create_yuv420p(
            device,
            &self.pipelines.yuv420p_bind_group_layout,
            &self.y_view,
            &self.u_view,
            &self.v_view,
            &self.output_views[output_index],
            output_index,
            self.allocated_width,
            self.allocated_height,
        );

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("YUV420P Conversion Pass (Batched)"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.yuv420p.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                height.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                1,
            );
        }

        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_yuv420p_to_encoder_into(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        target_view: &wgpu::TextureView,
        target_slot: usize,
    ) -> Result<(), YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);

        upload_plane_with_stride(queue, &self.y_texture, y_data, width, height, y_stride, "Y")?;

        let half_width = width.div_ceil(2);
        let half_height = height.div_ceil(2);

        upload_plane_with_stride(
            queue,
            &self.u_texture,
            u_data,
            half_width,
            half_height,
            uv_stride,
            "U",
        )?;
        upload_plane_with_stride(
            queue,
            &self.v_texture,
            v_data,
            half_width,
            half_height,
            uv_stride,
            "V",
        )?;

        let bind_group = self.bind_group_cache.get_or_create_external_yuv420p(
            device,
            &self.pipelines.yuv420p_bind_group_layout,
            &self.y_view,
            &self.u_view,
            &self.v_view,
            target_view,
            target_slot,
            self.allocated_width,
            self.allocated_height,
        );

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("YUV420P Direct Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.yuv420p.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(
                width.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                height.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                1,
            );
        }

        Ok(())
    }

    #[cfg(target_os = "windows")]
    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_from_d3d11_texture(
        &mut self,
        wgpu_device: &wgpu::Device,
        queue: &wgpu::Queue,
        d3d11_device: &ID3D11Device,
        d3d11_context: &ID3D11DeviceContext,
        nv12_texture: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(wgpu_device, effective_width, effective_height);
        tracing::debug!(
            width = width,
            height = height,
            "Using staging NV12 conversion path"
        );

        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

        if self.d3d11_staging_width != width
            || self.d3d11_staging_height != height
            || self.d3d11_staging_texture.is_none()
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };

            let staging_texture = unsafe {
                let mut texture: Option<ID3D11Texture2D> = None;
                d3d11_device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .map_err(|e| {
                        YuvConversionError::D3D11Error(format!("CreateTexture2D failed: {e:?}"))
                    })?;
                texture.ok_or_else(|| {
                    YuvConversionError::D3D11Error("CreateTexture2D returned null".to_string())
                })?
            };

            self.d3d11_staging_texture = Some(staging_texture);
            self.d3d11_staging_width = width;
            self.d3d11_staging_height = height;
        }

        let staging_texture = self.d3d11_staging_texture.as_ref().ok_or_else(|| {
            YuvConversionError::D3D11Error("D3D11 staging texture not initialized".to_string())
        })?;

        unsafe {
            d3d11_context.CopyResource(staging_texture, nv12_texture);
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            d3d11_context
                .Map(staging_texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| YuvConversionError::D3D11Error(format!("Map failed: {e:?}")))?;
        }

        let y_stride = mapped.RowPitch;
        let uv_stride = mapped.RowPitch;

        let y_size = (y_stride * height) as usize;
        let uv_size = (uv_stride * height / 2) as usize;

        let (y_data_vec, uv_data_vec) = unsafe {
            let y_data = std::slice::from_raw_parts(mapped.pData as *const u8, y_size);
            let uv_data =
                std::slice::from_raw_parts((mapped.pData as *const u8).add(y_size), uv_size);
            (y_data.to_vec(), uv_data.to_vec())
        };

        unsafe {
            d3d11_context.Unmap(staging_texture, 0);
        }

        self.swap_output_buffer();

        upload_plane_with_stride(
            queue,
            &self.y_texture,
            &y_data_vec,
            width,
            height,
            y_stride,
            "Y",
        )?;

        let half_height = height / 2;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.uv_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &uv_data_vec,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(uv_stride),
                rows_per_image: Some(half_height),
            },
            wgpu::Extent3d {
                width: width / 2,
                height: half_height,
                depth_or_array_layers: 1,
            },
        );

        let bind_group = wgpu_device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("NV12 D3D11 Converter Bind Group"),
            layout: &self.pipelines.nv12_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.uv_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(self.current_output_view()),
                },
            ],
        });

        let mut encoder = wgpu_device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("NV12 D3D11 Conversion Encoder"),
        });

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 D3D11 Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, &bind_group, &[]);
            compute_pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }

        queue.submit(std::iter::once(encoder.finish()));

        Ok(self.current_output_view())
    }

    #[cfg(target_os = "windows")]
    pub fn convert_nv12_from_d3d11_shared_handles(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        y_handle: windows::Win32::Foundation::HANDLE,
        uv_handle: windows::Win32::Foundation::HANDLE,
        width: u32,
        height: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        if self.zero_copy_failed {
            return Err(YuvConversionError::D3D11Error(
                "D3D11 zero-copy path disabled after prior failure".to_string(),
            ));
        }

        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);

        self.swap_output_buffer();

        let (y_wgpu_texture, uv_wgpu_texture) = match self
            .d3d11_interop
            .import_nv12_planes(device, y_handle, uv_handle, width, height)
        {
            Ok(textures) => textures,
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    width = width,
                    height = height,
                    "Zero-copy D3D11 texture import failed, disabling zero-copy path"
                );
                self.zero_copy_failed = true;
                self.d3d11_interop.invalidate();
                return Err(err.into());
            }
        };

        tracing::debug!(
            width = width,
            height = height,
            y_handle = y_handle.0 as usize,
            uv_handle = uv_handle.0 as usize,
            "Zero-copy D3D11 texture import starting"
        );
        tracing::debug!(
            width = width,
            height = height,
            "Zero-copy D3D11 texture import succeeded"
        );

        let y_view = y_wgpu_texture.create_view(&Default::default());
        let uv_view = uv_wgpu_texture.create_view(&Default::default());

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("NV12 D3D11 Zero-Copy Converter Bind Group"),
            layout: &self.pipelines.nv12_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&uv_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(self.current_output_view()),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("NV12 D3D11 Zero-Copy Conversion Encoder"),
        });

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 D3D11 Zero-Copy Conversion Pass"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, &bind_group, &[]);
            compute_pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }

        queue.submit(std::iter::once(encoder.finish()));

        Ok(self.current_output_view())
    }

    #[cfg(target_os = "windows")]
    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_with_fallback(
        &mut self,
        wgpu_device: &wgpu::Device,
        queue: &wgpu::Queue,
        d3d11_device: &ID3D11Device,
        d3d11_context: &ID3D11DeviceContext,
        nv12_texture: &ID3D11Texture2D,
        y_handle: Option<windows::Win32::Foundation::HANDLE>,
        uv_handle: Option<windows::Win32::Foundation::HANDLE>,
        width: u32,
        height: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        if !self.zero_copy_failed
            && let (Some(y_h), Some(uv_h)) = (y_handle, uv_handle)
        {
            match self.convert_nv12_from_d3d11_shared_handles(
                wgpu_device,
                queue,
                y_h,
                uv_h,
                width,
                height,
            ) {
                Ok(_) => {
                    tracing::trace!(
                        width = width,
                        height = height,
                        path = "zero-copy",
                        "NV12 conversion completed via zero-copy"
                    );
                    return Ok(self.current_output_view());
                }
                Err(e) => {
                    tracing::info!(
                        error = %e,
                        width = width,
                        height = height,
                        "Zero-copy path failed, falling back to staging copy for this and future frames"
                    );
                    self.zero_copy_failed = true;
                }
            }
        }

        tracing::trace!(
            width = width,
            height = height,
            path = "staging",
            "Using staging copy path for NV12 conversion"
        );
        self.convert_nv12_from_d3d11_texture(
            wgpu_device,
            queue,
            d3d11_device,
            d3d11_context,
            nv12_texture,
            width,
            height,
        )
    }

    #[cfg(target_os = "windows")]
    pub fn is_using_zero_copy(&self) -> bool {
        !self.zero_copy_failed
    }

    #[cfg(target_os = "windows")]
    pub fn reset_zero_copy_state(&mut self) {
        self.zero_copy_failed = false;
        self.d3d11_interop.invalidate();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_cpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        let byte_len = (width * height * 4) as usize;
        let matrix = self.matrix;
        let mut rgba_data = self.take_cpu_rgba_scratch(byte_len);

        cpu_yuv::nv12_to_rgba_simd(
            y_data,
            uv_data,
            width,
            height,
            y_stride,
            uv_stride,
            &mut rgba_data[..byte_len],
            matrix,
        );

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.current_output_texture(),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba_data[..byte_len],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.cpu_rgba_scratch = rgba_data;
        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_yuv420p_cpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let (effective_width, effective_height, _downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_texture_size(device, effective_width, effective_height);
        self.swap_output_buffer();

        let byte_len = (width * height * 4) as usize;
        let matrix = self.matrix;
        let mut rgba_data = self.take_cpu_rgba_scratch(byte_len);

        cpu_yuv::yuv420p_to_rgba_simd(
            y_data,
            u_data,
            v_data,
            width,
            height,
            y_stride,
            uv_stride,
            &mut rgba_data[..byte_len],
            matrix,
        );

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.current_output_texture(),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba_data[..byte_len],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.cpu_rgba_scratch = rgba_data;
        Ok(self.current_output_view())
    }

    fn take_cpu_rgba_scratch(&mut self, byte_len: usize) -> Vec<u8> {
        let mut rgba = std::mem::take(&mut self.cpu_rgba_scratch);
        // Kernels write every output byte, including alpha, so a reused
        // buffer is cleared only when a larger frame grows it.
        if rgba.len() < byte_len {
            rgba.resize(byte_len, 0);
        }
        rgba
    }

    pub fn output_texture(&self) -> Option<&wgpu::Texture> {
        Some(self.current_output_texture())
    }
}

/// The GPU conversions against the CPU reference in `cpu_yuv`: the export's
/// RGBA to NV12 shader must produce BT.709 limited range (the matrix the
/// encoders tag), and the decode shaders must apply the matrix they are asked
/// for. Skipped where no adapter exists.
#[cfg(test)]
mod colour_matrix_tests {
    use super::*;
    use crate::frame_pipeline::RgbaToNv12Converter;

    // Primaries, secondaries, grey axis and the suite's red background.
    const CHART: [[u8; 3]; 8] = [
        [0, 0, 0],
        [255, 255, 255],
        [128, 128, 128],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 0],
        [220, 40, 40],
    ];
    // Each chart colour fills a 4x2 block, so chroma averaging is exact.
    const WIDTH: u32 = 4 * CHART.len() as u32;
    const HEIGHT: u32 = 2;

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

    fn reference_bt709(rgb: [u8; 3]) -> [f64; 3] {
        let (kr, kb) = (0.2126, 0.0722);
        let [r, g, b] = rgb.map(|v| f64::from(v) / 255.0);
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        [
            16.0 + 219.0 * y,
            128.0 + 224.0 * (b - y) / (2.0 * (1.0 - kb)),
            128.0 + 224.0 * (r - y) / (2.0 * (1.0 - kr)),
        ]
    }

    fn chart_texture(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::Texture {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("colour chart"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let data: Vec<u8> = (0..HEIGHT)
            .flat_map(|_| {
                CHART
                    .iter()
                    .flat_map(|[r, g, b]| [*r, *g, *b, 255].repeat(4))
            })
            .collect();
        queue.write_texture(
            texture.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        texture
    }

    /// The chart as BT.709 NV12 from the CPU encoder (tight strides).
    fn chart_nv12() -> (Vec<u8>, Vec<u8>) {
        let mut y = Vec::new();
        let mut uv = Vec::new();
        for _ in 0..HEIGHT {
            for [r, g, b] in CHART.map(|c| c.map(i32::from)) {
                y.extend([cpu_yuv::bt709_luma(r, g, b); 4]);
            }
        }
        for [r, g, b] in CHART.map(|c| c.map(i32::from)) {
            let [cb, cr] = cpu_yuv::bt709_chroma(r, g, b);
            uv.extend([cb, cr, cb, cr]);
        }
        (y, uv)
    }

    fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
        let padded = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("chart readback"),
            size: u64::from(padded * HEIGHT),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::Wait).expect("poll");
        let mapped = buffer.slice(..).get_mapped_range();
        (0..HEIGHT as usize)
            .flat_map(|row| {
                let start = row * padded as usize;
                mapped[start..start + WIDTH as usize * 4].to_vec()
            })
            .collect()
    }

    #[tokio::test]
    async fn export_shader_encodes_bt709_limited_range() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let source = chart_texture(&device, &queue);
        let mut converter = RgbaToNv12Converter::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(
            converter
                .submit_conversion(&device, &queue, &mut encoder, &source, WIDTH, HEIGHT, 0, 30)
                .await
                .expect("conversion submission")
        );
        let submission = queue.submit(std::iter::once(encoder.finish()));
        converter.after_submit(&queue, &submission);
        let frame = converter
            .take_pending()
            .expect("conversion pending")
            .wait_with_pool(&device, None)
            .await
            .expect("conversion completes");
        let stride = frame.y_stride as usize;
        let uv_base = stride * HEIGHT as usize;
        for (i, rgb) in CHART.iter().enumerate() {
            let [y, cb, cr] = reference_bt709(*rgb);
            let x = i * 4;
            let actual = [
                frame.data[x],
                frame.data[uv_base + x],
                frame.data[uv_base + x + 1],
            ];
            for (a, e) in actual.iter().zip([y, cb, cr]) {
                assert!(
                    (f64::from(*a) - e).abs() <= 0.5 + 1e-3,
                    "{rgb:?}: got {actual:?}, BT.709 reference {y:.2} {cb:.2} {cr:.2}"
                );
            }
        }
    }

    #[test]
    fn decode_shaders_apply_the_requested_matrix() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let (y, uv) = chart_nv12();
        // The same chroma as separate U and V planes for the planar shader.
        let u: Vec<u8> = uv.iter().step_by(2).copied().collect();
        let v: Vec<u8> = uv.iter().skip(1).step_by(2).copied().collect();
        let mut converter = YuvToRgbaConverter::new(&device);
        for matrix in [YuvMatrix::Bt601, YuvMatrix::Bt709] {
            converter.set_matrix(matrix);
            for planar in [false, true] {
                if planar {
                    converter
                        .convert_yuv420p(
                            &device,
                            &queue,
                            &y,
                            &u,
                            &v,
                            WIDTH,
                            HEIGHT,
                            WIDTH,
                            WIDTH / 2,
                        )
                        .expect("convert YUV420P");
                } else {
                    converter
                        .convert_nv12(&device, &queue, &y, &uv, WIDTH, HEIGHT, WIDTH, WIDTH)
                        .expect("convert NV12");
                }
                let rgba = read_rgba(&device, &queue, converter.output_texture().unwrap());
                for (i, rgb) in CHART.iter().enumerate() {
                    let x = i * 4;
                    let expected = matrix.ycbcr_to_rgb(
                        i32::from(y[x]) - 16,
                        i32::from(uv[x]) - 128,
                        i32::from(uv[x + 1]) - 128,
                    );
                    let actual = &rgba[x * 4..x * 4 + 3];
                    assert!(
                        actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 1),
                        "{matrix:?} planar={planar} {rgb:?}: GPU {actual:?}, CPU {expected:?}"
                    );
                    if matrix == YuvMatrix::Bt709 {
                        assert!(
                            actual.iter().zip(rgb).all(|(a, e)| a.abs_diff(*e) <= 2),
                            "planar={planar}: BT.709 round trip of {rgb:?} gave {actual:?}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod iosurface_import_tests {
    use super::*;
    use cidre::{arc, cf};

    fn pool() -> arc::R<cv::PixelBufPool> {
        let format = cv::PixelFormat::_420V.to_cf_number();
        let dimension = cf::Number::from_usize(16);
        let surface = cf::Dictionary::new();
        let keys: [&cf::Type; 5] = [
            cv::pixel_buffer::keys::pixel_format().as_ref(),
            cv::pixel_buffer::keys::width().as_ref(),
            cv::pixel_buffer::keys::height().as_ref(),
            cv::pixel_buffer::keys::io_surf_props().as_ref(),
            cv::pixel_buffer::keys::metal_compatibility().as_ref(),
        ];
        let values: [&cf::Type; 5] = [
            format.as_ref(),
            dimension.as_ref(),
            dimension.as_ref(),
            surface.as_ref(),
            cf::Boolean::value_true().as_ref(),
        ];
        let attributes = cf::Dictionary::with_keys_values(&keys, &values).unwrap();
        cv::PixelBufPool::new(None, Some(attributes.as_ref())).unwrap()
    }

    fn output_view(device: &wgpu::Device) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 16,
                    height: 16,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }

    #[test]
    fn imports_are_reused_per_surface_and_bounded() {
        let instance = crate::create_wgpu_instance_sync();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let converter = YuvToRgbaConverter::new(&device);
        let imports = IOSurfaceImports::default();
        let pool = pool();
        let buffers = (0..IOSURFACE_IMPORT_CAPACITY + 8)
            .map(|_| pool.pixel_buf().unwrap())
            .collect::<Vec<_>>();
        let views = [output_view(&device), output_view(&device)];
        let convert = |buffer: &cv::PixelBuf, view: &wgpu::TextureView| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let _source = converter
                .convert_nv12_from_iosurface_into(
                    &device,
                    &mut encoder,
                    buffer,
                    view,
                    Some(&imports),
                )
                .unwrap();
        };

        for round in 0..4 {
            for buffer in &buffers[..3] {
                convert(buffer, &views[round % 2]);
            }
        }
        assert_eq!(imports.len(), 3);
        {
            let inner = imports.inner.lock().unwrap();
            assert!(
                inner
                    .entries
                    .iter()
                    .all(|entry| entry.bind_groups.len() == 2)
            );
        }

        for buffer in &buffers {
            convert(buffer, &views[0]);
        }
        assert_eq!(imports.len(), IOSURFACE_IMPORT_CAPACITY);
        let newest = buffers.last().unwrap().io_surf().unwrap();
        assert!(
            imports
                .inner
                .lock()
                .unwrap()
                .entries
                .iter()
                .any(|entry| std::ptr::eq(entry.surface.as_ref(), newest))
        );
    }

    #[tokio::test]
    async fn a_decoded_surface_is_reimported_after_device_loss() {
        let Ok(first) = crate::create_shared_device().await else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let imports = IOSurfaceImports::default();
        let pool = pool();
        let buffer = pool.pixel_buf().unwrap();
        let convert = |shared: &crate::SharedWgpuDevice, converter: &YuvToRgbaConverter| {
            let mut encoder = shared.device.create_command_encoder(&Default::default());
            let _source = converter
                .convert_nv12_from_iosurface_into(
                    &shared.device,
                    &mut encoder,
                    &buffer,
                    &output_view(&shared.device),
                    Some(&imports),
                )
                .unwrap();
            shared.queue.submit([encoder.finish()]);
            shared.device.poll(wgpu::PollType::Wait).unwrap();
        };
        let original = YuvToRgbaConverter::new(&first.device);
        convert(&first, &original);
        assert_eq!(imports.len(), 1);
        first.device.destroy();

        let second = crate::create_shared_device().await.unwrap();
        let replacement = YuvToRgbaConverter::new(&second.device);
        second
            .device
            .push_error_scope(wgpu::ErrorFilter::Validation);
        convert(&second, &replacement);
        assert!(second.device.pop_error_scope().await.is_none());
        assert_eq!(imports.len(), 2);
    }
}
