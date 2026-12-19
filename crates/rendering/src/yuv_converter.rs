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
    #[error("failed to map staging buffer for YUV upload")]
    StagingMapFailed,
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

const PLANE_OFFSET_ALIGNMENT: u64 = 512;
const MAX_STAGING_POOL_BUFFERS: usize = 3;

fn validate_plane_slice(
    data_len: usize,
    min_stride: u32,
    height: u32,
    stride: u32,
    plane_name: &'static str,
) -> Result<usize, YuvConversionError> {
    if stride < min_stride {
        return Err(YuvConversionError::PlaneStrideTooSmall {
            plane: plane_name,
            expected: min_stride,
            actual: stride,
        });
    }

    let expected_data_size = usize::try_from(stride)
        .ok()
        .and_then(|s| usize::try_from(height).ok().and_then(|h| s.checked_mul(h)))
        .ok_or(YuvConversionError::PlaneSizeMismatch {
            plane: plane_name,
            expected: usize::MAX,
            actual: data_len,
        })?;

    if data_len < expected_data_size {
        return Err(YuvConversionError::PlaneSizeMismatch {
            plane: plane_name,
            expected: expected_data_size,
            actual: data_len,
        });
    }

    Ok(expected_data_size)
}

#[derive(Clone, Copy)]
struct StagedPlaneLayout {
    offset: u64,
    bytes_per_row: u32,
    stage_bytes: u64,
    row_bytes: u32,
    height: u32,
    src_stride: u32,
}

fn plan_staged_plane(
    running_offset: u64,
    data_len: usize,
    row_bytes: u32,
    height: u32,
    stride: u32,
    plane_name: &'static str,
) -> Result<(StagedPlaneLayout, u64), YuvConversionError> {
    validate_plane_slice(data_len, row_bytes, height, stride, plane_name)?;
    let bytes_per_row = row_bytes
        .checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        .ok_or(YuvConversionError::PlaneSizeMismatch {
            plane: plane_name,
            expected: usize::MAX,
            actual: data_len,
        })?;
    let stage_bytes = u64::from(bytes_per_row)
        .checked_mul(u64::from(height))
        .ok_or(YuvConversionError::PlaneSizeMismatch {
            plane: plane_name,
            expected: usize::MAX,
            actual: data_len,
        })?;
    let offset = running_offset
        .checked_next_multiple_of(PLANE_OFFSET_ALIGNMENT)
        .ok_or(YuvConversionError::PlaneSizeMismatch {
            plane: plane_name,
            expected: usize::MAX,
            actual: data_len,
        })?;
    let next_offset =
        offset
            .checked_add(stage_bytes)
            .ok_or(YuvConversionError::PlaneSizeMismatch {
                plane: plane_name,
                expected: usize::MAX,
                actual: data_len,
            })?;
    Ok((
        StagedPlaneLayout {
            offset,
            bytes_per_row,
            stage_bytes,
            row_bytes,
            height,
            src_stride: stride,
        },
        next_offset,
    ))
}

fn copy_plane_into_mapped(dst: &mut [u8], src: &[u8], layout: StagedPlaneLayout) {
    let row_len = layout.row_bytes as usize;
    let src_stride = layout.src_stride as usize;
    let dst_stride = layout.bytes_per_row as usize;
    let rows = layout.height as usize;
    if src_stride == dst_stride {
        let total = dst_stride * rows;
        dst[..total].copy_from_slice(&src[..total]);
    } else {
        for row in 0..rows {
            let src_off = row * src_stride;
            let dst_off = row * dst_stride;
            dst[dst_off..dst_off + row_len].copy_from_slice(&src[src_off..src_off + row_len]);
        }
    }
}

fn copy_staged_plane_to_texture(
    encoder: &mut wgpu::CommandEncoder,
    staging: &wgpu::Buffer,
    texture: &wgpu::Texture,
    layout: StagedPlaneLayout,
    extent_width: u32,
) {
    encoder.copy_buffer_to_texture(
        wgpu::TexelCopyBufferInfo {
            buffer: staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: layout.offset,
                bytes_per_row: Some(layout.bytes_per_row),
                rows_per_image: Some(layout.height),
            },
        },
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: extent_width,
            height: layout.height,
            depth_or_array_layers: 1,
        },
    );
}

struct StagingBufferPool {
    buffer_size: u64,
    ready: Vec<wgpu::Buffer>,
    pending_recall: Vec<wgpu::Buffer>,
    returned: Arc<std::sync::Mutex<Vec<wgpu::Buffer>>>,
}

impl StagingBufferPool {
    fn new() -> Self {
        Self {
            buffer_size: 0,
            ready: Vec::new(),
            pending_recall: Vec::new(),
            returned: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn drain_returned(&mut self) {
        let mut returned = self
            .returned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for buffer in returned.drain(..) {
            if buffer.size() >= self.buffer_size && self.ready.len() < MAX_STAGING_POOL_BUFFERS {
                self.ready.push(buffer);
            }
        }
    }

    fn recall_buffer(&self, buffer: wgpu::Buffer) {
        if buffer.size() < self.buffer_size {
            return;
        }
        let returned = Arc::clone(&self.returned);
        let recycled = buffer.clone();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Write, move |result| {
                if result.is_ok() {
                    returned
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(recycled);
                }
            });
    }

    fn recall(&mut self) {
        self.drain_returned();
        let pending: Vec<_> = self.pending_recall.drain(..).collect();
        for buffer in pending {
            self.recall_buffer(buffer);
        }
    }

    fn write_mapped<F>(
        &mut self,
        staging: &wgpu::Buffer,
        staging_size: u64,
        write: F,
    ) -> Result<(), YuvConversionError>
    where
        F: FnOnce(&mut [u8]),
    {
        // wgpu 25 has no fallible get_mapped_range_mut and panics via handle_error_fatal
        // on lost/destroyed devices instead of invoking on_uncaptured_error.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut mapped = staging.slice(..staging_size).get_mapped_range_mut();
            write(&mut mapped);
        }));
        if result.is_err() {
            self.ready.clear();
            return Err(YuvConversionError::StagingMapFailed);
        }
        staging.unmap();
        Ok(())
    }

    fn acquire(
        &mut self,
        device: &wgpu::Device,
        required_size: u64,
        label: &'static str,
    ) -> wgpu::Buffer {
        let max_buf = device.limits().max_buffer_size;
        let aligned_size = required_size
            .checked_next_multiple_of(65536)
            .filter(|&s| s <= max_buf)
            .unwrap_or(required_size)
            .max(wgpu::COPY_BUFFER_ALIGNMENT);
        if aligned_size > self.buffer_size {
            self.buffer_size = aligned_size;
            self.ready.retain(|buf| buf.size() >= self.buffer_size);
        }
        self.drain_returned();
        if let Some(buffer) = self.ready.pop() {
            return buffer;
        }
        let _ = device.poll(wgpu::PollType::Poll);
        self.drain_returned();
        if let Some(buffer) = self.ready.pop() {
            return buffer;
        }
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: self.buffer_size,
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        })
    }

    fn finish_upload(&mut self, buffer: wgpu::Buffer) {
        if self.pending_recall.len() < MAX_STAGING_POOL_BUFFERS {
            self.pending_recall.push(buffer);
        }
    }
}

#[cfg(target_os = "windows")]
fn upload_plane_with_stride(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    plane_name: &'static str,
) -> Result<(), YuvConversionError> {
    validate_plane_slice(data.len(), width, height, stride, plane_name)?;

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

fn align_dimension(dim: u32) -> u32 {
    dim.div_ceil(TEXTURE_SIZE_PADDING) * TEXTURE_SIZE_PADDING
}

fn validate_dimensions(
    width: u32,
    height: u32,
    gpu_max_texture_size: u32,
) -> Result<(u32, u32, bool), YuvConversionError> {
    if width == 0 {
        return Err(YuvConversionError::DimensionExceedsLimit {
            dimension: "width",
            value: 0,
            max: MAX_TEXTURE_WIDTH.min(gpu_max_texture_size),
        });
    }
    if height == 0 {
        return Err(YuvConversionError::DimensionExceedsLimit {
            dimension: "height",
            value: 0,
            max: MAX_TEXTURE_HEIGHT.min(gpu_max_texture_size),
        });
    }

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

const EXTERNAL_TARGET_BIND_GROUPS: usize = 2;

struct BindGroupCache {
    nv12_bind_groups: [Option<wgpu::BindGroup>; 2],
    yuv420p_bind_groups: [Option<wgpu::BindGroup>; 2],
    nv12_target_bind_groups: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    yuv420p_target_bind_groups: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    cached_width: u32,
    cached_height: u32,
    cached_target_width: u32,
    cached_target_height: u32,
}

impl BindGroupCache {
    fn new() -> Self {
        Self {
            nv12_bind_groups: [None, None],
            yuv420p_bind_groups: [None, None],
            nv12_target_bind_groups: Vec::new(),
            yuv420p_target_bind_groups: Vec::new(),
            cached_width: 0,
            cached_height: 0,
            cached_target_width: 0,
            cached_target_height: 0,
        }
    }

    fn invalidate(&mut self) {
        self.nv12_bind_groups = [None, None];
        self.yuv420p_bind_groups = [None, None];
        self.nv12_target_bind_groups.clear();
        self.yuv420p_target_bind_groups.clear();
        self.cached_width = 0;
        self.cached_height = 0;
        self.cached_target_width = 0;
        self.cached_target_height = 0;
    }

    fn invalidate_internal(&mut self) {
        self.nv12_bind_groups = [None, None];
        self.yuv420p_bind_groups = [None, None];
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
    fn get_or_create_nv12_for_target(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        uv_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> &wgpu::BindGroup {
        if self.cached_target_width != width || self.cached_target_height != height {
            self.nv12_target_bind_groups.clear();
            self.yuv420p_target_bind_groups.clear();
            self.cached_target_width = width;
            self.cached_target_height = height;
        }

        if let Some(pos) = self
            .nv12_target_bind_groups
            .iter()
            .position(|(view, _)| view == output_view)
        {
            return &self.nv12_target_bind_groups[pos].1;
        }

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("NV12 Converter Bind Group (Direct Target)"),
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
        });
        if self.nv12_target_bind_groups.len() >= EXTERNAL_TARGET_BIND_GROUPS {
            self.nv12_target_bind_groups.remove(0);
        }
        self.nv12_target_bind_groups
            .push((output_view.clone(), bind_group));
        &self.nv12_target_bind_groups.last().unwrap().1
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

    #[allow(clippy::too_many_arguments)]
    fn get_or_create_yuv420p_for_target(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        y_view: &wgpu::TextureView,
        u_view: &wgpu::TextureView,
        v_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> &wgpu::BindGroup {
        if self.cached_target_width != width || self.cached_target_height != height {
            self.nv12_target_bind_groups.clear();
            self.yuv420p_target_bind_groups.clear();
            self.cached_target_width = width;
            self.cached_target_height = height;
        }

        if let Some(pos) = self
            .yuv420p_target_bind_groups
            .iter()
            .position(|(view, _)| view == output_view)
        {
            return &self.yuv420p_target_bind_groups[pos].1;
        }

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("YUV420P Converter Bind Group (Direct Target)"),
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
        });
        if self.yuv420p_target_bind_groups.len() >= EXTERNAL_TARGET_BIND_GROUPS {
            self.yuv420p_target_bind_groups.remove(0);
        }
        self.yuv420p_target_bind_groups
            .push((output_view.clone(), bind_group));
        &self.yuv420p_target_bind_groups.last().unwrap().1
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
            "main",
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

struct OutputBuffers {
    textures: [wgpu::Texture; 2],
    views: [wgpu::TextureView; 2],
    width: u32,
    height: u32,
}

pub struct YuvToRgbaConverter {
    pipelines: Arc<YuvConverterPipelines>,
    matrix: YuvMatrix,
    cpu_rgba_scratch: Vec<u8>,
    y_plane: Option<(wgpu::Texture, wgpu::TextureView)>,
    uv_plane: Option<(wgpu::Texture, wgpu::TextureView)>,
    u_plane: Option<(wgpu::Texture, wgpu::TextureView)>,
    v_plane: Option<(wgpu::Texture, wgpu::TextureView)>,
    output_buffers: Option<OutputBuffers>,
    current_output: usize,
    allocated_width: u32,
    allocated_height: u32,
    gpu_max_texture_size: u32,
    bind_group_cache: BindGroupCache,
    staging_pool: StagingBufferPool,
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

        Self {
            matrix: YuvMatrix::default(),
            cpu_rgba_scratch: Vec::new(),
            pipelines,
            y_plane: None,
            uv_plane: None,
            u_plane: None,
            v_plane: None,
            output_buffers: None,
            current_output: 0,
            allocated_width: 0,
            allocated_height: 0,
            gpu_max_texture_size,
            bind_group_cache: BindGroupCache::new(),
            staging_pool: StagingBufferPool::new(),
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
        self.ensure_nv12_planes(device, effective_width, effective_height);
        self.ensure_output_buffers(device, effective_width, effective_height);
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

        let (y_texture, y_view) = self.y_plane.as_ref().expect("y plane");
        let (uv_texture, uv_view) = self.uv_plane.as_ref().expect("uv plane");
        let output_views = &self.output_buffers.as_ref().expect("output buffers").views;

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
            y_texture.as_image_copy(),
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
            uv_texture.as_image_copy(),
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
            y_view,
            uv_view,
            &output_views[output_index],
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
            compute_pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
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

    fn ensure_plane_size(&mut self, width: u32, height: u32) {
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

        self.y_plane = None;
        self.uv_plane = None;
        self.u_plane = None;
        self.v_plane = None;
        self.allocated_width = new_width;
        self.allocated_height = new_height;
        self.bind_group_cache.invalidate();
    }

    fn ensure_nv12_planes(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.ensure_plane_size(width, height);
        let alloc_w = self.allocated_width;
        let alloc_h = self.allocated_height;
        if self.y_plane.is_none() {
            self.y_plane = Some(Self::create_y_texture(device, alloc_w, alloc_h));
            self.bind_group_cache.invalidate();
        }
        if self.uv_plane.is_none() {
            self.uv_plane = Some(Self::create_uv_texture(device, alloc_w, alloc_h));
            self.bind_group_cache.invalidate();
        }
    }

    fn ensure_yuv420p_planes(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.ensure_plane_size(width, height);
        let alloc_w = self.allocated_width;
        let alloc_h = self.allocated_height;
        if self.y_plane.is_none() {
            self.y_plane = Some(Self::create_y_texture(device, alloc_w, alloc_h));
            self.bind_group_cache.invalidate();
        }
        if self.u_plane.is_none() {
            self.u_plane = Some(Self::create_u_texture(device, alloc_w, alloc_h));
            self.bind_group_cache.invalidate();
        }
        if self.v_plane.is_none() {
            self.v_plane = Some(Self::create_v_texture(device, alloc_w, alloc_h));
            self.bind_group_cache.invalidate();
        }
    }

    fn ensure_output_buffers(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let required_width = align_dimension(width);
        let required_height = align_dimension(height);
        if let Some(existing) = &self.output_buffers
            && required_width <= existing.width
            && required_height <= existing.height
        {
            return;
        }
        let (prev_w, prev_h) = self
            .output_buffers
            .as_ref()
            .map_or((0, 0), |b| (b.width, b.height));
        let new_width = required_width.max(prev_w);
        let new_height = required_height.max(prev_h);
        let (textures, views) = Self::create_output_textures(device, new_width, new_height);
        self.output_buffers = Some(OutputBuffers {
            textures,
            views,
            width: new_width,
            height: new_height,
        });
        self.bind_group_cache.invalidate_internal();
    }

    pub fn gpu_max_texture_size(&self) -> u32 {
        self.gpu_max_texture_size
    }

    pub fn prepare_for_dimensions(
        &mut self,
        _device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(), YuvConversionError> {
        let (effective_width, effective_height, _) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        self.ensure_plane_size(effective_width, effective_height);
        Ok(())
    }

    fn swap_output_buffer(&mut self) {
        self.current_output = 1 - self.current_output;
    }

    fn current_output_texture(&self) -> &wgpu::Texture {
        &self
            .output_buffers
            .as_ref()
            .expect("output buffers initialized")
            .textures[self.current_output]
    }

    fn current_output_view(&self) -> &wgpu::TextureView {
        &self
            .output_buffers
            .as_ref()
            .expect("output buffers initialized")
            .views[self.current_output]
    }

    pub fn recall_staging(&mut self) {
        self.staging_pool.recall();
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_nv12_planes(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<(u32, u32, wgpu::Buffer), YuvConversionError> {
        let (effective_width, effective_height, downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        if downscaled {
            return Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "resolution",
                value: width.max(height),
                max: MAX_TEXTURE_WIDTH
                    .min(self.gpu_max_texture_size)
                    .max(MAX_TEXTURE_HEIGHT.min(self.gpu_max_texture_size)),
            });
        }
        let half_width = width.div_ceil(2);
        let half_height = height.div_ceil(2);
        let uv_row_bytes =
            half_width
                .checked_mul(2)
                .ok_or(YuvConversionError::DimensionExceedsLimit {
                    dimension: "width",
                    value: width,
                    max: MAX_TEXTURE_WIDTH,
                })?;

        let (y_layout, off) = plan_staged_plane(0, y_data.len(), width, height, y_stride, "Y")?;
        let (uv_layout, end) = plan_staged_plane(
            off,
            uv_data.len(),
            uv_row_bytes,
            half_height,
            uv_stride,
            "UV",
        )?;
        let staging_size = end
            .checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
            .ok_or(YuvConversionError::PlaneSizeMismatch {
                plane: "UV",
                expected: usize::MAX,
                actual: uv_data.len(),
            })?
            .max(wgpu::COPY_BUFFER_ALIGNMENT);
        if staging_size > device.limits().max_buffer_size {
            return Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "buffer_size",
                value: width.max(height),
                max: self.gpu_max_texture_size,
            });
        }

        self.ensure_nv12_planes(device, effective_width, effective_height);

        let staging = self
            .staging_pool
            .acquire(device, staging_size, "NV12 Upload Staging Buffer");
        self.staging_pool
            .write_mapped(&staging, staging_size, |mapped| {
                let y_start = y_layout.offset as usize;
                let y_end = y_start + y_layout.stage_bytes as usize;
                copy_plane_into_mapped(&mut mapped[y_start..y_end], y_data, y_layout);
                let uv_start = uv_layout.offset as usize;
                let uv_end = uv_start + uv_layout.stage_bytes as usize;
                copy_plane_into_mapped(&mut mapped[uv_start..uv_end], uv_data, uv_layout);
            })?;

        let (y_texture, _) = self.y_plane.as_ref().expect("y plane");
        let (uv_texture, _) = self.uv_plane.as_ref().expect("uv plane");
        copy_staged_plane_to_texture(encoder, &staging, y_texture, y_layout, width);
        copy_staged_plane_to_texture(encoder, &staging, uv_texture, uv_layout, half_width);
        Ok((effective_width, effective_height, staging))
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_yuv420p_planes(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<(u32, u32, wgpu::Buffer), YuvConversionError> {
        let (effective_width, effective_height, downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        if downscaled {
            return Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "resolution",
                value: width.max(height),
                max: MAX_TEXTURE_WIDTH
                    .min(self.gpu_max_texture_size)
                    .max(MAX_TEXTURE_HEIGHT.min(self.gpu_max_texture_size)),
            });
        }
        let half_width = width.div_ceil(2);
        let half_height = height.div_ceil(2);

        let (y_layout, off) = plan_staged_plane(0, y_data.len(), width, height, y_stride, "Y")?;
        let (u_layout, off) =
            plan_staged_plane(off, u_data.len(), half_width, half_height, uv_stride, "U")?;
        let (v_layout, end) =
            plan_staged_plane(off, v_data.len(), half_width, half_height, uv_stride, "V")?;
        let staging_size = end
            .checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
            .ok_or(YuvConversionError::PlaneSizeMismatch {
                plane: "V",
                expected: usize::MAX,
                actual: v_data.len(),
            })?
            .max(wgpu::COPY_BUFFER_ALIGNMENT);
        if staging_size > device.limits().max_buffer_size {
            return Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "buffer_size",
                value: width.max(height),
                max: self.gpu_max_texture_size,
            });
        }

        self.ensure_yuv420p_planes(device, effective_width, effective_height);

        let staging =
            self.staging_pool
                .acquire(device, staging_size, "YUV420P Upload Staging Buffer");
        self.staging_pool
            .write_mapped(&staging, staging_size, |mapped| {
                let y_start = y_layout.offset as usize;
                let y_end = y_start + y_layout.stage_bytes as usize;
                copy_plane_into_mapped(&mut mapped[y_start..y_end], y_data, y_layout);
                let u_start = u_layout.offset as usize;
                let u_end = u_start + u_layout.stage_bytes as usize;
                copy_plane_into_mapped(&mut mapped[u_start..u_end], u_data, u_layout);
                let v_start = v_layout.offset as usize;
                let v_end = v_start + v_layout.stage_bytes as usize;
                copy_plane_into_mapped(&mut mapped[v_start..v_end], v_data, v_layout);
            })?;

        let (y_texture, _) = self.y_plane.as_ref().expect("y plane");
        let (u_texture, _) = self.u_plane.as_ref().expect("u plane");
        let (v_texture, _) = self.v_plane.as_ref().expect("v plane");
        copy_staged_plane_to_texture(encoder, &staging, y_texture, y_layout, width);
        copy_staged_plane_to_texture(encoder, &staging, u_texture, u_layout, half_width);
        copy_staged_plane_to_texture(encoder, &staging, v_texture, v_layout, half_width);
        Ok((effective_width, effective_height, staging))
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
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("NV12 Conversion Encoder"),
        });
        let staging = self.convert_nv12_to_encoder_inner(
            device,
            &mut encoder,
            y_data,
            uv_data,
            width,
            height,
            y_stride,
            uv_stride,
        )?;
        queue.submit(std::iter::once(encoder.finish()));
        self.staging_pool.recall_buffer(staging);
        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    fn convert_nv12_to_encoder_inner(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<wgpu::Buffer, YuvConversionError> {
        let (effective_width, effective_height, staging) = self.upload_nv12_planes(
            device, encoder, y_data, uv_data, width, height, y_stride, uv_stride,
        )?;
        self.ensure_output_buffers(device, effective_width, effective_height);
        self.swap_output_buffer();

        let output_index = self.current_output;
        let (_, y_view) = self.y_plane.as_ref().expect("y plane");
        let (_, uv_view) = self.uv_plane.as_ref().expect("uv plane");
        let output_views = &self.output_buffers.as_ref().expect("output buffers").views;
        let bind_group = self.bind_group_cache.get_or_create_nv12(
            device,
            &self.pipelines.nv12_bind_group_layout,
            y_view,
            uv_view,
            &output_views[output_index],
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
            compute_pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }

        Ok(staging)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_to_encoder(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let staging = self.convert_nv12_to_encoder_inner(
            device, encoder, y_data, uv_data, width, height, y_stride, uv_stride,
        )?;
        self.staging_pool.finish_upload(staging);
        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_nv12_into(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        uv_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        target: &wgpu::TextureView,
    ) -> Result<(), YuvConversionError> {
        let (_, _, staging) = self.upload_nv12_planes(
            device, encoder, y_data, uv_data, width, height, y_stride, uv_stride,
        )?;
        self.staging_pool.finish_upload(staging);

        let (_, y_view) = self.y_plane.as_ref().expect("y plane");
        let (_, uv_view) = self.uv_plane.as_ref().expect("uv plane");
        let bind_group = self.bind_group_cache.get_or_create_nv12_for_target(
            device,
            &self.pipelines.nv12_bind_group_layout,
            y_view,
            uv_view,
            target,
            width,
            height,
        );

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("NV12 Conversion Pass (Direct Target)"),
                ..Default::default()
            });
            compute_pass.set_pipeline(self.pipelines.nv12.get(self.matrix));
            compute_pass.set_bind_group(0, bind_group, &[]);
            compute_pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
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
        self.ensure_output_buffers(device, effective_width, effective_height);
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
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("YUV420P Conversion Encoder"),
        });
        let staging = self.convert_yuv420p_to_encoder_inner(
            device,
            &mut encoder,
            y_data,
            u_data,
            v_data,
            width,
            height,
            y_stride,
            uv_stride,
        )?;
        queue.submit(std::iter::once(encoder.finish()));
        self.staging_pool.recall_buffer(staging);
        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    fn convert_yuv420p_to_encoder_inner(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<wgpu::Buffer, YuvConversionError> {
        let (effective_width, effective_height, staging) = self.upload_yuv420p_planes(
            device, encoder, y_data, u_data, v_data, width, height, y_stride, uv_stride,
        )?;
        self.ensure_output_buffers(device, effective_width, effective_height);
        self.swap_output_buffer();

        let output_index = self.current_output;
        let (_, y_view) = self.y_plane.as_ref().expect("y plane");
        let (_, u_view) = self.u_plane.as_ref().expect("u plane");
        let (_, v_view) = self.v_plane.as_ref().expect("v plane");
        let output_views = &self.output_buffers.as_ref().expect("output buffers").views;
        let bind_group = self.bind_group_cache.get_or_create_yuv420p(
            device,
            &self.pipelines.yuv420p_bind_group_layout,
            y_view,
            u_view,
            v_view,
            &output_views[output_index],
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

        Ok(staging)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_yuv420p_to_encoder(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Result<&wgpu::TextureView, YuvConversionError> {
        let staging = self.convert_yuv420p_to_encoder_inner(
            device, encoder, y_data, u_data, v_data, width, height, y_stride, uv_stride,
        )?;
        self.staging_pool.finish_upload(staging);
        Ok(self.current_output_view())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_yuv420p_into(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        y_data: &[u8],
        u_data: &[u8],
        v_data: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        target: &wgpu::TextureView,
    ) -> Result<(), YuvConversionError> {
        let (_, _, staging) = self.upload_yuv420p_planes(
            device, encoder, y_data, u_data, v_data, width, height, y_stride, uv_stride,
        )?;
        self.staging_pool.finish_upload(staging);

        let (_, y_view) = self.y_plane.as_ref().expect("y plane");
        let (_, u_view) = self.u_plane.as_ref().expect("u plane");
        let (_, v_view) = self.v_plane.as_ref().expect("v plane");
        let bind_group = self.bind_group_cache.get_or_create_yuv420p_for_target(
            device,
            &self.pipelines.yuv420p_bind_group_layout,
            y_view,
            u_view,
            v_view,
            target,
            width,
            height,
        );

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("YUV420P Conversion Pass (Direct Target)"),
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
        self.ensure_nv12_planes(wgpu_device, effective_width, effective_height);
        self.ensure_output_buffers(wgpu_device, effective_width, effective_height);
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

        let (y_texture, y_view) = self.y_plane.as_ref().expect("y plane");
        let (uv_texture, uv_view) = self.uv_plane.as_ref().expect("uv plane");

        upload_plane_with_stride(queue, y_texture, &y_data_vec, width, height, y_stride, "Y")?;

        let half_height = height / 2;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: uv_texture,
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
                    resource: wgpu::BindingResource::TextureView(y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(uv_view),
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
        self.ensure_output_buffers(device, effective_width, effective_height);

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
        let (effective_width, effective_height, downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        if downscaled {
            return Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "resolution",
                value: width.max(height),
                max: MAX_TEXTURE_WIDTH
                    .min(self.gpu_max_texture_size)
                    .max(MAX_TEXTURE_HEIGHT.min(self.gpu_max_texture_size)),
            });
        }
        let half_height = height.div_ceil(2);
        let uv_row_bytes =
            width
                .div_ceil(2)
                .checked_mul(2)
                .ok_or(YuvConversionError::DimensionExceedsLimit {
                    dimension: "width",
                    value: width,
                    max: MAX_TEXTURE_WIDTH,
                })?;
        validate_plane_slice(y_data.len(), width, height, y_stride, "Y")?;
        validate_plane_slice(uv_data.len(), uv_row_bytes, half_height, uv_stride, "UV")?;

        self.ensure_output_buffers(device, effective_width, effective_height);
        self.swap_output_buffer();

        let byte_len = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|px| px.checked_mul(4))
            .ok_or(YuvConversionError::DimensionExceedsLimit {
                dimension: "resolution",
                value: width.max(height),
                max: MAX_TEXTURE_WIDTH,
            })?;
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
        let (effective_width, effective_height, downscaled) =
            validate_dimensions(width, height, self.gpu_max_texture_size)?;
        if downscaled {
            return Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "resolution",
                value: width.max(height),
                max: MAX_TEXTURE_WIDTH
                    .min(self.gpu_max_texture_size)
                    .max(MAX_TEXTURE_HEIGHT.min(self.gpu_max_texture_size)),
            });
        }
        let half_width = width.div_ceil(2);
        let half_height = height.div_ceil(2);
        validate_plane_slice(y_data.len(), width, height, y_stride, "Y")?;
        validate_plane_slice(u_data.len(), half_width, half_height, uv_stride, "U")?;
        validate_plane_slice(v_data.len(), half_width, half_height, uv_stride, "V")?;

        self.ensure_output_buffers(device, effective_width, effective_height);
        self.swap_output_buffer();

        let byte_len = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|px| px.checked_mul(4))
            .ok_or(YuvConversionError::DimensionExceedsLimit {
                dimension: "resolution",
                value: width.max(height),
                max: MAX_TEXTURE_WIDTH,
            })?;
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
        self.output_buffers
            .as_ref()
            .map(|out| &out.textures[self.current_output])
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

#[cfg(test)]
mod upload_equivalence_tests {
    use super::*;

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

    fn create_target_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Equivalence Target"),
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
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let padded = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Equivalence Readback"),
            size: u64::from(padded) * u64::from(height),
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
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::PollType::Wait).expect("poll");
        rx.recv().expect("recv").expect("map");
        let mapped = buffer.slice(..).get_mapped_range();
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height as usize {
            let start = row * padded as usize;
            out.extend_from_slice(&mapped[start..start + width as usize * 4]);
        }
        drop(mapped);
        buffer.unmap();
        out
    }

    fn make_pattern(
        width: u32,
        height: u32,
        y_stride: u32,
        u_stride: u32,
        seed: u32,
        full_range: bool,
    ) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let half_w = width.div_ceil(2);
        let half_h = height.div_ceil(2);
        let mut y = vec![0xA5u8; y_stride as usize * height as usize];
        for row in 0..height {
            for col in 0..width {
                let raw = ((row
                    .wrapping_mul(37)
                    .wrapping_add(col.wrapping_mul(17))
                    .wrapping_add(seed.wrapping_mul(53)))
                    & 0xFF) as u8;
                let val = if full_range {
                    raw
                } else {
                    16 + ((u16::from(raw) * 219) / 255) as u8
                };
                y[row as usize * y_stride as usize + col as usize] = val;
            }
        }
        let mut u = vec![0x5Au8; u_stride as usize * half_h as usize];
        let mut v = vec![0x3Cu8; u_stride as usize * half_h as usize];
        let uv_stride = u_stride * 2;
        let mut uv = vec![0xC3u8; uv_stride as usize * half_h as usize];
        for row in 0..half_h {
            for col in 0..half_w {
                let raw_u = ((row
                    .wrapping_mul(29)
                    .wrapping_add(col.wrapping_mul(43))
                    .wrapping_add(seed.wrapping_mul(11)))
                    & 0xFF) as u8;
                let raw_v = ((row
                    .wrapping_mul(61)
                    .wrapping_add(col.wrapping_mul(19))
                    .wrapping_add(seed.wrapping_mul(71)))
                    & 0xFF) as u8;
                let u_val = if full_range {
                    raw_u
                } else {
                    16 + ((u16::from(raw_u) * 224) / 255) as u8
                };
                let v_val = if full_range {
                    raw_v
                } else {
                    16 + ((u16::from(raw_v) * 224) / 255) as u8
                };
                u[row as usize * u_stride as usize + col as usize] = u_val;
                v[row as usize * u_stride as usize + col as usize] = v_val;
                let uv_idx = row as usize * uv_stride as usize + col as usize * 2;
                uv[uv_idx] = u_val;
                uv[uv_idx + 1] = v_val;
            }
        }
        (y, u, v, uv)
    }

    #[allow(clippy::too_many_arguments)]
    fn reference_write_texture_yuv420p(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &YuvConverterPipelines,
        matrix: YuvMatrix,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Vec<u8> {
        let alloc_w = align_dimension(width);
        let alloc_h = align_dimension(height);
        let (y_tex, y_view) = YuvToRgbaConverter::create_y_texture(device, alloc_w, alloc_h);
        let (u_tex, u_view) = YuvToRgbaConverter::create_u_texture(device, alloc_w, alloc_h);
        let (v_tex, v_view) = YuvToRgbaConverter::create_v_texture(device, alloc_w, alloc_h);
        let ([out_tex, _], [out_view, _]) =
            YuvToRgbaConverter::create_output_textures(device, alloc_w, alloc_h);

        let half_w = width.div_ceil(2);
        let half_h = height.div_ceil(2);
        for (tex, data, w, h, stride) in [
            (&y_tex, y, width, height, y_stride),
            (&u_tex, u, half_w, half_h, uv_stride),
            (&v_tex, v, half_w, half_h, uv_stride),
        ] {
            queue.write_texture(
                tex.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Ref YUV420P BG"),
            layout: &pipelines.yuv420p_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&u_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&v_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&out_view),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipelines.yuv420p.get(matrix));
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(
                width.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                height.div_ceil(YUV420P_PIXELS_PER_WORKGROUP),
                1,
            );
        }
        queue.submit(std::iter::once(encoder.finish()));
        read_rgba(device, queue, &out_tex, width, height)
    }

    #[allow(clippy::too_many_arguments)]
    fn reference_write_texture_nv12(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &YuvConverterPipelines,
        matrix: YuvMatrix,
        y: &[u8],
        uv: &[u8],
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Vec<u8> {
        let alloc_w = align_dimension(width);
        let alloc_h = align_dimension(height);
        let (y_tex, y_view) = YuvToRgbaConverter::create_y_texture(device, alloc_w, alloc_h);
        let (uv_tex, uv_view) = YuvToRgbaConverter::create_uv_texture(device, alloc_w, alloc_h);
        let ([out_tex, _], [out_view, _]) =
            YuvToRgbaConverter::create_output_textures(device, alloc_w, alloc_h);

        let half_w = width.div_ceil(2);
        let half_h = height.div_ceil(2);
        queue.write_texture(
            y_tex.as_image_copy(),
            y,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(y_stride),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            uv_tex.as_image_copy(),
            uv,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(uv_stride),
                rows_per_image: Some(half_h),
            },
            wgpu::Extent3d {
                width: half_w,
                height: half_h,
                depth_or_array_layers: 1,
            },
        );

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Ref NV12 BG"),
            layout: &pipelines.nv12_bind_group_layout,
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
                    resource: wgpu::BindingResource::TextureView(&out_view),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipelines.nv12.get(matrix));
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
        queue.submit(std::iter::once(encoder.finish()));
        read_rgba(device, queue, &out_tex, width, height)
    }

    #[test]
    fn direct_target_and_staged_upload_match_write_texture_bit_identically() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let pipelines = Arc::new(YuvConverterPipelines::new(&device));
        let mut direct_converter =
            YuvToRgbaConverter::new_with_shared_pipelines(&device, Arc::clone(&pipelines));
        let mut legacy_converter =
            YuvToRgbaConverter::new_with_shared_pipelines(&device, Arc::clone(&pipelines));

        let cases: &[(u32, u32, u32, u32)] = &[
            (13, 9, 13, 7),
            (65, 37, 79, 45),
            (640, 360, 768, 384),
            (1920, 1080, 1920, 960),
            (3774, 1912, 3840, 1920),
        ];

        for &(width, height, y_stride, u_stride) in cases {
            let uv_stride = u_stride * 2;
            let target = create_target_texture(&device, width, height);
            let target_view = target.create_view(&Default::default());

            for matrix in [YuvMatrix::Bt601, YuvMatrix::Bt709] {
                direct_converter.set_matrix(matrix);
                legacy_converter.set_matrix(matrix);

                for full_range in [false, true] {
                    let seed = width ^ height ^ u32::from(full_range) ^ (matrix as u32);
                    let (y, u, v, uv) =
                        make_pattern(width, height, y_stride, u_stride, seed, full_range);

                    let ref_yuv420p = reference_write_texture_yuv420p(
                        &device, &queue, &pipelines, matrix, &y, &u, &v, width, height, y_stride,
                        u_stride,
                    );
                    direct_converter.recall_staging();
                    let mut encoder = device.create_command_encoder(&Default::default());
                    direct_converter
                        .convert_yuv420p_into(
                            &device,
                            &mut encoder,
                            &y,
                            &u,
                            &v,
                            width,
                            height,
                            y_stride,
                            u_stride,
                            &target_view,
                        )
                        .expect("convert_yuv420p_into");
                    queue.submit(std::iter::once(encoder.finish()));
                    assert!(
                        direct_converter.output_texture().is_none(),
                        "direct target path must not allocate internal output textures"
                    );
                    let actual_direct = read_rgba(&device, &queue, &target, width, height);
                    assert_eq!(
                        actual_direct, ref_yuv420p,
                        "YUV420P direct mismatch {width}x{height} {matrix:?} full_range={full_range}"
                    );

                    legacy_converter
                        .convert_yuv420p(
                            &device, &queue, &y, &u, &v, width, height, y_stride, u_stride,
                        )
                        .expect("convert_yuv420p");
                    let actual_legacy = read_rgba(
                        &device,
                        &queue,
                        legacy_converter.output_texture().unwrap(),
                        width,
                        height,
                    );
                    assert_eq!(
                        actual_legacy, ref_yuv420p,
                        "YUV420P legacy mismatch {width}x{height} {matrix:?} full_range={full_range}"
                    );

                    let ref_nv12 = reference_write_texture_nv12(
                        &device, &queue, &pipelines, matrix, &y, &uv, width, height, y_stride,
                        uv_stride,
                    );
                    direct_converter.recall_staging();
                    let mut encoder = device.create_command_encoder(&Default::default());
                    direct_converter
                        .convert_nv12_into(
                            &device,
                            &mut encoder,
                            &y,
                            &uv,
                            width,
                            height,
                            y_stride,
                            uv_stride,
                            &target_view,
                        )
                        .expect("convert_nv12_into");
                    queue.submit(std::iter::once(encoder.finish()));
                    let actual_nv12_direct = read_rgba(&device, &queue, &target, width, height);
                    assert_eq!(
                        actual_nv12_direct, ref_nv12,
                        "NV12 direct mismatch {width}x{height} {matrix:?} full_range={full_range}"
                    );

                    legacy_converter
                        .convert_nv12(&device, &queue, &y, &uv, width, height, y_stride, uv_stride)
                        .expect("convert_nv12");
                    let actual_nv12_legacy = read_rgba(
                        &device,
                        &queue,
                        legacy_converter.output_texture().unwrap(),
                        width,
                        height,
                    );
                    assert_eq!(
                        actual_nv12_legacy, ref_nv12,
                        "NV12 legacy mismatch {width}x{height} {matrix:?} full_range={full_range}"
                    );
                }
            }
        }
    }

    #[test]
    fn consecutive_frames_and_dynamic_resize_transitions_stay_bit_identical() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let pipelines = Arc::new(YuvConverterPipelines::new(&device));
        let mut converter =
            YuvToRgbaConverter::new_with_shared_pipelines(&device, Arc::clone(&pipelines));

        let sequence: &[(u32, u32, u32, u32)] = &[
            (640, 360, 640, 320),
            (640, 360, 768, 384),
            (1920, 1080, 1920, 960),
            (1920, 1080, 2048, 1024),
            (320, 180, 333, 173),
            (320, 180, 320, 160),
            (1920, 1080, 1952, 976),
        ];

        for (step, &(width, height, y_stride, u_stride)) in sequence.iter().enumerate() {
            let targets = [
                create_target_texture(&device, width, height),
                create_target_texture(&device, width, height),
            ];
            let views = [
                targets[0].create_view(&Default::default()),
                targets[1].create_view(&Default::default()),
            ];

            for frame_idx in 0..4u32 {
                let slot = (frame_idx as usize) % 2;
                let seed = (step as u32) * 100 + frame_idx;
                let (y, u, v, _uv) = make_pattern(width, height, y_stride, u_stride, seed, false);
                let expected = reference_write_texture_yuv420p(
                    &device,
                    &queue,
                    &pipelines,
                    YuvMatrix::Bt709,
                    &y,
                    &u,
                    &v,
                    width,
                    height,
                    y_stride,
                    u_stride,
                );

                converter.set_matrix(YuvMatrix::Bt709);
                converter.recall_staging();
                let mut encoder = device.create_command_encoder(&Default::default());
                converter
                    .convert_yuv420p_into(
                        &device,
                        &mut encoder,
                        &y,
                        &u,
                        &v,
                        width,
                        height,
                        y_stride,
                        u_stride,
                        &views[slot],
                    )
                    .expect("convert_yuv420p_into");
                queue.submit(std::iter::once(encoder.finish()));

                let actual = read_rgba(&device, &queue, &targets[slot], width, height);
                assert_eq!(
                    actual, expected,
                    "step {step} frame {frame_idx} {width}x{height}"
                );
            }
        }
    }

    #[test]
    fn concurrent_workers_sharing_device_and_queue_are_bit_identical() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let pipelines = Arc::new(YuvConverterPipelines::new(&device));
        let width = 320u32;
        let height = 180u32;
        let y_stride = 384u32;
        let u_stride = 192u32;

        let expected_per_thread: Vec<Vec<Vec<u8>>> = (0..4u32)
            .map(|tid| {
                (0..12u32)
                    .map(|frame| {
                        let (y, u, v, _) = make_pattern(
                            width,
                            height,
                            y_stride,
                            u_stride,
                            tid * 100 + frame,
                            false,
                        );
                        reference_write_texture_yuv420p(
                            &device,
                            &queue,
                            &pipelines,
                            YuvMatrix::Bt709,
                            &y,
                            &u,
                            &v,
                            width,
                            height,
                            y_stride,
                            u_stride,
                        )
                    })
                    .collect()
            })
            .collect();

        let barrier = Arc::new(std::sync::Barrier::new(4));
        let handles: Vec<_> = (0..4u32)
            .map(|tid| {
                let device = device.clone();
                let queue = queue.clone();
                let pipelines = Arc::clone(&pipelines);
                let expected = expected_per_thread[tid as usize].clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let mut converter =
                        YuvToRgbaConverter::new_with_shared_pipelines(&device, pipelines);
                    converter.set_matrix(YuvMatrix::Bt709);
                    let targets = [
                        create_target_texture(&device, width, height),
                        create_target_texture(&device, width, height),
                    ];
                    let views = [
                        targets[0].create_view(&Default::default()),
                        targets[1].create_view(&Default::default()),
                    ];
                    barrier.wait();
                    for (frame_idx, expected_rgba) in expected.iter().enumerate() {
                        let slot = frame_idx % 2;
                        let (y, u, v, _) = make_pattern(
                            width,
                            height,
                            y_stride,
                            u_stride,
                            tid * 100 + frame_idx as u32,
                            false,
                        );
                        converter.recall_staging();
                        let mut encoder = device.create_command_encoder(&Default::default());
                        converter
                            .convert_yuv420p_into(
                                &device,
                                &mut encoder,
                                &y,
                                &u,
                                &v,
                                width,
                                height,
                                y_stride,
                                u_stride,
                                &views[slot],
                            )
                            .expect("concurrent convert_yuv420p_into");
                        queue.submit(std::iter::once(encoder.finish()));
                        let actual = read_rgba(&device, &queue, &targets[slot], width, height);
                        assert_eq!(actual, *expected_rgba, "thread {tid} frame {frame_idx}");
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("worker thread panicked");
        }
    }

    #[test]
    fn hostile_inputs_and_overflows_return_errors_cleanly() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let mut converter = YuvToRgbaConverter::new(&device);
        let target = create_target_texture(&device, 16, 16);
        let target_view = target.create_view(&Default::default());

        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(matches!(
            converter.convert_yuv420p_into(
                &device,
                &mut encoder,
                &[],
                &[],
                &[],
                0,
                16,
                16,
                8,
                &target_view
            ),
            Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "width",
                ..
            })
        ));
        assert!(matches!(
            converter.convert_nv12_into(
                &device,
                &mut encoder,
                &[],
                &[],
                16,
                0,
                16,
                16,
                &target_view
            ),
            Err(YuvConversionError::DimensionExceedsLimit {
                dimension: "height",
                ..
            })
        ));
        assert!(matches!(
            converter.convert_yuv420p_into(
                &device,
                &mut encoder,
                &[0u8; 64],
                &[0u8; 16],
                &[0u8; 16],
                16,
                16,
                0x1000_0000,
                8,
                &target_view
            ),
            Err(YuvConversionError::PlaneSizeMismatch { plane: "Y", .. })
        ));
        assert!(matches!(
            converter.convert_nv12_into(
                &device,
                &mut encoder,
                &[0u8; 256],
                &[0u8; 128],
                16,
                16,
                16,
                0x2000_0000,
                &target_view
            ),
            Err(YuvConversionError::PlaneSizeMismatch { plane: "UV", .. })
        ));
        assert!(matches!(
            converter.convert_yuv420p_into(
                &device,
                &mut encoder,
                &[0u8; 256],
                &[0u8; 64],
                &[0u8; 64],
                16,
                16,
                15,
                8,
                &target_view
            ),
            Err(YuvConversionError::PlaneStrideTooSmall { plane: "Y", .. })
        ));
        assert!(matches!(
            converter.convert_yuv420p_into(
                &device,
                &mut encoder,
                &[0u8; 256],
                &[0u8; 64],
                &[0u8; 64],
                16384,
                8192,
                16384,
                8192,
                &target_view
            ),
            Err(YuvConversionError::DimensionExceedsLimit { .. })
        ));
        assert!(matches!(
            converter.convert_nv12(&device, &queue, &[0u8; 64], &[0u8; 32], 16, 16, 16, 16),
            Err(YuvConversionError::PlaneSizeMismatch { plane: "Y", .. })
        ));
        assert!(matches!(
            converter.convert_nv12_cpu(
                &device, &queue, &[0u8; 64], &[0u8; 32], 16384, 8192, 16384, 16384
            ),
            Err(YuvConversionError::DimensionExceedsLimit { .. })
        ));
        assert!(matches!(
            converter.convert_yuv420p_cpu(
                &device, &queue, &[0u8; 64], &[0u8; 16], &[0u8; 16], 16384, 8192, 16384, 8192
            ),
            Err(YuvConversionError::DimensionExceedsLimit { .. })
        ));
    }

    #[test]
    fn destroyed_device_returns_staging_map_error_without_panicking() {
        let Some((device, queue)) = device() else {
            return;
        };
        device.on_uncaptured_error(Box::new(|_| {}));
        let mut converter = YuvToRgbaConverter::new(&device);
        let target = create_target_texture(&device, 16, 16);
        let target_view = target.create_view(&Default::default());
        let (y, u, v, uv) = make_pattern(16, 16, 16, 8, 1, false);

        let mut encoder = device.create_command_encoder(&Default::default());
        converter
            .convert_yuv420p_into(
                &device,
                &mut encoder,
                &y,
                &u,
                &v,
                16,
                16,
                16,
                8,
                &target_view,
            )
            .expect("initial conversion");
        queue.submit(std::iter::once(encoder.finish()));
        converter.recall_staging();
        let _ = device.poll(wgpu::PollType::Wait);

        device.destroy();
        let _ = device.poll(wgpu::PollType::Wait);

        let mut enc1 = device.create_command_encoder(&Default::default());
        assert!(matches!(
            converter.convert_yuv420p_into(
                &device,
                &mut enc1,
                &y,
                &u,
                &v,
                16,
                16,
                16,
                8,
                &target_view
            ),
            Err(YuvConversionError::StagingMapFailed)
        ));

        let mut enc2 = device.create_command_encoder(&Default::default());
        assert!(matches!(
            converter.convert_nv12_into(&device, &mut enc2, &y, &uv, 16, 16, 16, 16, &target_view),
            Err(YuvConversionError::StagingMapFailed)
        ));
    }
}
