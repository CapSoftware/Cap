//! On an HDR display, DWM composes in linear scRGB where `1.0 == 80 nits`.
//! An 8-bit UNORM WGC frame pool clips values above 80 nits, so HDR captures
//! use `R16G16B16A16Float` and scale by the display's SDR white level before
//! encoding sRGB.

/// Reference luminance of scRGB `1.0` in nits.
pub const SCRGB_WHITE_LEVEL_NITS: f32 = 80.0;

/// Fallback SDR white level in nits when Windows `QueryDisplayConfig` does not
/// report one (matches Windows' default 40% SDR content brightness slider).
pub const DEFAULT_SDR_WHITE_LEVEL_NITS: f32 = 240.0;

/// Minimum sane SDR white level in nits (Windows slider 0% = 80 nits).
pub const MIN_SDR_WHITE_LEVEL_NITS: f32 = 80.0;

pub const MAX_SDR_WHITE_LEVEL_NITS: f32 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrToneMapConfig {
    pub sdr_white_level_nits: f32,
}

impl Default for HdrToneMapConfig {
    fn default() -> Self {
        Self {
            sdr_white_level_nits: DEFAULT_SDR_WHITE_LEVEL_NITS,
        }
    }
}

impl HdrToneMapConfig {
    pub fn new(sdr_white_level_nits: f32) -> Self {
        let nits = if sdr_white_level_nits.is_finite() && sdr_white_level_nits > 0.0 {
            sdr_white_level_nits.clamp(MIN_SDR_WHITE_LEVEL_NITS, MAX_SDR_WHITE_LEVEL_NITS)
        } else {
            DEFAULT_SDR_WHITE_LEVEL_NITS
        };
        Self {
            sdr_white_level_nits: nits,
        }
    }

    pub fn inv_sdr_white_scale(&self) -> f32 {
        let sanitized = Self::new(self.sdr_white_level_nits);
        SCRGB_WHITE_LEVEL_NITS / sanitized.sdr_white_level_nits
    }
}

/// Per Microsoft's documentation, `SDRWhiteLevel` is specified as a multiplier
/// of 80 nits multiplied by 1000 (e.g., `1000` = 80 nits, `3000` = 240 nits).
pub fn sdr_white_level_nits_from_raw(raw_sdr_white_level: u32) -> Option<f32> {
    if raw_sdr_white_level == 0 {
        return None;
    }
    let nits = (raw_sdr_white_level as f32 / 1000.0) * SCRGB_WHITE_LEVEL_NITS;
    if !(MIN_SDR_WHITE_LEVEL_NITS..=MAX_SDR_WHITE_LEVEL_NITS).contains(&nits) {
        return None;
    }
    Some(nits)
}

/// IEC 61966-2-1 sRGB OETF. `NaN` and `-Inf` map to `0.0`, `+Inf` maps to `1.0`.
pub fn linear_to_srgb_channel(linear: f32) -> f32 {
    if linear.is_nan() {
        return 0.0;
    }
    let c = linear.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn tonemap_scrgb_pixel(scrgb: [f32; 4], config: HdrToneMapConfig) -> [f32; 4] {
    let scale = config.inv_sdr_white_scale();
    let alpha = if scrgb[3].is_nan() {
        0.0
    } else {
        scrgb[3].clamp(0.0, 1.0)
    };
    [
        linear_to_srgb_channel(scrgb[0] * scale),
        linear_to_srgb_channel(scrgb[1] * scale),
        linear_to_srgb_channel(scrgb[2] * scale),
        alpha,
    ]
}

/// Matches D3D11 `R8G8B8A8_UNORM` / `B8G8R8A8_UNORM` render target rounding.
pub fn tonemap_scrgb_to_rgba8(scrgb: [f32; 4], config: HdrToneMapConfig) -> [u8; 4] {
    let srgb = tonemap_scrgb_pixel(scrgb, config);
    [
        (srgb[0] * 255.0 + 0.5).floor() as u8,
        (srgb[1] * 255.0 + 0.5).floor() as u8,
        (srgb[2] * 255.0 + 0.5).floor() as u8,
        (srgb[3] * 255.0 + 0.5).floor() as u8,
    ]
}

#[cfg(windows)]
mod win_impl {
    use super::{HdrToneMapConfig, sdr_white_level_nits_from_raw};
    use std::mem;
    use windows::{
        Win32::{
            Devices::Display::{
                DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
                DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
                DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
                GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
            },
            Foundation::{ERROR_INSUFFICIENT_BUFFER, FALSE, HWND},
            Graphics::{
                Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile, ID3DBlob},
                Direct3D11::{
                    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_CULL_NONE,
                    D3D11_FILL_SOLID, D3D11_RASTERIZER_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
                    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
                    ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
                    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
                },
                Dxgi::{
                    Common::{
                        DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
                        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_TYPE,
                    },
                    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6,
                },
                Gdi::{
                    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW,
                    MonitorFromWindow,
                },
            },
        },
        core::{Interface, PCSTR},
    };

    const TONEMAP_HLSL: &[u8] = br#"
cbuffer TonemapParams : register(b0) {
    float inv_sdr_white_scale;
    uint crop_left;
    uint crop_top;
    uint _pad;
};

Texture2D<float4> SrcTex : register(t0);

float4 VSMain(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float linear_to_srgb_channel(float c) {
    c = saturate(c);
    return (c <= 0.0031308)
        ? (12.92 * c)
        : (1.055 * pow(max(c, 0.0031308), 1.0 / 2.4) - 0.055);
}

float4 PSMain(float4 pos : SV_Position) : SV_Target {
    int3 coord = int3(int(pos.x) + int(crop_left), int(pos.y) + int(crop_top), 0);
    float4 scrgb = SrcTex.Load(coord);
    float3 scaled = scrgb.rgb * inv_sdr_white_scale;
    float3 srgb = float3(
        linear_to_srgb_channel(scaled.r),
        linear_to_srgb_channel(scaled.g),
        linear_to_srgb_channel(scaled.b)
    );
    return float4(srgb, saturate(scrgb.a));
}
"#;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TonemapParams {
        inv_sdr_white_scale: f32,
        crop_left: u32,
        crop_top: u32,
        _pad: u32,
    }

    pub(crate) fn is_hdr_color_space(color_space: DXGI_COLOR_SPACE_TYPE) -> bool {
        color_space == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            || color_space == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
    }

    pub fn monitor_is_hdr(monitor: HMONITOR) -> Option<bool> {
        if monitor.is_invalid() {
            return None;
        }
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
        for adapter_index in 0..32 {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
                break;
            };
            for output_index in 0..32 {
                let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                    break;
                };
                let Ok(output_desc) = (unsafe { output.GetDesc() }) else {
                    continue;
                };
                if output_desc.Monitor != monitor {
                    continue;
                }
                return output
                    .cast::<IDXGIOutput6>()
                    .and_then(|output6| unsafe { output6.GetDesc1() })
                    .ok()
                    .map(|desc| is_hdr_color_space(desc.ColorSpace));
            }
        }
        None
    }

    fn utf16_cstr_eq(a: &[u16], b: &[u16]) -> bool {
        let a_len = a.iter().position(|&c| c == 0).unwrap_or(a.len());
        let b_len = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        a[..a_len] == b[..b_len]
    }

    pub fn monitor_sdr_white_level_nits(monitor: HMONITOR) -> Option<f32> {
        if monitor.is_invalid() {
            return None;
        }

        let mut monitor_info = MONITORINFOEXW::default();
        monitor_info.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { !GetMonitorInfoW(monitor, (&raw mut monitor_info).cast()).as_bool() } {
            return None;
        }

        let flags = QDC_ONLY_ACTIVE_PATHS;
        let mut paths = Vec::new();
        let mut modes = Vec::new();
        let mut path_count = 0u32;
        let mut mode_count = 0u32;

        // Retry once if the active display topology grows between sizing and querying.
        let mut queried = false;
        for _ in 0..2 {
            if unsafe { GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) }
                .is_err()
            {
                return None;
            }
            paths.resize(path_count as usize, DISPLAYCONFIG_PATH_INFO::default());
            modes.resize(mode_count as usize, DISPLAYCONFIG_MODE_INFO::default());
            let status = unsafe {
                QueryDisplayConfig(
                    flags,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    None,
                )
            };
            if status.is_ok() {
                queried = true;
                break;
            }
            if status != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
        }
        if !queried {
            return None;
        }

        for path in paths.iter().take(path_count as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if unsafe { DisplayConfigGetDeviceInfo((&raw mut source).cast()) } != 0 {
                continue;
            }
            if !utf16_cstr_eq(&source.viewGdiDeviceName, &monitor_info.szDevice) {
                continue;
            }

            let mut sdr_white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                SDRWhiteLevel: 0,
            };
            if unsafe { DisplayConfigGetDeviceInfo((&raw mut sdr_white).cast()) } == 0 {
                return sdr_white_level_nits_from_raw(sdr_white.SDRWhiteLevel);
            }
        }

        None
    }

    pub fn monitor_hdr_tonemap_config(monitor: HMONITOR) -> Option<HdrToneMapConfig> {
        if monitor_is_hdr(monitor) != Some(true) {
            return None;
        }
        let nits =
            monitor_sdr_white_level_nits(monitor).unwrap_or(super::DEFAULT_SDR_WHITE_LEVEL_NITS);
        Some(HdrToneMapConfig::new(nits))
    }

    pub fn window_hdr_tonemap_config(hwnd: HWND) -> Option<HdrToneMapConfig> {
        if hwnd.is_invalid() {
            return None;
        }
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        monitor_hdr_tonemap_config(monitor)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HdrCaptureSource {
        Monitor(isize),
        Window(isize),
    }

    impl HdrCaptureSource {
        pub fn monitor(monitor: HMONITOR) -> Self {
            Self::Monitor(monitor.0 as isize)
        }

        pub fn window(hwnd: HWND) -> Self {
            Self::Window(hwnd.0 as isize)
        }

        pub fn current_tonemap_config(self) -> Option<HdrToneMapConfig> {
            self.current_monitor().and_then(monitor_hdr_tonemap_config)
        }

        pub fn current_monitor(self) -> Option<HMONITOR> {
            match self {
                Self::Monitor(handle) => Some(HMONITOR(handle as *mut _)),
                Self::Window(handle) => {
                    let hwnd = HWND(handle as *mut _);
                    if hwnd.is_invalid() {
                        return None;
                    }
                    Some(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
                }
            }
        }

        pub fn current_sdr_white_level_nits(self) -> Option<f32> {
            self.current_monitor()
                .and_then(monitor_sdr_white_level_nits)
        }
    }

    /// `IDXGIFactory1::IsCurrent` turns false once display modes, HDR state or
    /// the adapter topology change, without enumerating adapters or outputs.
    pub(crate) struct DisplayChangeWatcher {
        factory: Option<IDXGIFactory1>,
        monitor: Option<isize>,
    }

    impl DisplayChangeWatcher {
        pub(crate) fn new(source: HdrCaptureSource) -> Self {
            Self {
                factory: unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok(),
                monitor: source.current_monitor().map(|monitor| monitor.0 as isize),
            }
        }

        pub(crate) fn changed(&mut self, source: HdrCaptureSource) -> bool {
            let monitor = source.current_monitor().map(|monitor| monitor.0 as isize);
            let monitor_changed = monitor != self.monitor;
            self.monitor = monitor;

            let factory_stale = self
                .factory
                .as_ref()
                .is_none_or(|factory| !unsafe { factory.IsCurrent() }.as_bool());
            if factory_stale {
                self.factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok();
            }
            factory_stale || monitor_changed
        }
    }

    fn compile_hlsl(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
        let mut shader_blob: Option<ID3DBlob> = None;
        let mut error_blob: Option<ID3DBlob> = None;
        let result = unsafe {
            D3DCompile(
                TONEMAP_HLSL.as_ptr().cast(),
                TONEMAP_HLSL.len(),
                None,
                None,
                None,
                entry,
                target,
                0,
                0,
                &mut shader_blob,
                Some(&mut error_blob),
            )
        };
        if let Err(err) = result {
            if let Some(blob) = error_blob {
                let msg = unsafe {
                    let slice = std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    );
                    String::from_utf8_lossy(slice)
                };
                tracing::error!(error = %msg.trim(), "scap-direct3d: HLSL compilation failed");
            }
            return Err(err);
        }
        shader_blob.ok_or_else(windows::core::Error::from_win32)
    }

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct TonemapRegion {
        pub(crate) crop_left: u32,
        pub(crate) crop_top: u32,
        pub(crate) width: u32,
        pub(crate) height: u32,
    }

    pub(crate) struct HdrTonemapper {
        vertex_shader: ID3D11VertexShader,
        pixel_shader: ID3D11PixelShader,
        constant_buffer: ID3D11Buffer,
        rasterizer_state: ID3D11RasterizerState,
        multithread: Option<ID3D11Multithread>,
    }

    struct ContextLock(Option<ID3D11Multithread>);

    impl ContextLock {
        fn acquire(multithread: &Option<ID3D11Multithread>) -> Self {
            if let Some(multithread) = multithread {
                unsafe { multithread.Enter() };
            }
            Self(multithread.clone())
        }
    }

    impl Drop for ContextLock {
        fn drop(&mut self) {
            if let Some(multithread) = &self.0 {
                unsafe { multithread.Leave() };
            }
        }
    }

    impl HdrTonemapper {
        pub(crate) fn new(device: &ID3D11Device) -> windows::core::Result<Self> {
            let vs_blob = compile_hlsl(
                PCSTR(c"VSMain".as_ptr().cast()),
                PCSTR(c"vs_4_0".as_ptr().cast()),
            )?;
            let ps_blob = compile_hlsl(
                PCSTR(c"PSMain".as_ptr().cast()),
                PCSTR(c"ps_4_0".as_ptr().cast()),
            )?;

            let vs_bytes = unsafe {
                std::slice::from_raw_parts(
                    vs_blob.GetBufferPointer().cast::<u8>(),
                    vs_blob.GetBufferSize(),
                )
            };
            let ps_bytes = unsafe {
                std::slice::from_raw_parts(
                    ps_blob.GetBufferPointer().cast::<u8>(),
                    ps_blob.GetBufferSize(),
                )
            };

            let mut vertex_shader = None;
            unsafe { device.CreateVertexShader(vs_bytes, None, Some(&mut vertex_shader)) }?;
            let vertex_shader = vertex_shader.ok_or_else(windows::core::Error::from_win32)?;

            let mut pixel_shader = None;
            unsafe { device.CreatePixelShader(ps_bytes, None, Some(&mut pixel_shader)) }?;
            let pixel_shader = pixel_shader.ok_or_else(windows::core::Error::from_win32)?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: mem::size_of::<TonemapParams>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut constant_buffer = None;
            unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut constant_buffer)) }?;
            let constant_buffer = constant_buffer.ok_or_else(windows::core::Error::from_win32)?;

            let multithread = device
                .cast::<ID3D11Multithread>()
                .ok()
                .inspect(|multithread| {
                    unsafe {
                        let _ = multithread.SetMultithreadProtected(true);
                    };
                });

            let rs_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: FALSE,
                ..Default::default()
            };
            let mut rasterizer_state = None;
            unsafe { device.CreateRasterizerState(&rs_desc, Some(&mut rasterizer_state)) }?;
            let rasterizer_state = rasterizer_state.ok_or_else(windows::core::Error::from_win32)?;

            Ok(Self {
                vertex_shader,
                pixel_shader,
                constant_buffer,
                rasterizer_state,
                multithread,
            })
        }

        pub(crate) fn convert(
            &self,
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            src: &ID3D11Texture2D,
            dst: &ID3D11Texture2D,
            region: TonemapRegion,
            config: HdrToneMapConfig,
        ) -> windows::core::Result<()> {
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            unsafe { device.CreateShaderResourceView(src, None, Some(&mut srv)) }?;
            let srv = srv.ok_or_else(windows::core::Error::from_win32)?;

            let mut rtv: Option<ID3D11RenderTargetView> = None;
            unsafe { device.CreateRenderTargetView(dst, None, Some(&mut rtv)) }?;
            let rtv = rtv.ok_or_else(windows::core::Error::from_win32)?;

            let params = TonemapParams {
                inv_sdr_white_scale: config.inv_sdr_white_scale(),
                crop_left: region.crop_left,
                crop_top: region.crop_top,
                _pad: 0,
            };

            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: region.width as f32,
                Height: region.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };

            let _context_lock = ContextLock::acquire(&self.multithread);

            unsafe {
                context.UpdateSubresource(
                    &self.constant_buffer,
                    0,
                    None,
                    (&raw const params).cast(),
                    0,
                    0,
                );

                context.IASetInputLayout(None);
                context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                context.VSSetShader(&self.vertex_shader, None);
                context.PSSetShader(&self.pixel_shader, None);
                context.PSSetConstantBuffers(0, Some(&[Some(self.constant_buffer.clone())]));
                context.PSSetShaderResources(0, Some(&[Some(srv)]));
                context.RSSetState(&self.rasterizer_state);
                context.RSSetViewports(Some(&[viewport]));
                context.OMSetBlendState(None, None, 0xffff_ffff);
                context.OMSetDepthStencilState(None, 0);
                context.OMSetRenderTargets(Some(&[Some(rtv)]), None);

                context.Draw(3, 0);

                // Unbind transient views so neither the WGC surface nor the
                // pooled output texture remains bound as an active hazard.
                context.PSSetShaderResources(0, Some(&[None]));
                context.OMSetRenderTargets(Some(&[None]), None);
            }

            Ok(())
        }
    }
}

#[cfg(windows)]
pub(crate) use win_impl::{DisplayChangeWatcher, HdrTonemapper, TonemapRegion, is_hdr_color_space};
#[cfg(windows)]
pub use win_impl::{
    HdrCaptureSource, monitor_hdr_tonemap_config, monitor_is_hdr, monitor_sdr_white_level_nits,
    window_hdr_tonemap_config,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn srgb_to_linear_channel(srgb: f32) -> f32 {
        if srgb <= 0.04045 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    }

    #[test]
    fn raw_sdr_white_level_conversion() {
        assert_eq!(sdr_white_level_nits_from_raw(0), None);
        assert_eq!(sdr_white_level_nits_from_raw(500), None);
        assert_eq!(sdr_white_level_nits_from_raw(1000), Some(80.0));
        assert_eq!(sdr_white_level_nits_from_raw(2000), Some(160.0));
        assert_eq!(sdr_white_level_nits_from_raw(3000), Some(240.0));
        assert_eq!(sdr_white_level_nits_from_raw(6000), Some(480.0));
        assert_eq!(sdr_white_level_nits_from_raw(20_000), None);
    }

    #[test]
    fn config_sanitizes_invalid_and_extreme_nits() {
        let default_scale = SCRGB_WHITE_LEVEL_NITS / DEFAULT_SDR_WHITE_LEVEL_NITS;
        assert!(
            (HdrToneMapConfig::new(f32::NAN).inv_sdr_white_scale() - default_scale).abs() < 1e-6
        );
        assert!((HdrToneMapConfig::new(0.0).inv_sdr_white_scale() - default_scale).abs() < 1e-6);
        assert!((HdrToneMapConfig::new(-100.0).inv_sdr_white_scale() - default_scale).abs() < 1e-6);
        assert!((HdrToneMapConfig::new(40.0).inv_sdr_white_scale() - 1.0).abs() < 1e-6);
        assert!((HdrToneMapConfig::new(240.0).inv_sdr_white_scale() - (80.0 / 240.0)).abs() < 1e-6);
        assert!(
            (HdrToneMapConfig::new(2000.0).inv_sdr_white_scale() - (80.0 / 1000.0)).abs() < 1e-6
        );
    }

    #[test]
    fn srgb_oetf_edge_and_continuity() {
        assert_eq!(linear_to_srgb_channel(0.0), 0.0);
        assert!((linear_to_srgb_channel(1.0) - 1.0).abs() < 1e-6);
        assert_eq!(linear_to_srgb_channel(-0.25), 0.0);
        assert!((linear_to_srgb_channel(2.5) - 1.0).abs() < 1e-6);
        assert_eq!(linear_to_srgb_channel(f32::NAN), 0.0);
        assert_eq!(linear_to_srgb_channel(f32::NEG_INFINITY), 0.0);
        assert!((linear_to_srgb_channel(f32::INFINITY) - 1.0).abs() < 1e-6);

        let below = linear_to_srgb_channel(0.0031308);
        let above = linear_to_srgb_channel(0.0031309);
        assert!((above - below).abs() < 1e-4);
    }

    #[test]
    fn sdr_content_round_trips_bit_exact_across_sdr_white_levels() {
        for &white_nits in &[80.0_f32, 160.0, 200.0, 240.0, 300.0, 480.0] {
            let config = HdrToneMapConfig::new(white_nits);
            let scrgb_scale = white_nits / SCRGB_WHITE_LEVEL_NITS;
            for v in 0u8..=255 {
                let srgb = v as f32 / 255.0;
                let linear = srgb_to_linear_channel(srgb);
                let scrgb = linear * scrgb_scale;
                let out = tonemap_scrgb_to_rgba8([scrgb, scrgb, scrgb, 1.0], config);
                assert_eq!(
                    out,
                    [v, v, v, 255],
                    "mismatch at value {v} for {white_nits} nits"
                );
            }
        }
    }

    #[test]
    fn hdr_highlights_clamp_cleanly_without_dimming_sdr_white() {
        let config = HdrToneMapConfig::new(240.0);
        assert_eq!(
            tonemap_scrgb_to_rgba8([3.0, 3.0, 3.0, 1.0], config),
            [255, 255, 255, 255]
        );
        assert_eq!(
            tonemap_scrgb_to_rgba8([7.5, 7.5, 7.5, 1.0], config),
            [255, 255, 255, 255]
        );
        let out = tonemap_scrgb_to_rgba8([-0.15, 3.0, 0.0, 0.5], config);
        assert_eq!(out[0], 0);
        assert_eq!(out[1], 255);
        assert_eq!(out[2], 0);
        assert_eq!(out[3], 128);
    }
}
