pub const MAX_CACHED_D3D11_INTEROP_ENTRIES: usize = 32;

#[derive(Debug)]
pub enum D3DTextureError {
    NoD3D12Device,
    TextureCreationFailed(String),
    SharedHandleFailed(String),
    WgpuImportFailed(String),
    UnsupportedFormat,
    DeviceMismatch,
    OpenSharedHandleFailed(String),
    HalTextureCreationFailed(String),
    #[cfg(not(target_os = "windows"))]
    NotSupported,
}

impl std::fmt::Display for D3DTextureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoD3D12Device => write!(f, "No D3D12 device available"),
            Self::TextureCreationFailed(e) => write!(f, "Failed to create D3D texture: {e}"),
            Self::SharedHandleFailed(e) => write!(f, "Failed to create shared handle: {e}"),
            Self::WgpuImportFailed(e) => write!(f, "Failed to import texture to wgpu: {e}"),
            Self::UnsupportedFormat => write!(f, "Unsupported pixel format for zero-copy"),
            Self::DeviceMismatch => write!(f, "D3D11 and D3D12 device mismatch"),
            Self::OpenSharedHandleFailed(e) => write!(f, "Failed to open shared handle: {e}"),
            Self::HalTextureCreationFailed(e) => write!(f, "Failed to create HAL texture: {e}"),
            #[cfg(not(target_os = "windows"))]
            Self::NotSupported => write!(f, "D3D textures are only supported on Windows"),
        }
    }
}

impl std::error::Error for D3DTextureError {}

#[cfg(any(target_os = "windows", test))]
pub(crate) struct StagingMapGuard<F: FnOnce()> {
    unmap: Option<F>,
}

#[cfg(any(target_os = "windows", test))]
impl<F: FnOnce()> StagingMapGuard<F> {
    pub(crate) fn new(unmap: F) -> Self {
        Self { unmap: Some(unmap) }
    }
}

#[cfg(any(target_os = "windows", test))]
impl<F: FnOnce()> Drop for StagingMapGuard<F> {
    fn drop(&mut self) {
        if let Some(unmap) = self.unmap.take() {
            unmap();
        }
    }
}

#[cfg(any(target_os = "windows", test))]
mod interop_pool {
    use super::MAX_CACHED_D3D11_INTEROP_ENTRIES;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) struct Nv12ImportKey {
        pub y_handle: isize,
        pub uv_handle: isize,
        pub width: u32,
        pub height: u32,
    }

    pub(crate) struct PoolEntry<V, B> {
        pub key: Nv12ImportKey,
        pub planes: V,
        pub bind_groups: [Option<B>; 2],
        pub last_used: u64,
    }

    impl<V, B> PoolEntry<V, B> {
        pub(crate) fn get_or_create_bind_group(
            &mut self,
            output_slot: usize,
            is_valid: impl FnOnce(&B) -> bool,
            create: impl FnOnce(&V) -> B,
        ) -> &B {
            let slot = output_slot % 2;
            let needs_create = self.bind_groups[slot]
                .as_ref()
                .is_none_or(|cached| !is_valid(cached));

            if needs_create {
                let bind_group = create(&self.planes);
                self.bind_groups[slot] = Some(bind_group);
            }

            self.bind_groups[slot]
                .as_ref()
                .expect("bind group just populated")
        }
    }

    pub(crate) struct Nv12InteropPool<V, B> {
        entries: Vec<PoolEntry<V, B>>,
        capacity: usize,
        use_counter: u64,
        cached_output_dims: (u32, u32),
    }

    impl<V, B> Nv12InteropPool<V, B> {
        pub(crate) fn new() -> Self {
            Self::with_capacity_inner(MAX_CACHED_D3D11_INTEROP_ENTRIES)
        }

        fn with_capacity_inner(capacity: usize) -> Self {
            let capacity = capacity.max(1);
            Self {
                entries: Vec::with_capacity(capacity),
                capacity,
                use_counter: 0,
                cached_output_dims: (0, 0),
            }
        }

        #[cfg(test)]
        pub(crate) fn with_capacity(capacity: usize) -> Self {
            Self::with_capacity_inner(capacity)
        }

        #[cfg(test)]
        pub(crate) fn len(&self) -> usize {
            self.entries.len()
        }

        #[cfg(test)]
        pub(crate) fn contains_key(&self, key: Nv12ImportKey) -> bool {
            self.entries.iter().any(|entry| entry.key == key)
        }

        /// Drops the output views the bind groups hold; the plane imports stay.
        pub(crate) fn clear_bind_groups(&mut self) {
            for entry in &mut self.entries {
                entry.bind_groups = [None, None];
            }
        }

        pub(crate) fn sync_output_dimensions(&mut self, output_width: u32, output_height: u32) {
            let dims = (output_width, output_height);
            if self.cached_output_dims != dims {
                self.clear_bind_groups();
                self.cached_output_dims = dims;
            }
        }

        pub(crate) fn get_or_insert<E>(
            &mut self,
            key: Nv12ImportKey,
            mut is_valid: impl FnMut(&V) -> bool,
            create: impl FnOnce() -> Result<V, E>,
        ) -> Result<&mut PoolEntry<V, B>, E> {
            if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
                if is_valid(&self.entries[index].planes) {
                    self.use_counter = self.use_counter.wrapping_add(1);
                    let tick = self.use_counter;
                    let entry = &mut self.entries[index];
                    entry.last_used = tick;
                    return Ok(entry);
                }
                self.entries.swap_remove(index);
            }

            let planes = create()?;

            // One live OS handle pair cannot simultaneously back two different sizes, so drop any
            // entry still caching those numeric handles from a prior resolution before inserting.
            self.entries.retain(|entry| {
                !(entry.key.y_handle == key.y_handle && entry.key.uv_handle == key.uv_handle)
            });

            if self.entries.len() >= self.capacity
                && let Some(oldest_index) = self
                    .entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(index, _)| index)
            {
                self.entries.swap_remove(oldest_index);
            }

            self.use_counter = self.use_counter.wrapping_add(1);
            let tick = self.use_counter;
            self.entries.push(PoolEntry {
                key,
                planes,
                bind_groups: [None, None],
                last_used: tick,
            });

            Ok(self.entries.last_mut().expect("entry just pushed"))
        }

        pub(crate) fn clear(&mut self) {
            self.entries.clear();
            self.cached_output_dims = (0, 0);
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::D3DTextureError;
    use super::interop_pool::{Nv12ImportKey, Nv12InteropPool};
    use std::sync::atomic::{AtomicBool, Ordering};
    use wgpu_hal::api::Dx12 as dx12;
    use windows::{
        Win32::{
            Foundation::{
                CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
            },
            Graphics::{
                Direct3D11::{
                    D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
                    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Texture2D,
                },
                Dxgi::Common::{
                    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12,
                    DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
                },
            },
            System::Threading::GetCurrentProcess,
        },
        core::Interface,
    };

    pub struct D3DTextureCache {
        d3d11_device: ID3D11Device,
    }

    impl D3DTextureCache {
        pub fn new(d3d11_device: ID3D11Device) -> Self {
            Self { d3d11_device }
        }

        pub fn d3d11_device(&self) -> &ID3D11Device {
            &self.d3d11_device
        }

        pub fn create_shared_texture(
            &self,
            width: u32,
            height: u32,
            format: DXGI_FORMAT,
        ) -> Result<SharedD3D11Texture, D3DTextureError> {
            SharedD3D11Texture::create(&self.d3d11_device, width, height, format)
        }
    }

    pub struct SharedD3D11Texture {
        pub texture: ID3D11Texture2D,
        pub width: u32,
        pub height: u32,
        pub format: DXGI_FORMAT,
    }

    impl SharedD3D11Texture {
        pub fn create_nv12(
            device: &ID3D11Device,
            width: u32,
            height: u32,
        ) -> Result<Self, D3DTextureError> {
            Self::create(device, width, height, DXGI_FORMAT_NV12)
        }

        pub fn create_r8(
            device: &ID3D11Device,
            width: u32,
            height: u32,
        ) -> Result<Self, D3DTextureError> {
            Self::create(device, width, height, DXGI_FORMAT_R8_UNORM)
        }

        pub fn create_rg8(
            device: &ID3D11Device,
            width: u32,
            height: u32,
        ) -> Result<Self, D3DTextureError> {
            Self::create(device, width, height, DXGI_FORMAT_R8G8_UNORM)
        }

        pub fn create(
            device: &ID3D11Device,
            width: u32,
            height: u32,
            format: DXGI_FORMAT,
        ) -> Result<Self, D3DTextureError> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 as u32,
            };

            let texture = unsafe {
                let mut texture: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .map_err(|e| D3DTextureError::TextureCreationFailed(format!("{e:?}")))?;
                texture.ok_or_else(|| {
                    D3DTextureError::TextureCreationFailed(
                        "CreateTexture2D returned null".to_string(),
                    )
                })?
            };

            Ok(Self {
                texture,
                width,
                height,
                format,
            })
        }

        pub fn as_raw_ptr(&self) -> *mut std::ffi::c_void {
            self.texture.as_raw()
        }
    }

    pub struct D3DYuvTextures {
        pub y_texture: SharedD3D11Texture,
        pub uv_texture: SharedD3D11Texture,
        pub width: u32,
        pub height: u32,
    }

    impl D3DYuvTextures {
        pub fn create_nv12(
            device: &ID3D11Device,
            width: u32,
            height: u32,
        ) -> Result<Self, D3DTextureError> {
            let y_texture = SharedD3D11Texture::create_r8(device, width, height)?;
            let uv_texture = SharedD3D11Texture::create_rg8(device, width / 2, height / 2)?;

            Ok(Self {
                y_texture,
                uv_texture,
                width,
                height,
            })
        }
    }

    pub fn wgpu_to_dxgi_format(format: wgpu::TextureFormat) -> DXGI_FORMAT {
        match format {
            wgpu::TextureFormat::R8Unorm => DXGI_FORMAT_R8_UNORM,
            wgpu::TextureFormat::Rg8Unorm => DXGI_FORMAT_R8G8_UNORM,
            wgpu::TextureFormat::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
            wgpu::TextureFormat::Bgra8Unorm => DXGI_FORMAT_B8G8R8A8_UNORM,
            _ => DXGI_FORMAT_UNKNOWN,
        }
    }

    static ZERO_COPY_LOGGED: AtomicBool = AtomicBool::new(false);

    pub fn import_d3d11_texture_to_wgpu(
        device: &wgpu::Device,
        shared_handle: HANDLE,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        label: Option<&str>,
    ) -> Result<wgpu::Texture, D3DTextureError> {
        let dxgi_format = wgpu_to_dxgi_format(format);
        if dxgi_format == DXGI_FORMAT_UNKNOWN {
            return Err(D3DTextureError::UnsupportedFormat);
        }

        let handle_raw_value = shared_handle.0 as isize;

        let result: Result<wgpu::Texture, D3DTextureError> = unsafe {
            device.as_hal::<dx12, _, _>(|hal_device| {
                let hal_device = hal_device.ok_or(D3DTextureError::NoD3D12Device)?;

                let d3d12_device = hal_device.raw_device();

                use windows_0_58::Win32::Foundation::HANDLE as HAL_HANDLE;
                use windows_0_58::Win32::Graphics::Direct3D12::ID3D12Resource;

                let hal_handle = HAL_HANDLE(handle_raw_value as *mut std::ffi::c_void);

                let mut d3d12_resource: Option<ID3D12Resource> = None;
                d3d12_device
                    .OpenSharedHandle(hal_handle, &mut d3d12_resource)
                    .map_err(|e| D3DTextureError::OpenSharedHandleFailed(format!("{e:?}")))?;
                let d3d12_resource = d3d12_resource.ok_or_else(|| {
                    D3DTextureError::OpenSharedHandleFailed(
                        "OpenSharedHandle returned null".to_string(),
                    )
                })?;

                let hal_texture = wgpu_hal::dx12::Device::texture_from_raw(
                    d3d12_resource,
                    format,
                    wgpu::TextureDimension::D2,
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    1,
                    1,
                );

                if !ZERO_COPY_LOGGED.swap(true, Ordering::Relaxed) {
                    tracing::info!(
                        "D3D11→D3D12 zero-copy texture sharing enabled via shared handles"
                    );
                }

                tracing::debug!(
                    width = width,
                    height = height,
                    format = ?format,
                    "Opened D3D12 shared texture from D3D11 handle"
                );

                let wgpu_texture = device.create_texture_from_hal::<dx12>(
                    hal_texture,
                    &wgpu::TextureDescriptor {
                        label,
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                        view_formats: &[],
                    },
                );

                Ok(wgpu_texture)
            })
        };

        result
    }

    // Hold duplicated NT handles alongside each imported entry so CompareObjectHandles can verify
    // the caller's numeric HANDLE still refers to the same kernel resource after CloseHandle reuse.
    struct OwnedNtHandle(HANDLE);

    impl OwnedNtHandle {
        fn duplicate(source: HANDLE) -> Option<Self> {
            if source.is_invalid() {
                return None;
            }

            let mut duplicated = HANDLE::default();
            let result = unsafe {
                let process = GetCurrentProcess();
                DuplicateHandle(
                    process,
                    source,
                    process,
                    &mut duplicated,
                    0,
                    false,
                    DUPLICATE_SAME_ACCESS,
                )
            };

            match result {
                Ok(()) if !duplicated.is_invalid() => Some(Self(duplicated)),
                _ => None,
            }
        }

        fn refers_to_same_object(&self, other: HANDLE) -> bool {
            if other.is_invalid() {
                return false;
            }

            unsafe { CompareObjectHandles(self.0, other).as_bool() }
        }
    }

    impl Drop for OwnedNtHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct CachedNv12Planes {
        y_texture: wgpu::Texture,
        uv_texture: wgpu::Texture,
        y_view: wgpu::TextureView,
        uv_view: wgpu::TextureView,
        owned_y_handle: Option<OwnedNtHandle>,
        owned_uv_handle: Option<OwnedNtHandle>,
    }

    impl CachedNv12Planes {
        fn import(
            device: &wgpu::Device,
            y_handle: HANDLE,
            uv_handle: HANDLE,
            width: u32,
            height: u32,
        ) -> Result<Self, D3DTextureError> {
            if width < 2 || height < 2 {
                return Err(D3DTextureError::WgpuImportFailed(format!(
                    "Invalid NV12 dimensions {width}x{height}: width and height must be at least 2"
                )));
            }

            let y_texture = import_d3d11_texture_to_wgpu(
                device,
                y_handle,
                wgpu::TextureFormat::R8Unorm,
                width,
                height,
                Some("D3D11 Y Plane Zero-Copy"),
            )?;

            let uv_texture = import_d3d11_texture_to_wgpu(
                device,
                uv_handle,
                wgpu::TextureFormat::Rg8Unorm,
                width / 2,
                height / 2,
                Some("D3D11 UV Plane Zero-Copy"),
            )?;

            let y_view = y_texture.create_view(&Default::default());
            let uv_view = uv_texture.create_view(&Default::default());
            let owned_y_handle = OwnedNtHandle::duplicate(y_handle);
            let owned_uv_handle = OwnedNtHandle::duplicate(uv_handle);

            tracing::debug!(
                width = width,
                height = height,
                "Created zero-copy NV12 textures from D3D11 shared handles"
            );

            Ok(Self {
                y_texture,
                uv_texture,
                y_view,
                uv_view,
                owned_y_handle,
                owned_uv_handle,
            })
        }

        fn matches_handles(&self, y_handle: HANDLE, uv_handle: HANDLE) -> bool {
            match (&self.owned_y_handle, &self.owned_uv_handle) {
                (Some(owned_y), Some(owned_uv)) => {
                    owned_y.refers_to_same_object(y_handle)
                        && owned_uv.refers_to_same_object(uv_handle)
                }
                _ => false,
            }
        }
    }

    struct CachedBindGroup {
        output_view: wgpu::TextureView,
        layout: wgpu::BindGroupLayout,
        bind_group: wgpu::BindGroup,
    }

    pub struct Nv12BindGroupRequest<'a> {
        pub device: &'a wgpu::Device,
        pub layout: &'a wgpu::BindGroupLayout,
        pub y_handle: HANDLE,
        pub uv_handle: HANDLE,
        pub width: u32,
        pub height: u32,
        pub output_view: &'a wgpu::TextureView,
        pub output_index: usize,
        pub output_width: u32,
        pub output_height: u32,
    }

    pub struct D3D11WgpuInterop {
        pool: Nv12InteropPool<CachedNv12Planes, CachedBindGroup>,
        cached_device: Option<wgpu::Device>,
    }

    unsafe impl Send for D3D11WgpuInterop {}
    unsafe impl Sync for D3D11WgpuInterop {}

    impl Default for D3D11WgpuInterop {
        fn default() -> Self {
            Self::new()
        }
    }

    impl D3D11WgpuInterop {
        pub fn new() -> Self {
            Self {
                pool: Nv12InteropPool::new(),
                cached_device: None,
            }
        }

        pub fn import_nv12_planes(
            &mut self,
            device: &wgpu::Device,
            y_handle: HANDLE,
            uv_handle: HANDLE,
            width: u32,
            height: u32,
        ) -> Result<(&wgpu::Texture, &wgpu::Texture), D3DTextureError> {
            if self
                .cached_device
                .as_ref()
                .is_some_and(|cached| cached != device)
            {
                self.invalidate();
            }

            let key = Nv12ImportKey {
                y_handle: y_handle.0 as isize,
                uv_handle: uv_handle.0 as isize,
                width,
                height,
            };

            let entry = self.pool.get_or_insert(
                key,
                |planes| planes.matches_handles(y_handle, uv_handle),
                || CachedNv12Planes::import(device, y_handle, uv_handle, width, height),
            )?;

            if self.cached_device.is_none() {
                self.cached_device = Some(device.clone());
            }

            Ok((&entry.planes.y_texture, &entry.planes.uv_texture))
        }

        pub fn import_nv12_bind_group(
            &mut self,
            request: Nv12BindGroupRequest<'_>,
        ) -> Result<&wgpu::BindGroup, D3DTextureError> {
            if self
                .cached_device
                .as_ref()
                .is_some_and(|cached| cached != request.device)
            {
                self.invalidate();
            }

            self.pool
                .sync_output_dimensions(request.output_width, request.output_height);

            let key = Nv12ImportKey {
                y_handle: request.y_handle.0 as isize,
                uv_handle: request.uv_handle.0 as isize,
                width: request.width,
                height: request.height,
            };

            let entry = self.pool.get_or_insert(
                key,
                |planes| planes.matches_handles(request.y_handle, request.uv_handle),
                || {
                    CachedNv12Planes::import(
                        request.device,
                        request.y_handle,
                        request.uv_handle,
                        request.width,
                        request.height,
                    )
                },
            )?;

            if self.cached_device.is_none() {
                self.cached_device = Some(request.device.clone());
            }

            let cached = entry.get_or_create_bind_group(
                request.output_index,
                |cached| {
                    &cached.output_view == request.output_view && &cached.layout == request.layout
                },
                |planes| {
                    let bind_group = request
                        .device
                        .create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("NV12 D3D11 Zero-Copy Converter Bind Group (Cached)"),
                            layout: request.layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::TextureView(&planes.y_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(&planes.uv_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(
                                        request.output_view,
                                    ),
                                },
                            ],
                        });
                    CachedBindGroup {
                        output_view: request.output_view.clone(),
                        layout: request.layout.clone(),
                        bind_group,
                    }
                },
            );

            Ok(&cached.bind_group)
        }

        pub fn clear_bind_groups(&mut self) {
            self.pool.clear_bind_groups();
        }

        pub fn invalidate(&mut self) {
            self.pool.clear();
            self.cached_device = None;
        }
    }
}

#[cfg(target_os = "windows")]
pub use windows_impl::*;

#[cfg(test)]
mod tests {
    use super::interop_pool::{Nv12ImportKey, Nv12InteropPool};
    use super::{D3DTextureError, MAX_CACHED_D3D11_INTEROP_ENTRIES, StagingMapGuard};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    #[test]
    fn error_display_messages_are_descriptive() {
        let errors = [
            D3DTextureError::NoD3D12Device,
            D3DTextureError::TextureCreationFailed("create".to_string()),
            D3DTextureError::SharedHandleFailed("share".to_string()),
            D3DTextureError::WgpuImportFailed("import".to_string()),
            D3DTextureError::UnsupportedFormat,
            D3DTextureError::DeviceMismatch,
            D3DTextureError::OpenSharedHandleFailed("open".to_string()),
            D3DTextureError::HalTextureCreationFailed("hal".to_string()),
            #[cfg(not(target_os = "windows"))]
            D3DTextureError::NotSupported,
        ];
        for error in &errors {
            assert!(!error.to_string().is_empty());
        }
    }

    struct TrackedPlanes {
        object_generation: u64,
        plane_id: usize,
        drops: Rc<Cell<usize>>,
    }

    impl Drop for TrackedPlanes {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FakeBindGroup {
        plane_id: usize,
        output_view_id: u64,
        layout_id: u64,
    }

    fn key(index: usize, width: u32, height: u32) -> Nv12ImportKey {
        Nv12ImportKey {
            y_handle: (index as isize + 1) * 0x100,
            uv_handle: (index as isize + 1) * 0x100 + 4,
            width,
            height,
        }
    }

    #[test]
    fn round_robin_16_and_32_surface_rings_hit_100_percent_after_warmup() {
        for ring_size in [16usize, 32usize] {
            let mut pool: Nv12InteropPool<TrackedPlanes, FakeBindGroup> = Nv12InteropPool::new();
            let drops = Rc::new(Cell::new(0));
            let mut imports = 0usize;
            let mut bind_group_creations = 0usize;
            let mut single_entry_last: Option<Nv12ImportKey> = None;
            let mut single_entry_misses = 0usize;

            let total_frames = ring_size * 10;
            for frame in 0..total_frames {
                let surface = frame % ring_size;
                let round = frame / ring_size;
                let k = key(surface, 3840, 2160);
                let output_slot = (frame + round) % 2;
                let output_view_id = (output_slot + 1) as u64;

                if single_entry_last != Some(k) {
                    single_entry_misses += 1;
                    single_entry_last = Some(k);
                }

                pool.sync_output_dimensions(3840, 2176);
                let entry = pool
                    .get_or_insert::<()>(
                        k,
                        |planes| planes.object_generation == 1,
                        || {
                            imports += 1;
                            Ok(TrackedPlanes {
                                object_generation: 1,
                                plane_id: imports,
                                drops: Rc::clone(&drops),
                            })
                        },
                    )
                    .unwrap();

                let bg = entry.get_or_create_bind_group(
                    output_slot,
                    |cached| cached.output_view_id == output_view_id && cached.layout_id == 7,
                    |planes| {
                        bind_group_creations += 1;
                        FakeBindGroup {
                            plane_id: planes.plane_id,
                            output_view_id,
                            layout_id: 7,
                        }
                    },
                );
                assert_eq!(bg.output_view_id, output_view_id);
                assert_eq!(bg.layout_id, 7);
            }

            assert_eq!(pool.len(), ring_size);
            assert_eq!(imports, ring_size);
            assert_eq!(drops.get(), 0);
            assert_eq!(bind_group_creations, ring_size * 2);
            assert_eq!(single_entry_misses, total_frames);
        }
    }

    #[test]
    fn lru_eviction_at_capacity_32_evicts_least_recently_used_entry() {
        let mut pool: Nv12InteropPool<TrackedPlanes, FakeBindGroup> = Nv12InteropPool::new();
        let drops = Rc::new(Cell::new(0));
        let mut imports = 0usize;

        for i in 0..MAX_CACHED_D3D11_INTEROP_ENTRIES {
            pool.get_or_insert::<()>(
                key(i, 1920, 1080),
                |_| true,
                || {
                    imports += 1;
                    Ok(TrackedPlanes {
                        object_generation: 1,
                        plane_id: i,
                        drops: Rc::clone(&drops),
                    })
                },
            )
            .unwrap();
        }
        assert_eq!(pool.len(), MAX_CACHED_D3D11_INTEROP_ENTRIES);
        assert_eq!(imports, MAX_CACHED_D3D11_INTEROP_ENTRIES);

        let entry0 = pool
            .get_or_insert::<()>(key(0, 1920, 1080), |_| true, || unreachable!())
            .unwrap();
        assert_eq!(entry0.planes.plane_id, 0);

        pool.get_or_insert::<()>(
            key(MAX_CACHED_D3D11_INTEROP_ENTRIES, 1920, 1080),
            |_| true,
            || {
                imports += 1;
                Ok(TrackedPlanes {
                    object_generation: 1,
                    plane_id: MAX_CACHED_D3D11_INTEROP_ENTRIES,
                    drops: Rc::clone(&drops),
                })
            },
        )
        .unwrap();

        assert_eq!(pool.len(), MAX_CACHED_D3D11_INTEROP_ENTRIES);
        assert_eq!(drops.get(), 1);
        assert!(pool.contains_key(key(0, 1920, 1080)));
        assert!(!pool.contains_key(key(1, 1920, 1080)));
        assert!(pool.contains_key(key(MAX_CACHED_D3D11_INTEROP_ENTRIES, 1920, 1080)));
    }

    #[test]
    fn recycled_handle_is_rejected_and_reimported_when_kernel_object_changes() {
        let mut pool: Nv12InteropPool<TrackedPlanes, FakeBindGroup> = Nv12InteropPool::new();
        let drops = Rc::new(Cell::new(0));
        let mut imports = 0usize;
        let mut bind_groups = 0usize;
        let k = key(0, 1920, 1080);

        pool.sync_output_dimensions(1920, 1088);
        let first = pool
            .get_or_insert::<()>(
                k,
                |planes| planes.object_generation == 1,
                || {
                    imports += 1;
                    Ok(TrackedPlanes {
                        object_generation: 1,
                        plane_id: imports,
                        drops: Rc::clone(&drops),
                    })
                },
            )
            .unwrap();
        let bg1 = first
            .get_or_create_bind_group(
                0,
                |cached| cached.output_view_id == 10,
                |planes| {
                    bind_groups += 1;
                    FakeBindGroup {
                        plane_id: planes.plane_id,
                        output_view_id: 10,
                        layout_id: 1,
                    }
                },
            )
            .clone();
        assert_eq!(bg1.plane_id, 1);
        assert_eq!(imports, 1);
        assert_eq!(bind_groups, 1);

        let recycled = pool
            .get_or_insert::<()>(
                k,
                |planes| planes.object_generation == 2,
                || {
                    imports += 1;
                    Ok(TrackedPlanes {
                        object_generation: 2,
                        plane_id: imports,
                        drops: Rc::clone(&drops),
                    })
                },
            )
            .unwrap();
        let bg2 = recycled
            .get_or_create_bind_group(
                0,
                |cached| cached.output_view_id == 10,
                |planes| {
                    bind_groups += 1;
                    FakeBindGroup {
                        plane_id: planes.plane_id,
                        output_view_id: 10,
                        layout_id: 1,
                    }
                },
            )
            .clone();

        assert_eq!(drops.get(), 1);
        assert_eq!(imports, 2);
        assert_eq!(bind_groups, 2);
        assert_eq!(bg2.plane_id, 2);
        assert_eq!(pool.len(), 1);

        let hit = pool
            .get_or_insert::<()>(k, |planes| planes.object_generation == 2, || unreachable!())
            .unwrap();
        let bg2_hit = hit.get_or_create_bind_group(
            0,
            |cached| cached.output_view_id == 10,
            |_| unreachable!(),
        );
        assert_eq!(bg2_hit.plane_id, 2);
    }

    #[test]
    fn dimension_change_and_output_resize_invalidate_properly() {
        let mut pool: Nv12InteropPool<TrackedPlanes, FakeBindGroup> = Nv12InteropPool::new();
        let drops = Rc::new(Cell::new(0));
        let mut imports = 0usize;
        let mut bind_groups = 0usize;

        let clip_a_1080 = key(0, 1920, 1080);
        let clip_a_4k_same_handle = key(0, 3840, 2160);
        let clip_b_1080 = key(1, 1920, 1080);

        pool.sync_output_dimensions(1920, 1088);
        for k in [clip_a_1080, clip_b_1080] {
            let entry = pool
                .get_or_insert::<()>(
                    k,
                    |_| true,
                    || {
                        imports += 1;
                        Ok(TrackedPlanes {
                            object_generation: 1,
                            plane_id: imports,
                            drops: Rc::clone(&drops),
                        })
                    },
                )
                .unwrap();
            for slot in 0..2 {
                entry.get_or_create_bind_group(
                    slot,
                    |cached| cached.output_view_id == (slot as u64 + 1),
                    |planes| {
                        bind_groups += 1;
                        FakeBindGroup {
                            plane_id: planes.plane_id,
                            output_view_id: slot as u64 + 1,
                            layout_id: 1,
                        }
                    },
                );
            }
        }
        assert_eq!(pool.len(), 2);
        assert_eq!(imports, 2);
        assert_eq!(bind_groups, 4);

        pool.clear_bind_groups();
        assert_eq!(pool.len(), 2);
        assert_eq!(drops.get(), 0);
        for k in [clip_a_1080, clip_b_1080] {
            let entry = pool
                .get_or_insert::<()>(k, |_| true, || unreachable!("planes stay imported"))
                .unwrap();
            assert!(entry.bind_groups.iter().all(Option::is_none));
        }

        pool.sync_output_dimensions(3840, 2176);

        let entry_a_4k = pool
            .get_or_insert::<()>(
                clip_a_4k_same_handle,
                |_| true,
                || {
                    imports += 1;
                    Ok(TrackedPlanes {
                        object_generation: 2,
                        plane_id: imports,
                        drops: Rc::clone(&drops),
                    })
                },
            )
            .unwrap();
        entry_a_4k.get_or_create_bind_group(
            0,
            |cached| cached.output_view_id == 100,
            |planes| {
                bind_groups += 1;
                FakeBindGroup {
                    plane_id: planes.plane_id,
                    output_view_id: 100,
                    layout_id: 1,
                }
            },
        );
        assert_eq!(drops.get(), 1);
        assert!(!pool.contains_key(clip_a_1080));
        assert!(pool.contains_key(clip_a_4k_same_handle));
        assert!(pool.contains_key(clip_b_1080));
        assert_eq!(pool.len(), 2);

        let entry_b = pool
            .get_or_insert::<()>(clip_b_1080, |_| true, || unreachable!())
            .unwrap();
        let bg_b = entry_b.get_or_create_bind_group(
            0,
            |cached| cached.output_view_id == 100,
            |planes| {
                bind_groups += 1;
                FakeBindGroup {
                    plane_id: planes.plane_id,
                    output_view_id: 100,
                    layout_id: 1,
                }
            },
        );
        assert_eq!(bg_b.output_view_id, 100);
        assert_eq!(imports, 3);
        assert_eq!(bind_groups, 6);

        let entry_b_view_replaced = pool
            .get_or_insert::<()>(clip_b_1080, |_| true, || unreachable!())
            .unwrap();
        let bg_b_replaced = entry_b_view_replaced.get_or_create_bind_group(
            0,
            |cached| cached.output_view_id == 200,
            |planes| {
                bind_groups += 1;
                FakeBindGroup {
                    plane_id: planes.plane_id,
                    output_view_id: 200,
                    layout_id: 1,
                }
            },
        );
        assert_eq!(bg_b_replaced.output_view_id, 200);
        assert_eq!(bind_groups, 7);
    }

    #[test]
    fn failed_import_preserves_existing_pool_entries() {
        let mut pool: Nv12InteropPool<TrackedPlanes, FakeBindGroup> =
            Nv12InteropPool::with_capacity(2);
        let drops = Rc::new(Cell::new(0));

        pool.get_or_insert::<&'static str>(
            key(0, 1920, 1080),
            |_| true,
            || {
                Ok(TrackedPlanes {
                    object_generation: 1,
                    plane_id: 1,
                    drops: Rc::clone(&drops),
                })
            },
        )
        .unwrap();

        let err = pool.get_or_insert::<&'static str>(
            key(1, 1920, 1080),
            |_| true,
            || Err("OpenSharedHandle failed"),
        );
        assert!(err.is_err());
        assert_eq!(pool.len(), 1);
        assert_eq!(drops.get(), 0);
        assert!(pool.contains_key(key(0, 1920, 1080)));
    }

    #[test]
    fn staging_map_guard_unmaps_on_normal_error_and_panic_paths() {
        let unmaps = Arc::new(AtomicUsize::new(0));

        {
            let counter = Arc::clone(&unmaps);
            let guard = StagingMapGuard::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            });
            drop(guard);
        }
        assert_eq!(unmaps.load(Ordering::SeqCst), 1);

        let early_return = || -> Result<(), &'static str> {
            let counter = Arc::clone(&unmaps);
            let _guard = StagingMapGuard::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            });
            Err("upload failed")
        };
        assert!(early_return().is_err());
        assert_eq!(unmaps.load(Ordering::SeqCst), 2);

        let panic_counter = Arc::clone(&unmaps);
        let panicked = std::panic::catch_unwind(move || {
            let _guard = StagingMapGuard::new(move || {
                panic_counter.fetch_add(1, Ordering::SeqCst);
            });
            panic!("simulated panic while staging texture is mapped");
        });
        assert!(panicked.is_err());
        assert_eq!(unmaps.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn interop_bind_group_request_disjoint_borrow_pattern_compiles_cleanly() {
        struct MockInterop {
            pool: Nv12InteropPool<usize, usize>,
            cached_device: Option<u32>,
        }

        struct MockRequest<'a> {
            device: &'a u32,
            layout: &'a u32,
            output_view: &'a u32,
            output_index: usize,
            output_width: u32,
            output_height: u32,
        }

        impl MockInterop {
            fn import_nv12_bind_group(
                &mut self,
                request: MockRequest<'_>,
            ) -> Result<&usize, &'static str> {
                if self
                    .cached_device
                    .as_ref()
                    .is_some_and(|cached| cached != request.device)
                {
                    self.invalidate();
                }
                self.pool
                    .sync_output_dimensions(request.output_width, request.output_height);
                let entry = self.pool.get_or_insert(
                    key(0, 1920, 1080),
                    |_| true,
                    || Ok::<usize, &'static str>(42),
                )?;
                if self.cached_device.is_none() {
                    self.cached_device = Some(*request.device);
                }
                let view = *request.output_view;
                let layout = *request.layout;
                Ok(entry.get_or_create_bind_group(
                    request.output_index,
                    |&cached| cached == (view + layout) as usize,
                    |&plane| plane + (view + layout) as usize,
                ))
            }

            fn invalidate(&mut self) {
                self.pool.clear();
                self.cached_device = None;
            }
        }

        struct MockConverter {
            interop: MockInterop,
            layout: u32,
            output_views: [u32; 2],
            current_output: usize,
            allocated_width: u32,
            allocated_height: u32,
            zero_copy_failed: bool,
        }

        impl MockConverter {
            fn convert(&mut self, device: &u32) -> Result<&u32, &'static str> {
                let output_index = 1 - self.current_output;
                let bind_group = match self.interop.import_nv12_bind_group(MockRequest {
                    device,
                    layout: &self.layout,
                    output_view: &self.output_views[output_index],
                    output_index,
                    output_width: self.allocated_width,
                    output_height: self.allocated_height,
                }) {
                    Ok(bg) => bg,
                    Err(err) => {
                        self.zero_copy_failed = true;
                        self.interop.invalidate();
                        return Err(err);
                    }
                };
                assert!(*bind_group > 42);
                self.current_output = output_index;
                Ok(&self.output_views[self.current_output])
            }
        }

        let mut mock = MockConverter {
            interop: MockInterop {
                pool: Nv12InteropPool::new(),
                cached_device: None,
            },
            layout: 3,
            output_views: [10, 20],
            current_output: 0,
            allocated_width: 1920,
            allocated_height: 1088,
            zero_copy_failed: false,
        };
        assert_eq!(*mock.convert(&1).unwrap(), 20);
        assert_eq!(*mock.convert(&1).unwrap(), 10);
        assert!(!mock.zero_copy_failed);
    }

    #[test]
    fn benchmark_pool_hit_rate_and_lookup_overhead() {
        const FRAMES: usize = 600;
        for ring_size in [16usize, 32usize] {
            let mut pool: Nv12InteropPool<usize, (usize, usize)> = Nv12InteropPool::new();
            let mut imports = 0usize;
            let mut bind_groups = 0usize;

            let start = Instant::now();
            for frame in 0..FRAMES {
                let surface = frame % ring_size;
                let round = frame / ring_size;
                let k = key(surface, 3840, 2160);
                let slot = (frame + round) % 2;
                pool.sync_output_dimensions(3840, 2176);
                let entry = pool
                    .get_or_insert::<()>(
                        k,
                        |_| true,
                        || {
                            imports += 1;
                            Ok(imports)
                        },
                    )
                    .unwrap();
                let bg = entry.get_or_create_bind_group(
                    slot,
                    |&(cached_slot, _)| cached_slot == slot,
                    |&plane_id| {
                        bind_groups += 1;
                        (slot, plane_id)
                    },
                );
                assert_eq!(bg.0, slot);
            }
            let elapsed = start.elapsed();

            assert_eq!(imports, ring_size);
            assert_eq!(bind_groups, ring_size * 2);
            let steady_frames = FRAMES - ring_size;
            let steady_hits = FRAMES - imports;
            assert_eq!(steady_hits, steady_frames);
            eprintln!(
                "D3D11 interop pool benchmark (ring={ring_size}, frames={FRAMES}): \
                 imports={imports}/{FRAMES} ({:.1}x fewer), bind_groups={bind_groups}/{FRAMES} ({:.1}x fewer), \
                 total={elapsed:?} ({:.0} ns/frame)",
                FRAMES as f64 / imports as f64,
                FRAMES as f64 / bind_groups as f64,
                elapsed.as_nanos() as f64 / FRAMES as f64,
            );
        }
    }

    #[test]
    fn wgpu_bind_group_caching_and_output_resize_invalidation() {
        let instance = crate::create_wgpu_instance_sync();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
            }))
        else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            eprintln!("no GPU device available, skipping");
            return;
        };

        struct RealPlanes {
            y_view: wgpu::TextureView,
            uv_view: wgpu::TextureView,
        }

        struct RealCachedBindGroup {
            output_view: wgpu::TextureView,
            layout: wgpu::BindGroupLayout,
            bind_group: wgpu::BindGroup,
        }

        let pipelines = crate::yuv_converter::YuvConverterPipelines::new(&device);
        let make_output = |w: u32, h: u32| -> wgpu::TextureView {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let make_planes = |w: u32, h: u32| -> RealPlanes {
            let y_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let uv_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w / 2,
                    height: h / 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rg8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            RealPlanes {
                y_view: y_tex.create_view(&Default::default()),
                uv_view: uv_tex.create_view(&Default::default()),
            }
        };

        let mut pool: Nv12InteropPool<RealPlanes, RealCachedBindGroup> = Nv12InteropPool::new();
        let layout = &pipelines.nv12_bind_group_layout;
        let outputs_small = [make_output(64, 64), make_output(64, 64)];
        let outputs_large = [make_output(128, 128), make_output(128, 128)];
        let mut plane_creations = 0usize;
        let mut bind_group_creations = 0usize;

        for round in 0..4 {
            for surface in 0..4 {
                let slot = (surface + round) % 2;
                let output_view = &outputs_small[slot];
                pool.sync_output_dimensions(64, 64);
                let entry = pool
                    .get_or_insert::<()>(
                        key(surface, 64, 64),
                        |_| true,
                        || {
                            plane_creations += 1;
                            Ok(make_planes(64, 64))
                        },
                    )
                    .unwrap();
                let cached = entry.get_or_create_bind_group(
                    slot,
                    |cached| &cached.output_view == output_view && &cached.layout == layout,
                    |planes| {
                        bind_group_creations += 1;
                        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("NV12 Pool Test Bind Group"),
                            layout: &pipelines.nv12_bind_group_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::TextureView(&planes.y_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(&planes.uv_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(output_view),
                                },
                            ],
                        });
                        RealCachedBindGroup {
                            output_view: output_view.clone(),
                            layout: pipelines.nv12_bind_group_layout.clone(),
                            bind_group,
                        }
                    },
                );
                assert_eq!(&cached.output_view, output_view);
                let _bg: &wgpu::BindGroup = &cached.bind_group;
            }
        }
        assert_eq!(plane_creations, 4);
        assert_eq!(bind_group_creations, 8);

        pool.sync_output_dimensions(128, 128);
        let output_large = &outputs_large[0];
        let entry = pool
            .get_or_insert::<()>(key(0, 64, 64), |_| true, || unreachable!())
            .unwrap();
        let cached = entry.get_or_create_bind_group(
            0,
            |cached| &cached.output_view == output_large && &cached.layout == layout,
            |planes| {
                bind_group_creations += 1;
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("NV12 Pool Test Bind Group Resized"),
                    layout: &pipelines.nv12_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&planes.y_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&planes.uv_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&outputs_large[0]),
                        },
                    ],
                });
                RealCachedBindGroup {
                    output_view: outputs_large[0].clone(),
                    layout: pipelines.nv12_bind_group_layout.clone(),
                    bind_group,
                }
            },
        );
        assert_eq!(&cached.output_view, &outputs_large[0]);
        assert_eq!(plane_creations, 4);
        assert_eq!(bind_group_creations, 9);
    }
}
