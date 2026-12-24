use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::core::PCSTR;
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_SRV_DIMENSION_TEXTURE2D, ID3DBlob,
            },
            Direct3D11::{
                D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE,
                D3D11_BIND_UNORDERED_ACCESS, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
                D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
                D3D11_SHADER_RESOURCE_VIEW_DESC1, D3D11_SHADER_RESOURCE_VIEW_DESC1_0,
                D3D11_TEX2D_SRV1, D3D11_TEX2D_UAV, D3D11_TEXTURE2D_DESC,
                D3D11_UAV_DIMENSION_TEXTURE2D, D3D11_UNORDERED_ACCESS_VIEW_DESC,
                D3D11_UNORDERED_ACCESS_VIEW_DESC_0, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
                D3D11_VIDEO_DECODER_DESC, D3D11CreateDevice, ID3D11Buffer, ID3D11ComputeShader,
                ID3D11Device, ID3D11Device3, ID3D11DeviceContext, ID3D11DeviceContext1,
                ID3D11ShaderResourceView, ID3D11ShaderResourceView1, ID3D11Texture2D,
                ID3D11UnorderedAccessView, ID3D11VideoDevice,
            },
            Dxgi::Common::{
                DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_SAMPLE_DESC,
            },
        },
        Media::MediaFoundation::{
            IMFAttributes, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFSample, IMFSourceReader,
            MF_API_VERSION, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
            MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_D3D_MANAGER,
            MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MFCreateAttributes,
            MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateSourceReaderFromURL,
            MFMediaType_Video, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFVideoFormat_NV12,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{Interface, PCWSTR},
};

#[derive(Debug, Clone)]
pub struct MFDecoderCapabilities {
    pub max_width: u32,
    pub max_height: u32,
    pub supports_h264: bool,
    pub supports_hevc: bool,
    pub feature_level: D3D_FEATURE_LEVEL,
}

impl Default for MFDecoderCapabilities {
    fn default() -> Self {
        Self {
            max_width: 4096,
            max_height: 4096,
            supports_h264: true,
            supports_hevc: false,
            feature_level: windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
        }
    }
}

static MF_CAPABILITIES: OnceLock<MFDecoderCapabilities> = OnceLock::new();

fn query_mf_decoder_capabilities(device: &ID3D11Device) -> MFDecoderCapabilities {
    let result: Result<MFDecoderCapabilities, String> = (|| {
        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("Failed to get ID3D11VideoDevice: {e:?}"))?;

        let feature_level = unsafe { device.GetFeatureLevel() };

        let mut max_width = 4096u32;
        let mut max_height = 4096u32;
        let mut supports_h264 = false;
        let mut supports_hevc = false;

        let test_resolutions = [(8192, 8192), (7680, 4320), (5120, 2880), (4096, 4096)];

        for &(test_w, test_h) in &test_resolutions {
            let h264_desc = D3D11_VIDEO_DECODER_DESC {
                Guid: D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
                SampleWidth: test_w,
                SampleHeight: test_h,
                OutputFormat: DXGI_FORMAT_NV12,
            };

            if let Ok(config_count) = unsafe { video_device.GetVideoDecoderConfigCount(&h264_desc) }
                && config_count > 0
            {
                supports_h264 = true;
                max_width = max_width.max(test_w);
                max_height = max_height.max(test_h);
                break;
            }
        }

        for &(test_w, test_h) in &test_resolutions {
            let hevc_desc = D3D11_VIDEO_DECODER_DESC {
                Guid: D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
                SampleWidth: test_w,
                SampleHeight: test_h,
                OutputFormat: DXGI_FORMAT_NV12,
            };

            if let Ok(config_count) = unsafe { video_device.GetVideoDecoderConfigCount(&hevc_desc) }
                && config_count > 0
            {
                supports_hevc = true;
                max_width = max_width.max(test_w);
                max_height = max_height.max(test_h);
                break;
            }
        }

        Ok(MFDecoderCapabilities {
            max_width,
            max_height,
            supports_h264,
            supports_hevc,
            feature_level,
        })
    })();

    result.unwrap_or_default()
}

pub fn get_mf_decoder_capabilities() -> Option<&'static MFDecoderCapabilities> {
    MF_CAPABILITIES.get()
}

pub struct MFDecodedFrame {
    pub textures: Arc<FrameTextures>,
    pub width: u32,
    pub height: u32,
    pub pts: i64,
    pub duration_100ns: i64,
    pub plane_time: Duration,
}

// The decoder's output surface for a sample: a texture array, the sample's slice in it, and its
// time. Media Foundation decodes into the slice again as soon as the sample is released, so the
// sample is held until the copy out of it is queued.
struct DecoderSurface {
    _sample: IMFSample,
    texture: ID3D11Texture2D,
    subresource: u32,
    pts: i64,
    duration_100ns: i64,
}

#[derive(Clone)]
pub struct NV12Sample {
    pub pts: i64,
    pub duration_100ns: i64,
    pub data: NV12Data,
}

#[derive(Clone)]
pub struct NV12Data {
    pub data: Arc<Vec<u8>>,
    pub y_stride: u32,
    pub uv_stride: u32,
}
pub struct FrameTexture {
    pub texture: ID3D11Texture2D,
    pub handle: HANDLE,
    pub width: u32,
    pub height: u32,
}

impl Drop for FrameTexture {
    fn drop(&mut self) {
        if !self.handle.is_invalid() && !self.handle.0.is_null() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

pub struct FrameTextures {
    pub nv12: FrameTexture,
    pub y: FrameTexture,
    pub uv: FrameTexture,
    pub y_uav: ID3D11UnorderedAccessView,
    pub uv_uav: ID3D11UnorderedAccessView,
}

unsafe impl Send for FrameTextures {}
unsafe impl Sync for FrameTextures {}

impl FrameTextures {
    /// The frame's NV12 bytes with both planes packed at `width` bytes a row, read from the
    /// split Y and UV planes the renderer samples, for CPU consumers of a GPU frame.
    pub fn read_back_nv12(&self) -> Result<Vec<u8>, String> {
        let mut data = read_back_plane(&self.y, DXGI_FORMAT_R8_UNORM, 1)?;
        data.extend(read_back_plane(&self.uv, DXGI_FORMAT_R8G8_UNORM, 2)?);
        Ok(data)
    }

    fn create(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, String> {
        let nv12 = create_internal_texture(
            device,
            width,
            height,
            DXGI_FORMAT_NV12,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            false,
        )
        .map_err(|ie| format!("[NV12] {ie}"))?;

        let y = create_internal_texture(
            device,
            width,
            height,
            DXGI_FORMAT_R8_UNORM,
            (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS).0 as u32,
            true,
        )
        .map_err(|ie| format!("[Y-plane] {ie}"))?;

        let uv = create_internal_texture(
            device,
            width / 2,
            height / 2,
            DXGI_FORMAT_R8G8_UNORM,
            (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS).0 as u32,
            true,
        )
        .map_err(|ie| format!("[UV-plane] {ie}"))?;

        let y_uav = create_uav(device, &y.texture, DXGI_FORMAT_R8_UNORM)?;
        let uv_uav = create_uav(device, &uv.texture, DXGI_FORMAT_R8G8_UNORM)?;

        Ok(Self {
            nv12,
            y,
            uv,
            y_uav,
            uv_uav,
        })
    }
}

#[derive(Default)]
pub struct FramePool {
    free: Vec<FrameTextures>,
    // Retired sets something else still holds, such as a renderer waiting on the GPU work
    // that reads them. Each is pooled once the pool is its last owner.
    held: Vec<Arc<FrameTextures>>,
    allocated: usize,
    width: u32,
    height: u32,
}

/// How many texture sets a [`FramePool`] has made since its size last changed, and how many
/// it holds now: `free` ready to reuse, `held` retired but still owned elsewhere. A pool that
/// keeps up stops allocating once the frames in flight are covered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FramePoolStats {
    pub allocated: usize,
    pub free: usize,
    pub held: usize,
}

// A held set is released once wgpu runs the renderer's work-done callback, which any queue
// submit or device poll does, so only the few frames still in flight wait here. Past this
// cap a set is dropped rather than held: it is freed when the renderer lets go of it.
const MAX_HELD_FRAME_TEXTURES: usize = 8;

impl FramePool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> FramePoolStats {
        FramePoolStats {
            allocated: self.allocated,
            free: self.free.len(),
            held: self.held.len(),
        }
    }

    pub fn acquire(
        &mut self,
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<FrameTextures, String> {
        if self.width != width || self.height != height {
            self.free.clear();
            self.held.clear();
            self.allocated = 0;
            self.width = width;
            self.height = height;
        }

        for held in std::mem::take(&mut self.held) {
            match Arc::try_unwrap(held) {
                Ok(textures) => self.free.push(textures),
                Err(held) => self.held.push(held),
            }
        }

        if let Some(textures) = self.free.pop() {
            return Ok(textures);
        }

        let textures = FrameTextures::create(device, width, height)?;
        self.allocated += 1;
        debug!(
            allocated = self.allocated,
            held = self.held.len(),
            width,
            height,
            "Media Foundation frame pool allocated a texture set"
        );
        Ok(textures)
    }

    pub fn recycle(&mut self, textures: FrameTextures) {
        self.free.push(textures);
    }

    pub fn recycle_shared(&mut self, textures: Arc<FrameTextures>) {
        match Arc::try_unwrap(textures) {
            Ok(textures) => self.free.push(textures),
            Err(textures) if self.held.len() < MAX_HELD_FRAME_TEXTURES => self.held.push(textures),
            Err(_) => {
                debug!(
                    held = self.held.len(),
                    "Media Foundation frame pool full of held sets, dropping one"
                );
            }
        }
    }
}

#[repr(C)]
struct PlaneConstants {
    width: u32,
    height: u32,
    uv_width: u32,
    uv_height: u32,
}

pub struct Nv12PlaneConverter {
    device3: ID3D11Device3,
    context1: ID3D11DeviceContext1,
    shader: ID3D11ComputeShader,
    constants: ID3D11Buffer,
}

impl Nv12PlaneConverter {
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self, String> {
        let device3: ID3D11Device3 = device
            .cast()
            .map_err(|e| format!("Failed to cast to ID3D11Device3: {e:?}"))?;
        let context1: ID3D11DeviceContext1 = context
            .cast()
            .map_err(|e| format!("Failed to cast to ID3D11DeviceContext1: {e:?}"))?;

        let shader = compile_plane_shader(&device3)?;

        let constants = create_constant_buffer(&device3)?;

        Ok(Self {
            device3,
            context1,
            shader,
            constants,
        })
    }

    pub fn convert(
        &self,
        input: &ID3D11Texture2D,
        outputs: &FrameTextures,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let y_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC1 {
            Format: DXGI_FORMAT_R8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC1_0 {
                Texture2D: D3D11_TEX2D_SRV1 {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    PlaneSlice: 0,
                },
            },
        };

        let uv_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC1 {
            Format: DXGI_FORMAT_R8G8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC1_0 {
                Texture2D: D3D11_TEX2D_SRV1 {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    PlaneSlice: 1,
                },
            },
        };

        let y_srv = unsafe {
            let mut srv: Option<ID3D11ShaderResourceView1> = None;
            self.device3
                .CreateShaderResourceView1(input, Some(&y_srv_desc), Some(&mut srv))
                .map_err(|e| format!("CreateShaderResourceView1 for Y failed: {e:?}"))?;
            srv.ok_or("Y SRV creation returned null")?
        };

        let uv_srv = unsafe {
            let mut srv: Option<ID3D11ShaderResourceView1> = None;
            self.device3
                .CreateShaderResourceView1(input, Some(&uv_srv_desc), Some(&mut srv))
                .map_err(|e| format!("CreateShaderResourceView1 for UV failed: {e:?}"))?;
            srv.ok_or("UV SRV creation returned null")?
        };

        let y_srv_base: ID3D11ShaderResourceView = y_srv
            .cast()
            .map_err(|e| format!("Cast Y SRV1 to base failed: {e:?}"))?;
        let uv_srv_base: ID3D11ShaderResourceView = uv_srv
            .cast()
            .map_err(|e| format!("Cast UV SRV1 to base failed: {e:?}"))?;

        let constants = PlaneConstants {
            width,
            height,
            uv_width: width / 2,
            uv_height: height / 2,
        };

        unsafe {
            self.context1.UpdateSubresource(
                &self.constants,
                0,
                None,
                &constants as *const _ as *const std::ffi::c_void,
                0,
                0,
            );

            self.context1.CSSetShader(Some(&self.shader), None);
            self.context1
                .CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.context1.CSSetShaderResources(
                0,
                Some(&[Some(y_srv_base.clone()), Some(uv_srv_base.clone())]),
            );
            let uavs = [Some(outputs.y_uav.clone()), Some(outputs.uv_uav.clone())];
            self.context1.CSSetUnorderedAccessViews(
                0,
                uavs.len() as u32,
                Some(uavs.as_ptr()),
                None,
            );

            let groups_x = width.div_ceil(16);
            let groups_y = height.div_ceil(16);
            self.context1.Dispatch(groups_x, groups_y, 1);

            self.context1.CSSetShaderResources(0, Some(&[None, None]));
            let null_uavs: [Option<ID3D11UnorderedAccessView>; 2] = [None, None];
            self.context1.CSSetUnorderedAccessViews(
                0,
                null_uavs.len() as u32,
                Some(null_uavs.as_ptr()),
                None,
            );
            self.context1.CSSetConstantBuffers(0, Some(&[None]));
            self.context1.CSSetShader(None, None);
        }

        Ok(())
    }
}

fn compile_plane_shader(device: &ID3D11Device3) -> Result<ID3D11ComputeShader, String> {
    let source = br#"
cbuffer FrameSize : register(b0) {
    uint width;
    uint height;
    uint uv_width;
    uint uv_height;
};
Texture2D<float> YPlane : register(t0);
Texture2D<float2> UVPlane : register(t1);
RWTexture2D<float> OutY : register(u0);
RWTexture2D<float2> OutUV : register(u1);

[numthreads(16,16,1)]
void main(uint3 dtid : SV_DispatchThreadID) {
    uint x = dtid.x;
    uint y = dtid.y;
    if (x < width && y < height) {
        OutY[uint2(x, y)] = YPlane.Load(int3(x, y, 0));
    }
    if (x < uv_width && y < uv_height) {
        OutUV[uint2(x, y)] = UVPlane.Load(int3(x, y, 0));
    }
}
"#;

    let mut shader_blob: Option<ID3DBlob> = None;
    let mut error_blob: Option<ID3DBlob> = None;
    let shader_blob_ptr: *mut Option<ID3DBlob> = &mut shader_blob;
    let error_blob_ptr: *mut Option<ID3DBlob> = &mut error_blob;

    unsafe {
        D3DCompile(
            source.as_ptr() as *const std::ffi::c_void,
            source.len(),
            None,
            None,
            None,
            PCSTR(c"main".as_ptr().cast()),
            PCSTR(c"cs_5_0".as_ptr().cast()),
            0,
            0,
            shader_blob_ptr,
            Some(error_blob_ptr),
        )
        .map_err(|e| format!("D3DCompile failed: {e:?}"))?;
    }

    let shader_blob =
        shader_blob.ok_or_else(|| "Shader compilation produced no blob".to_string())?;

    let shader_bytes = unsafe {
        std::slice::from_raw_parts(
            shader_blob.GetBufferPointer() as *const u8,
            shader_blob.GetBufferSize(),
        )
    };

    let mut shader = None;
    unsafe {
        device
            .CreateComputeShader(shader_bytes, None, Some(&mut shader))
            .map_err(|e| format!("CreateComputeShader failed: {e:?}"))?;
    }

    shader.ok_or_else(|| "CreateComputeShader returned null".to_string())
}

fn create_constant_buffer(device: &ID3D11Device3) -> Result<ID3D11Buffer, String> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: std::mem::size_of::<PlaneConstants>() as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };

    unsafe {
        let mut buffer = None;
        device
            .CreateBuffer(&desc, None, Some(&mut buffer))
            .map_err(|e| format!("CreateBuffer failed: {e:?}"))?;
        buffer.ok_or_else(|| "CreateBuffer returned null".to_string())
    }
}

fn create_internal_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bind: u32,
    shared: bool,
) -> Result<FrameTexture, String> {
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
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: if shared {
            (windows::Win32::Graphics::Direct3D11::D3D11_RESOURCE_MISC_SHARED.0
                | windows::Win32::Graphics::Direct3D11::D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                as u32
        } else {
            0
        },
    };

    let texture = unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D failed: {e:?}"))?;
        tex.ok_or("CreateTexture2D returned null")?
    };

    let handle = if shared {
        let resource: windows::Win32::Graphics::Dxgi::IDXGIResource1 = texture
            .cast()
            .map_err(|e| format!("IDXGIResource1 cast failed: {e:?}"))?;
        unsafe {
            resource
                .CreateSharedHandle(
                    None,
                    windows::Win32::Graphics::Dxgi::DXGI_SHARED_RESOURCE_READ.0,
                    None,
                )
                .map_err(|e| format!("CreateSharedHandle failed: {e:?}"))?
        }
    } else {
        HANDLE::default()
    };

    Ok(FrameTexture {
        texture,
        handle,
        width,
        height,
    })
}

unsafe fn create_staging_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> Result<ID3D11Texture2D, String> {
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
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };

    unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D staging failed: {e:?}"))?;
        tex.ok_or_else(|| "CreateTexture2D staging returned null".to_string())
    }
}

fn read_back_plane(
    plane: &FrameTexture,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bytes_per_pixel: usize,
) -> Result<Vec<u8>, String> {
    let row_bytes = plane.width as usize * bytes_per_pixel;
    unsafe {
        let device = plane
            .texture
            .GetDevice()
            .map_err(|e| format!("GetDevice failed: {e:?}"))?;
        let context = device
            .GetImmediateContext()
            .map_err(|e| format!("GetImmediateContext failed: {e:?}"))?;
        let staging = create_staging_texture(&device, plane.width, plane.height, format)?;
        context.CopyResource(&staging, &plane.texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map staging texture failed: {e:?}"))?;
        let pitch = mapped.RowPitch as usize;
        if mapped.pData.is_null() || pitch < row_bytes {
            context.Unmap(&staging, 0);
            return Err(format!(
                "Mapped staging texture is unusable: null data {}, pitch {pitch} for {row_bytes} byte rows",
                mapped.pData.is_null()
            ));
        }
        let source =
            std::slice::from_raw_parts(mapped.pData as *const u8, pitch * plane.height as usize);
        let mut data = Vec::with_capacity(row_bytes * plane.height as usize);
        for row in source.chunks_exact(pitch) {
            data.extend_from_slice(&row[..row_bytes]);
        }
        context.Unmap(&staging, 0);
        Ok(data)
    }
}

fn create_uav(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> Result<ID3D11UnorderedAccessView, String> {
    let desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
        },
    };

    unsafe {
        let mut uav = None;
        device
            .CreateUnorderedAccessView(texture, Some(&desc), Some(&mut uav))
            .map_err(|e| format!("CreateUnorderedAccessView failed: {e:?}"))?;
        uav.ok_or_else(|| "CreateUnorderedAccessView returned null".to_string())
    }
}

// Samples whose copy to a staging texture can be in flight while an earlier one is read back.
const READBACK_DEPTH: usize = 2;
const MAX_CPU_READBACK_BUFFERS: usize = 8;
const MAX_CPU_READBACK_BUFFER_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
struct CpuReadbackPool {
    free: Vec<Vec<u8>>,
    pending: Vec<Arc<Vec<u8>>>,
}

impl CpuReadbackPool {
    fn acquire(&mut self, size: usize) -> Vec<u8> {
        self.collect();
        let mut buffer = self.free.pop().unwrap_or_default();
        buffer.clear();
        if buffer.capacity() < size {
            buffer.reserve(size);
        }
        buffer
    }

    fn recycle(&mut self, buffer: Arc<Vec<u8>>) {
        self.collect();
        match Arc::try_unwrap(buffer) {
            Ok(buffer) if self.can_retain(buffer.capacity()) => self.free.push(buffer),
            Ok(_) => {}
            Err(buffer) if self.can_retain(buffer.capacity()) => self.pending.push(buffer),
            Err(_) => {}
        }
    }

    fn collect(&mut self) {
        for buffer in std::mem::take(&mut self.pending) {
            match Arc::try_unwrap(buffer) {
                Ok(buffer) => self.free.push(buffer),
                Err(buffer) => self.pending.push(buffer),
            }
        }
    }

    fn can_retain(&self, capacity: usize) -> bool {
        self.free.len() + self.pending.len() < MAX_CPU_READBACK_BUFFERS
            && self.retained_bytes().saturating_add(capacity) <= MAX_CPU_READBACK_BUFFER_BYTES
    }

    fn retained_bytes(&self) -> usize {
        self.free
            .iter()
            .map(Vec::capacity)
            .chain(self.pending.iter().map(|buffer| buffer.capacity()))
            .fold(0, |total, capacity| total.saturating_add(capacity))
    }
}

#[derive(PartialEq, Eq)]
enum ReaderState {
    Reading,
    Ended,
    Failed,
}

impl ReaderState {
    fn read<T>(
        &mut self,
        mut read_sample: impl FnMut(&mut u32) -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        loop {
            match self {
                Self::Failed => return Err("Stream error".to_owned()),
                Self::Ended => return Ok(None),
                Self::Reading => {}
            }

            let mut flags = 0;
            let result = read_sample(&mut flags);
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                *self = Self::Failed;
                return Err("Stream error".to_owned());
            }
            let sample = result?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                *self = Self::Ended;
            }
            if sample.is_some() {
                return Ok(sample);
            }
        }
    }

    fn seek(&mut self, seek: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        if *self == Self::Failed {
            return Err("Stream error".to_owned());
        }
        seek()?;
        *self = Self::Reading;
        Ok(())
    }
}

pub struct MediaFoundationDecoder {
    source_reader: IMFSourceReader,
    reader_state: ReaderState,
    d3d11_device: ID3D11Device,
    d3d11_context: ID3D11DeviceContext,
    _device_manager: IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    frame_rate_num: u32,
    frame_rate_den: u32,
    readback_free: Vec<ID3D11Texture2D>,
    readback_queue: VecDeque<(i64, i64, ID3D11Texture2D)>,
    cpu_readback_pool: CpuReadbackPool,
    // How the stream stopped, reported once the queued readbacks are drained.
    readback_end: Option<Result<(), String>>,
    frame_pool: FramePool,
    plane_converter: Nv12PlaneConverter,
    gpu_fence: Option<GpuFence>,
    capabilities: MFDecoderCapabilities,
    // COM can unload the decoder DLL, so release every COM field before its apartment shuts down.
    _init_guard: MFInitGuard,
}

const GPU_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

struct OwnedEvent(HANDLE);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

struct GpuFence {
    fence: windows::Win32::Graphics::Direct3D11::ID3D11Fence,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext4,
    event: OwnedEvent,
    value: u64,
}

impl GpuFence {
    /// Waits for the fence to reach `value`. A wait that timed out leaves its event armed, so a
    /// wake-up can belong to an earlier value and only the fence says whether this one is done.
    fn wait(&self, timeout: Duration) -> Result<(), String> {
        use windows::Win32::System::Threading::WaitForSingleObject;
        unsafe {
            if self.fence.GetCompletedValue() >= self.value {
                return Ok(());
            }
            self.fence
                .SetEventOnCompletion(self.value, self.event.0)
                .map_err(|e| format!("SetEventOnCompletion failed: {e:?}"))?;
            let deadline = Instant::now() + timeout;
            while self.fence.GetCompletedValue() < self.value {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if WaitForSingleObject(self.event.0, remaining.as_millis() as u32).0 != 0 {
                    return Err("Timed out waiting for the decoded frame's planes".to_string());
                }
            }
        }
        Ok(())
    }
}

struct MFInitGuard {
    media_foundation_started: bool,
}

impl Drop for MFInitGuard {
    fn drop(&mut self) {
        unsafe {
            if self.media_foundation_started {
                let _ = MFShutdown();
            }
            CoUninitialize();
        }
    }
}

impl MediaFoundationDecoder {
    pub fn new(path: impl AsRef<Path>) -> Result<Self, String> {
        unsafe { Self::new_inner(path.as_ref()) }
    }

    unsafe fn new_inner(path: &Path) -> Result<Self, String> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|e| format!("Failed to initialize COM: {e:?}"))?;
        }
        let mut guard = MFInitGuard {
            media_foundation_started: false,
        };
        unsafe {
            MFStartup(MF_API_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("Failed to start Media Foundation: {e:?}"))?;
        }
        guard.media_foundation_started = true;

        let (d3d11_device, d3d11_context) = unsafe { create_d3d11_device()? };
        let device_manager = unsafe { create_dxgi_device_manager(&d3d11_device)? };

        let source_reader = unsafe { create_source_reader(path, &device_manager)? };

        unsafe { configure_output_type(&source_reader)? };

        let (width, height, frame_rate_num, frame_rate_den) =
            unsafe { get_video_info(&source_reader)? };

        let capabilities = MF_CAPABILITIES
            .get_or_init(|| query_mf_decoder_capabilities(&d3d11_device))
            .clone();

        let plane_converter = Nv12PlaneConverter::new(&d3d11_device, &d3d11_context)?;

        let readback_free = (0..READBACK_DEPTH)
            .map(|_| unsafe {
                create_staging_texture(&d3d11_device, width, height, DXGI_FORMAT_NV12)
            })
            .collect::<Result<Vec<_>, _>>()?;

        if width > capabilities.max_width || height > capabilities.max_height {
            warn!(
                video_width = width,
                video_height = height,
                max_width = capabilities.max_width,
                max_height = capabilities.max_height,
                "Video dimensions exceed detected hardware decoder limits"
            );
        }

        info!(
            width = width,
            height = height,
            frame_rate = format!("{}/{}", frame_rate_num, frame_rate_den),
            max_hw_resolution = format!("{}x{}", capabilities.max_width, capabilities.max_height),
            "MediaFoundation decoder initialized"
        );

        Ok(Self {
            source_reader,
            reader_state: ReaderState::Reading,
            d3d11_device,
            d3d11_context,
            _device_manager: device_manager,
            width,
            height,
            frame_rate_num,
            frame_rate_den,
            readback_free,
            readback_queue: VecDeque::new(),
            cpu_readback_pool: CpuReadbackPool::default(),
            readback_end: None,
            frame_pool: FramePool::new(),
            plane_converter,
            gpu_fence: None,
            capabilities,
            _init_guard: guard,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn frame_rate(&self) -> (u32, u32) {
        (self.frame_rate_num, self.frame_rate_den)
    }

    pub fn d3d11_device(&self) -> &ID3D11Device {
        &self.d3d11_device
    }

    pub fn capabilities(&self) -> &MFDecoderCapabilities {
        &self.capabilities
    }

    /// Reads the next sample back to the CPU. The copy of the sample after it is queued
    /// first, so the GPU decodes and copies that one while this one is copied out.
    pub fn read_nv12(&mut self) -> Result<Option<NV12Sample>, String> {
        while self.readback_end.is_none()
            && let Some(staging) = self.readback_free.pop()
        {
            match unsafe { self.read_decoder_surface() } {
                Ok(Some(surface)) => {
                    unsafe {
                        self.d3d11_context.CopySubresourceRegion(
                            &staging,
                            0,
                            0,
                            0,
                            0,
                            &surface.texture,
                            surface.subresource,
                            None,
                        );
                    }
                    self.readback_queue
                        .push_back((surface.pts, surface.duration_100ns, staging));
                }
                end => {
                    self.readback_free.push(staging);
                    self.readback_end = Some(end.map(|_| ()));
                }
            }
        }

        let Some((pts, duration_100ns, staging)) = self.readback_queue.pop_front() else {
            return self
                .readback_end
                .take()
                .expect("the queue only runs dry once the stream has stopped")
                .map(|()| None);
        };
        let data = unsafe { self.map_staging(&staging) };
        self.readback_free.push(staging);
        Ok(Some(NV12Sample {
            pts,
            duration_100ns,
            data: data?,
        }))
    }

    unsafe fn map_staging(&mut self, staging: &ID3D11Texture2D) -> Result<NV12Data, String> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.d3d11_context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("Map staging texture failed: {e:?}"))?;
        }

        let y_stride = mapped.RowPitch;
        let y_height = self.height;
        let uv_height = self.height / 2;

        let y_size = (y_stride * y_height) as usize;
        let uv_size = (y_stride * uv_height) as usize;
        let total_size = y_size + uv_size;

        let mut data = self.cpu_readback_pool.acquire(total_size);
        // SAFETY: the mapped NV12 resource contains `total_size` bytes and the pool reserves that
        // much destination capacity. The copy initializes every byte before setting the length.
        unsafe {
            std::ptr::copy_nonoverlapping(mapped.pData as *const u8, data.as_mut_ptr(), total_size);
            data.set_len(total_size);
            self.d3d11_context.Unmap(staging, 0);
        }

        Ok(NV12Data {
            data: Arc::new(data),
            y_stride,
            uv_stride: y_stride,
        })
    }

    pub fn read_sample(&mut self) -> Result<Option<MFDecodedFrame>, String> {
        unsafe { self.read_sample_inner() }
    }

    pub fn recycle_textures(&mut self, textures: Arc<FrameTextures>) {
        self.frame_pool.recycle_shared(textures);
    }

    pub fn frame_pool_stats(&self) -> FramePoolStats {
        self.frame_pool.stats()
    }

    pub fn recycle_nv12_buffer(&mut self, buffer: Arc<Vec<u8>>) {
        self.cpu_readback_pool.recycle(buffer);
    }

    /// Switches [`Self::read_sample`] on: its frames stay on the GPU in shared plane textures
    /// the renderer imports. Fails where those textures or the fence that orders them cannot be
    /// made, and the caller keeps reading frames back with [`Self::read_nv12`].
    pub fn enable_gpu_frames(&mut self) -> Result<(), String> {
        unsafe { self.wait_for_gpu()? };
        let textures = self
            .frame_pool
            .acquire(&self.d3d11_device, self.width, self.height)?;
        self.frame_pool.recycle(textures);
        Ok(())
    }

    unsafe fn wait_for_gpu(&mut self) -> Result<(), String> {
        use windows::Win32::{
            Graphics::Direct3D11::{D3D11_FENCE_FLAG_NONE, ID3D11Device5, ID3D11DeviceContext4},
            System::Threading::CreateEventW,
        };
        if self.gpu_fence.is_none() {
            let device5: ID3D11Device5 = self
                .d3d11_device
                .cast()
                .map_err(|e| format!("ID3D11Device5 unavailable: {e:?}"))?;
            let context4: ID3D11DeviceContext4 = self
                .d3d11_context
                .cast()
                .map_err(|e| format!("ID3D11DeviceContext4 unavailable: {e:?}"))?;
            let mut fence = None;
            unsafe {
                device5
                    .CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)
                    .map_err(|e| format!("CreateFence failed: {e:?}"))?;
            }
            let fence = fence.ok_or("CreateFence returned null")?;
            let event = unsafe { CreateEventW(None, false, false, None) }
                .map_err(|e| format!("CreateEventW failed: {e:?}"))?;
            self.gpu_fence = Some(GpuFence {
                fence,
                context: context4,
                event: OwnedEvent(event),
                value: 0,
            });
        }
        let gpu = self.gpu_fence.as_mut().expect("created above");
        gpu.value += 1;
        unsafe {
            gpu.context
                .Signal(&gpu.fence, gpu.value)
                .map_err(|e| format!("Fence signal failed: {e:?}"))?;
        }
        gpu.wait(GPU_WAIT_TIMEOUT)
    }

    unsafe fn read_decoder_surface(&mut self) -> Result<Option<DecoderSurface>, String> {
        let mut timestamp = 0i64;
        let Some(sample) = self.reader_state.read(|flags| {
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.source_reader
                    .ReadSample(
                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                        0,
                        None,
                        Some(flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("ReadSample failed: {e:?}"))?;
            }
            Ok(sample)
        })?
        else {
            return Ok(None);
        };

        let buffer = unsafe {
            sample
                .GetBufferByIndex(0)
                .map_err(|e| format!("GetBufferByIndex failed: {e:?}"))?
        };

        let dxgi_buffer: IMFDXGIBuffer = buffer
            .cast()
            .map_err(|e| format!("Failed to cast to IMFDXGIBuffer: {e:?}"))?;

        let texture = unsafe {
            let mut texture: Option<ID3D11Texture2D> = None;
            dxgi_buffer
                .GetResource(&ID3D11Texture2D::IID, &mut texture as *mut _ as *mut _)
                .map_err(|e| format!("GetResource failed: {e:?}"))?;
            texture.ok_or("GetResource returned null texture")?
        };

        let subresource_index = unsafe {
            dxgi_buffer
                .GetSubresourceIndex()
                .map_err(|e| format!("GetSubresourceIndex failed: {e:?}"))?
        };

        let duration_100ns = unsafe { sample.GetSampleDuration() }.unwrap_or_default();
        Ok(Some(DecoderSurface {
            _sample: sample,
            texture,
            subresource: subresource_index,
            pts: timestamp,
            duration_100ns,
        }))
    }

    unsafe fn read_sample_inner(&mut self) -> Result<Option<MFDecodedFrame>, String> {
        let Some(surface) = (unsafe { self.read_decoder_surface()? }) else {
            return Ok(None);
        };

        let frame_textures =
            self.frame_pool
                .acquire(&self.d3d11_device, self.width, self.height)?;

        let plane_start = Instant::now();

        unsafe {
            self.d3d11_context.CopySubresourceRegion(
                &frame_textures.nv12.texture,
                0,
                0,
                0,
                0,
                &surface.texture,
                surface.subresource,
                None,
            );

            if !frame_textures.y.handle.0.is_null() && !frame_textures.uv.handle.0.is_null() {
                self.plane_converter.convert(
                    &frame_textures.nv12.texture,
                    &frame_textures,
                    self.width,
                    self.height,
                )?;
            }
        }

        unsafe { self.wait_for_gpu()? };

        let plane_time = plane_start.elapsed();

        Ok(Some(MFDecodedFrame {
            textures: Arc::new(frame_textures),
            width: self.width,
            height: self.height,
            pts: surface.pts,
            duration_100ns: surface.duration_100ns,
            plane_time,
        }))
    }

    pub fn seek(&mut self, time_100ns: i64) -> Result<(), String> {
        use std::mem::MaybeUninit;
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

        let mut prop = MaybeUninit::<PROPVARIANT>::zeroed();
        unsafe {
            let prop_ptr = prop.as_mut_ptr();
            let inner_ptr = std::ptr::addr_of_mut!((*prop_ptr).Anonymous.Anonymous);
            let inner = &mut *inner_ptr;
            inner.vt = windows::Win32::System::Variant::VT_I8;
            inner.Anonymous.hVal = time_100ns;

            let prop = prop.assume_init();
            self.reader_state.seek(|| {
                self.source_reader
                    .SetCurrentPosition(&windows::core::GUID::zeroed(), &prop)
                    .map_err(|e| format!("Seek failed: {e:?}"))
            })?;
        }

        self.readback_free
            .extend(self.readback_queue.drain(..).map(|(_, _, staging)| staging));
        self.readback_end = None;
        Ok(())
    }
}

unsafe fn create_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;

    let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;

    let feature_levels = [
        windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_1,
        windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
        windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_10_1,
        windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_10_0,
    ];

    let mut last_error = String::new();

    if let Ok(selected) = cap_d3d_adapter::select_capture_adapter(None) {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;

        let result = unsafe {
            D3D11CreateDevice(
                Some(&selected.adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };

        match result {
            Ok(()) => {
                if let (Some(device), Some(context)) = (device, context) {
                    info!(
                        adapter = %selected.description,
                        "D3D11 device created on pinned hardware adapter"
                    );

                    let multithread: windows::Win32::Graphics::Direct3D11::ID3D11Multithread =
                        device
                            .cast()
                            .map_err(|e| format!("Failed to get ID3D11Multithread: {e:?}"))?;
                    unsafe {
                        let _ = multithread.SetMultithreadProtected(true);
                    }

                    return Ok((device, context));
                }
                last_error = format!(
                    "D3D11CreateDevice (pinned adapter '{}') returned null device/context",
                    selected.description
                );
            }
            Err(e) => {
                last_error = format!(
                    "D3D11CreateDevice (pinned adapter '{}') failed: {e:?}",
                    selected.description
                );
                warn!("{}, trying WARP fallback", last_error);
            }
        }
    } else {
        warn!("No physical hardware DXGI adapter available, falling back to WARP");
    }

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;

    let result = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            flags,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    };

    match result {
        Ok(()) => {
            if let (Some(device), Some(context)) = (device, context) {
                warn!("Using WARP software rasterizer for D3D11 - hardware GPU unavailable");

                let multithread: windows::Win32::Graphics::Direct3D11::ID3D11Multithread = device
                    .cast()
                    .map_err(|e| format!("Failed to get ID3D11Multithread: {e:?}"))?;
                unsafe {
                    let _ = multithread.SetMultithreadProtected(true);
                }

                return Ok((device, context));
            }
            Err(format!(
                "{last_error}; D3D11CreateDevice (WARP) returned null device/context"
            ))
        }
        Err(e) => Err(format!(
            "{last_error}; D3D11CreateDevice (WARP) failed: {e:?}"
        )),
    }
}

unsafe fn create_dxgi_device_manager(
    device: &ID3D11Device,
) -> Result<IMFDXGIDeviceManager, String> {
    let mut reset_token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;

    unsafe {
        MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)
            .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e:?}"))?;
    }

    let manager = manager.ok_or("MFCreateDXGIDeviceManager returned null")?;

    unsafe {
        manager
            .ResetDevice(device, reset_token)
            .map_err(|e| format!("ResetDevice failed: {e:?}"))?;
    }

    Ok(manager)
}

unsafe fn create_source_reader(
    path: &Path,
    device_manager: &IMFDXGIDeviceManager,
) -> Result<IMFSourceReader, String> {
    let mut attributes: Option<IMFAttributes> = None;
    unsafe {
        MFCreateAttributes(&mut attributes, 4)
            .map_err(|e| format!("MFCreateAttributes failed: {e:?}"))?;
    }

    let attributes = attributes.ok_or("MFCreateAttributes returned null")?;

    unsafe {
        attributes
            .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, device_manager)
            .map_err(|e| format!("SetUnknown D3D_MANAGER failed: {e:?}"))?;

        attributes
            .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
            .map_err(|e| format!("SetUINT32 ENABLE_HARDWARE_TRANSFORMS failed: {e:?}"))?;

        attributes
            .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
            .map_err(|e| format!("SetUINT32 ENABLE_ADVANCED_VIDEO_PROCESSING failed: {e:?}"))?;
    }

    let path_wide = media_foundation_path(path);

    let source_reader = unsafe {
        MFCreateSourceReaderFromURL(PCWSTR(path_wide.as_ptr()), &attributes)
            .map_err(|e| format!("MFCreateSourceReaderFromURL failed: {e:?}"))?
    };

    Ok(source_reader)
}

fn media_foundation_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
    let extended_unc = [92, 92, 63, 92, 85, 78, 67, 92];
    let extended_drive = [92, 92, 63, 92];

    if path.starts_with(&extended_unc) {
        path.splice(..extended_unc.len(), [92, 92]);
    } else if path.starts_with(&extended_drive) {
        path.drain(..extended_drive.len());
    }

    path.push(0);
    path
}

unsafe fn configure_output_type(source_reader: &IMFSourceReader) -> Result<(), String> {
    let media_type =
        unsafe { MFCreateMediaType().map_err(|e| format!("MFCreateMediaType failed: {e:?}"))? };

    unsafe {
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("SetGUID MAJOR_TYPE failed: {e:?}"))?;

        media_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| format!("SetGUID SUBTYPE failed: {e:?}"))?;

        source_reader
            .SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                None,
                &media_type,
            )
            .map_err(|e| format!("SetCurrentMediaType failed: {e:?}"))?;
    }

    Ok(())
}

unsafe fn get_video_info(source_reader: &IMFSourceReader) -> Result<(u32, u32, u32, u32), String> {
    let media_type = unsafe {
        source_reader
            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
            .map_err(|e| format!("GetCurrentMediaType failed: {e:?}"))?
    };

    let frame_size = unsafe {
        media_type
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .map_err(|e| format!("GetUINT64 FRAME_SIZE failed: {e:?}"))?
    };

    let width = (frame_size >> 32) as u32;
    let height = frame_size as u32;

    let frame_rate = unsafe {
        media_type
            .GetUINT64(&MF_MT_FRAME_RATE)
            .unwrap_or((30 << 32) | 1)
    };

    let frame_rate_num = (frame_rate >> 32) as u32;
    let frame_rate_den = frame_rate as u32;

    Ok((width, height, frame_rate_num, frame_rate_den.max(1)))
}

unsafe impl Send for MediaFoundationDecoder {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_ends_cleanly_until_a_successful_seek() {
        let mut state = ReaderState::Reading;
        let mut events = [(0x100, None), (0, Some(7)), (0x2, None)].into_iter();
        let mut read = |flags: &mut u32| {
            let (value, sample) = events.next().unwrap();
            *flags = value;
            Ok(sample)
        };
        assert_eq!(state.read(&mut read), Ok(Some(7)));
        assert_eq!(state.read(&mut read), Ok(None));
        assert_eq!(state.read(&mut read), Ok(None));
        assert!(state.seek(|| Err("seek failed".to_owned())).is_err());
        assert_eq!(state.read(&mut read), Ok(None));
        state.seek(|| Ok(())).unwrap();
        assert_eq!(state.read(|_| Ok(Some(8))), Ok(Some(8)));
    }

    #[test]
    fn reader_returns_a_final_sample_once() {
        let mut state = ReaderState::Reading;
        let last = state.read(|flags| {
            *flags = 0x2;
            Ok(Some(9))
        });
        assert_eq!(last, Ok(Some(9)));
        assert_eq!(state.read::<i32>(|_| panic!()), Ok(None));
    }

    #[test]
    fn reader_rejects_all_calls_after_a_fatal_error() {
        for error in [0x1, 0x3, 0x101] {
            let mut state = ReaderState::Reading;
            assert!(
                state
                    .read(|flags| {
                        *flags = error;
                        Ok(Some(10))
                    })
                    .is_err()
            );
            assert!(state.read::<i32>(|_| panic!()).is_err());
            assert!(state.seek(|| panic!()).is_err());
        }
    }

    #[test]
    fn cpu_readback_pool_reuses_recycled_buffers() {
        let mut pool = CpuReadbackPool::default();
        let mut buffer = pool.acquire(16);
        buffer.resize(16, 7);
        let pointer = buffer.as_ptr();
        pool.recycle(Arc::new(buffer));

        let reused = pool.acquire(8);
        assert_eq!(reused.as_ptr(), pointer);
        assert!(reused.is_empty());
    }

    #[test]
    fn cpu_readback_pool_handles_changed_buffer_sizes() {
        let mut pool = CpuReadbackPool::default();
        let mut buffer = pool.acquire(16);
        buffer.resize(16, 7);
        pool.recycle(Arc::new(buffer));

        let mut grown = pool.acquire(64);
        assert!(grown.capacity() >= 64);
        assert!(grown.is_empty());
        grown.resize(64, 9);
        let pointer = grown.as_ptr();
        pool.recycle(Arc::new(grown));

        let reduced = pool.acquire(8);
        assert_eq!(reduced.as_ptr(), pointer);
        assert!(reduced.is_empty());
    }

    #[test]
    fn cpu_readback_pool_waits_for_shared_buffers_to_be_released() {
        let mut pool = CpuReadbackPool::default();
        let buffer = Arc::new(vec![7; 16]);
        let pointer = buffer.as_ptr();
        let renderer_reference = Arc::clone(&buffer);
        pool.recycle(buffer);

        let separate = pool.acquire(16);
        assert_ne!(separate.as_ptr(), pointer);
        drop(separate);
        drop(renderer_reference);

        let reused = pool.acquire(8);
        assert_eq!(reused.as_ptr(), pointer);
        assert!(reused.is_empty());
    }

    #[test]
    #[ignore = "requires a Windows D3D11 device"]
    fn repeatedly_releases_decoder_objects_before_com_shutdown() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        for _ in 0..20 {
            let mut decoder = MediaFoundationDecoder::new(&path).unwrap();
            for _ in 0..5 {
                assert!(decoder.read_sample().unwrap().is_some());
            }
            drop(decoder);
        }
    }

    #[test]
    #[ignore = "requires a Windows D3D11 device"]
    fn pipelined_readback_returns_every_sample_in_order() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        let mut expected = Vec::new();
        let mut decoder = MediaFoundationDecoder::new(&path).unwrap();
        let staging = decoder.readback_free[0].clone();
        while let Some(surface) = unsafe { decoder.read_decoder_surface() }.unwrap() {
            unsafe {
                decoder.d3d11_context.CopySubresourceRegion(
                    &staging,
                    0,
                    0,
                    0,
                    0,
                    &surface.texture,
                    surface.subresource,
                    None,
                );
                expected.push((
                    surface.pts,
                    surface.duration_100ns,
                    decoder.map_staging(&staging).unwrap().data,
                ));
            }
        }
        assert_eq!(expected.len(), 60);
        assert!(decoder.read_sample().unwrap().is_none());
        drop(decoder);

        let mut decoder = MediaFoundationDecoder::new(&path).unwrap();
        let mut read = Vec::new();
        while let Some(sample) = decoder.read_nv12().unwrap() {
            read.push((sample.pts, sample.duration_100ns, sample.data.data));
        }
        assert!(decoder.read_nv12().unwrap().is_none());
        assert!(read == expected);

        let first = |decoder: &mut MediaFoundationDecoder| {
            let sample = decoder.read_nv12().unwrap().unwrap();
            (sample.pts, sample.duration_100ns, sample.data.data)
        };
        decoder.seek(0).unwrap();
        assert!(first(&mut decoder) == expected[0]);
        decoder.read_nv12().unwrap();
        decoder.seek(0).unwrap();
        assert!(first(&mut decoder) == expected[0]);
    }

    fn packed_cpu_sample(sample: NV12Sample, width: usize, height: usize) -> (i64, i64, Vec<u8>) {
        let stride = sample.data.y_stride as usize;
        let packed = sample
            .data
            .data
            .chunks_exact(stride)
            .take(height + height / 2)
            .flat_map(|row| row[..width].iter().copied())
            .collect();
        (sample.pts, sample.duration_100ns, packed)
    }

    fn cpu_frames(path: &Path) -> Vec<(i64, i64, Vec<u8>)> {
        let mut decoder = MediaFoundationDecoder::new(path).unwrap();
        let (width, height) = (decoder.width() as usize, decoder.height() as usize);
        let mut frames = Vec::new();
        while let Some(sample) = decoder.read_nv12().unwrap() {
            frames.push(packed_cpu_sample(sample, width, height));
        }
        frames
    }

    #[test]
    #[ignore = "requires a Windows D3D11 device"]
    fn reading_back_after_gpu_frames_continues_the_stream() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        let expected = cpu_frames(&path);
        let mut decoder = MediaFoundationDecoder::new(&path).unwrap();
        decoder.enable_gpu_frames().unwrap();
        let (width, height) = (decoder.width() as usize, decoder.height() as usize);
        let switch_at = expected.len() / 3;
        for _ in 0..switch_at {
            decoder.read_sample().unwrap().unwrap();
        }
        let mut read = Vec::new();
        while let Some(sample) = decoder.read_nv12().unwrap() {
            read.push(packed_cpu_sample(sample, width, height));
        }
        assert_eq!(read.len(), expected.len() - switch_at);
        assert!(read == expected[switch_at..]);
    }

    #[test]
    #[ignore = "requires a Windows D3D11 device"]
    fn gpu_frames_read_back_like_cpu_frames() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        let expected = cpu_frames(&path);

        let mut decoder = MediaFoundationDecoder::new(&path).unwrap();
        decoder.enable_gpu_frames().unwrap();
        let mut read = Vec::new();
        while let Some(frame) = decoder.read_sample().unwrap() {
            assert!(!frame.textures.y.handle.is_invalid());
            assert!(!frame.textures.uv.handle.is_invalid());
            read.push((
                frame.pts,
                frame.duration_100ns,
                frame.textures.read_back_nv12().unwrap(),
            ));
        }
        assert_eq!(read.len(), expected.len());
        assert!(read == expected);
    }

    #[test]
    #[ignore = "requires a Windows D3D11 device"]
    fn a_stale_fence_event_does_not_end_the_next_wait() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        let mut decoder = MediaFoundationDecoder::new(&path).unwrap();
        decoder.enable_gpu_frames().unwrap();

        let gpu = decoder.gpu_fence.as_mut().unwrap();
        gpu.value += 1;
        unsafe { windows::Win32::System::Threading::SetEvent(gpu.event.0) }.unwrap();
        assert!(gpu.wait(Duration::from_millis(50)).is_err());

        unsafe { gpu.context.Signal(&gpu.fence, gpu.value) }.unwrap();
        gpu.wait(GPU_WAIT_TIMEOUT).unwrap();
        assert!(decoder.read_sample().unwrap().is_some());
    }

    fn normalized(path: &str) -> String {
        let encoded = media_foundation_path(Path::new(path));
        assert_eq!(encoded.last(), Some(&0));
        String::from_utf16(&encoded[..encoded.len().saturating_sub(1)]).unwrap()
    }

    #[test]
    fn removes_extended_drive_prefix_for_media_foundation() {
        assert_eq!(
            normalized(r"\\?\C:\Recordings\clip.mp4"),
            r"C:\Recordings\clip.mp4"
        );
    }

    #[test]
    fn restores_unc_prefix_for_media_foundation() {
        assert_eq!(
            normalized(r"\\?\UNC\server\recordings\clip.mp4"),
            r"\\server\recordings\clip.mp4"
        );
    }

    #[test]
    fn preserves_regular_unicode_paths() {
        assert_eq!(normalized(r"C:\Vidéos\录制.mp4"), r"C:\Vidéos\录制.mp4");
    }
}
