use std::{
    collections::HashMap,
    ffi::{CStr, OsString},
    io::Read as _,
    os::windows::ffi::{OsStrExt as _, OsStringExt as _},
    path::{Path, PathBuf},
    string::String,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock, RwLock,
    },
    time::UNIX_EPOCH,
    vec::Vec,
};

const SHADER_CACHE_VERSION: &[u8] = b"cap-dx12-shader-cache-v2";
const CACHE_ENVELOPE_MAGIC: &[u8; 4] = b"CDXC";
const CACHE_ENVELOPE_VERSION: u32 = 1;
const CACHE_ENVELOPE_HEADER_LEN: usize = 4 + 4 + 4 + 32;
const MAX_MEMORY_CACHE_ENTRIES: usize = 256;
const MAX_CACHED_SHADER_BYTES: usize = 16 * 1024 * 1024;

// Windows 10+ provides a SHA-256 pseudo-handle. A CNG failure disables caching.
fn sha256_bytes(bytes: &[u8]) -> Option<[u8; 32]> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptHash(
            alg: usize,
            secret: *const u8,
            secret_len: u32,
            input: *const u8,
            input_len: u32,
            output: *mut u8,
            output_len: u32,
        ) -> i32;
    }
    const BCRYPT_SHA256_ALG_HANDLE: usize = 0x41;
    let mut digest = [0; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            core::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len().try_into().ok()?,
            digest.as_mut_ptr(),
            32,
        )
    };
    (status >= 0).then_some(digest)
}

#[derive(Default)]
struct CacheKey(Vec<u8>);

impl CacheKey {
    fn push_field(&mut self, data: &[u8]) {
        self.0.extend_from_slice(&(data.len() as u64).to_le_bytes());
        self.0.extend_from_slice(data);
    }

    fn finalize(self) -> Option<[u8; 32]> {
        sha256_bytes(&self.0)
    }
}

fn shader_cache_disabled() -> bool {
    std::env::var("CAP_DISABLE_SHADER_CACHE")
        .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

fn shader_cache_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CAP_SHADER_CACHE_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Cap").join("dxil-cache-v2"))
}

fn hex_key(key: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in key {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..)?.get(..4)?.try_into().ok()?,
    ))
}

fn is_valid_dxbc_container(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_CACHED_SHADER_BYTES
        || !bytes.starts_with(b"DXBC")
        || read_u32_le(bytes, 24) != Some(bytes.len() as u32)
    {
        return false;
    }
    let count = read_u32_le(bytes, 28).unwrap_or_default() as usize;
    if count == 0 || count > (bytes.len() - 32) / 4 {
        return false;
    }
    let table_end = 32 + count * 4;
    bytes[32..table_end].chunks_exact(4).all(|entry| {
        let offset = u32::from_le_bytes(entry.try_into().unwrap()) as usize;
        offset >= table_end
            && bytes.get(offset..).is_some_and(|chunk| {
                read_u32_le(chunk, 4).is_some_and(|size| size as usize <= chunk.len() - 8)
            })
    })
}

fn encode_cache_envelope(payload: &[u8]) -> Option<Vec<u8>> {
    let digest = sha256_bytes(payload)?;
    let mut out = Vec::with_capacity(CACHE_ENVELOPE_HEADER_LEN + payload.len());
    out.extend_from_slice(CACHE_ENVELOPE_MAGIC);
    out.extend_from_slice(&CACHE_ENVELOPE_VERSION.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&digest);
    out.extend_from_slice(payload);
    Some(out)
}

fn decode_cache_envelope(raw: &[u8]) -> Option<&[u8]> {
    let payload = raw.get(CACHE_ENVELOPE_HEADER_LEN..)?;
    (&raw[..4] == CACHE_ENVELOPE_MAGIC
        && read_u32_le(raw, 4)? == CACHE_ENVELOPE_VERSION
        && read_u32_le(raw, 8)? as usize == payload.len()
        && payload.len() <= MAX_CACHED_SHADER_BYTES
        && sha256_bytes(payload)? == raw[12..CACHE_ENVELOPE_HEADER_LEN]
        && is_valid_dxbc_container(payload))
    .then_some(payload)
}

fn read_bounded_cache_file(path: &Path) -> Option<Vec<u8>> {
    let max_file_bytes = (CACHE_ENVELOPE_HEADER_LEN + MAX_CACHED_SHADER_BYTES) as u64;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_file_bytes {
        return None;
    }
    let mut raw = Vec::with_capacity(meta.len() as usize);
    file.take(max_file_bytes + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > max_file_bytes {
        return None;
    }
    Some(raw)
}

fn memory_cache() -> &'static RwLock<HashMap<[u8; 32], Arc<[u8]>>> {
    static CACHE: OnceLock<RwLock<HashMap<[u8; 32], Arc<[u8]>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn remember_shader(key: [u8; 32], bytes: Arc<[u8]>) {
    if let Ok(mut cache) = memory_cache().write() {
        if cache.len() >= MAX_MEMORY_CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(key, bytes);
    }
}

fn lookup_cached_shader(key: [u8; 32]) -> Option<super::CompiledShader> {
    let cached = memory_cache()
        .read()
        .ok()
        .and_then(|cache| cache.get(&key).cloned());
    let bytes = cached.or_else(|| {
        let path = shader_cache_dir()?.join(format!("{}.dxil", hex_key(&key)));
        let raw = read_bounded_cache_file(&path);
        let Some(payload) = raw.as_deref().and_then(decode_cache_envelope) else {
            if path.is_file() {
                let _ = std::fs::remove_file(path);
            }
            return None;
        };
        let bytes: Arc<[u8]> = payload.into();
        remember_shader(key, Arc::clone(&bytes));
        Some(bytes)
    })?;
    Some(super::CompiledShader::Cached { key, bytes })
}

fn store_cached_shader(key: Option<[u8; 32]>, bytes: &[u8], overwrite: bool) {
    let Some(key) = key else {
        return;
    };
    if !is_valid_dxbc_container(bytes) {
        return;
    }
    remember_shader(key, bytes.into());
    let Some(dir) = shader_cache_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let final_path = dir.join(format!("{}.dxil", hex_key(&key)));
    if !overwrite && final_path.exists() {
        return;
    }
    let Some(encoded) = encode_cache_envelope(bytes) else {
        return;
    };
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(
        "{}.{}.{}.tmp",
        hex_key(&key),
        std::process::id(),
        seq
    ));
    if std::fs::write(&tmp_path, &encoded).is_err()
        || std::fs::rename(&tmp_path, &final_path).is_err()
    {
        let _ = std::fs::remove_file(&tmp_path);
    }
}

pub(super) fn evict_cached_shader(key: [u8; 32]) {
    if let Ok(mut guard) = memory_cache().write() {
        guard.remove(&key);
    }
    if let Some(dir) = shader_cache_dir() {
        let _ = std::fs::remove_file(dir.join(format!("{}.dxil", hex_key(&key))));
    }
}

fn loaded_module_path(module_name_or_path: &Path) -> Option<PathBuf> {
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};

    let wide: Vec<u16> = module_name_or_path
        .as_os_str()
        .encode_wide()
        .chain(core::iter::once(0))
        .collect();
    let handle = unsafe { GetModuleHandleW(PCWSTR(wide.as_ptr())) }.ok()?;
    let mut buf = vec![0u16; 32_768];
    let len = unsafe { GetModuleFileNameW(handle, &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..len])))
}

fn fingerprint_dll(hasher: &mut CacheKey, label: &[u8], path: &Path) {
    hasher.push_field(label);
    let loaded = loaded_module_path(path)
        .filter(|p| p.is_file())
        .or_else(|| loaded_module_path(Path::new(path.file_name()?)).filter(|p| p.is_file()));
    let Ok(meta) = std::fs::metadata(loaded.as_deref().unwrap_or(path)) else {
        hasher.push_field(path.to_string_lossy().as_bytes());
        return;
    };
    hasher.0.extend_from_slice(&meta.len().to_le_bytes());
    if let Some(age) = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
    {
        hasher.0.extend_from_slice(&age.as_secs().to_le_bytes());
        hasher
            .0
            .extend_from_slice(&age.subsec_nanos().to_le_bytes());
    }
}

fn fxc_compiler_fingerprint() -> Option<[u8; 32]> {
    static FXC_FP: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    *FXC_FP.get_or_init(|| {
        let mut fp = CacheKey::default();
        fp.push_field(b"fxc-d3dcompiler_47");
        let default_path = std::env::var_os("SystemRoot")
            .map(|root| {
                PathBuf::from(root)
                    .join("System32")
                    .join("d3dcompiler_47.dll")
            })
            .unwrap_or_else(|| PathBuf::from("d3dcompiler_47.dll"));
        fingerprint_dll(&mut fp, b"d3dcompiler", &default_path);
        fp.finalize()
    })
}

fn compute_shader_cache_key(
    compiler_tag: &[u8],
    compiler_fingerprint: Option<[u8; 32]>,
    debug: bool,
    f16: bool,
    source_name: Option<&str>,
    raw_ep: &str,
    full_stage: &str,
    source: &str,
) -> Option<[u8; 32]> {
    if shader_cache_disabled() {
        return None;
    }
    let mut hasher = CacheKey(Vec::with_capacity(source.len() + 128));
    hasher.push_field(SHADER_CACHE_VERSION);
    hasher.push_field(compiler_tag);
    hasher.0.extend_from_slice(&compiler_fingerprint?);
    hasher
        .0
        .extend_from_slice(&[u8::from(debug), u8::from(f16)]);
    if debug {
        hasher.push_field(source_name.unwrap_or("").as_bytes());
    }
    hasher.push_field(raw_ep.as_bytes());
    hasher.push_field(full_stage.as_bytes());
    hasher.push_field(source.as_bytes());
    hasher.finalize()
}

use crate::auxil::dxgi::result::HResult;
use thiserror::Error;
use windows::{
    core::{Interface, PCSTR, PCWSTR},
    Win32::Graphics::Direct3D::{Dxc, Fxc},
};

// Currently this will use Dxc if it is chosen as the dx12 compiler at `Instance` creation time, and will
// fallback to FXC if the Dxc libraries (dxil.dll and dxcompiler.dll) are not found, or if Fxc is chosen at'
// `Instance` creation time.

pub(super) fn compile_fxc(
    device: &super::Device,
    source: &str,
    source_name: Option<&CStr>,
    raw_ep: &str,
    stage_bit: wgt::ShaderStages,
    full_stage: &str,
    bypass_cache: bool,
) -> Result<super::CompiledShader, crate::PipelineError> {
    profiling::scope!("compile_fxc");
    let debug = device
        .shared
        .private_caps
        .instance_flags
        .contains(wgt::InstanceFlags::DEBUG);
    let fxc_fp = fxc_compiler_fingerprint();
    let cache_key = compute_shader_cache_key(
        b"fxc",
        fxc_fp,
        debug,
        false,
        source_name.and_then(|c| c.to_str().ok()),
        raw_ep,
        full_stage,
        source,
    );
    if let Some(shader) = cache_key
        .filter(|_| !bypass_cache)
        .and_then(lookup_cached_shader)
    {
        return Ok(shader);
    }

    let mut shader_data = None;
    let mut compile_flags = Fxc::D3DCOMPILE_ENABLE_STRICTNESS;
    if debug {
        compile_flags |= Fxc::D3DCOMPILE_DEBUG | Fxc::D3DCOMPILE_SKIP_OPTIMIZATION;
    }

    let raw_ep = std::ffi::CString::new(raw_ep).unwrap();
    let full_stage = std::ffi::CString::new(full_stage).unwrap();

    // If no name has been set, D3DCompile wants the null pointer.
    let source_name = source_name
        .map(|cstr| cstr.as_ptr().cast())
        .unwrap_or(core::ptr::null());

    let mut error = None;
    let hr = unsafe {
        profiling::scope!("Fxc::D3DCompile");
        Fxc::D3DCompile(
            // TODO: Update low-level bindings to accept a slice here
            source.as_ptr().cast(),
            source.len(),
            PCSTR(source_name),
            None,
            None,
            PCSTR(raw_ep.as_ptr().cast()),
            PCSTR(full_stage.as_ptr().cast()),
            compile_flags,
            0,
            &mut shader_data,
            Some(&mut error),
        )
    };

    match hr {
        Ok(()) => {
            let shader_data = shader_data.unwrap();
            let raw_bytes = unsafe {
                std::slice::from_raw_parts(
                    shader_data.GetBufferPointer().cast::<u8>(),
                    shader_data.GetBufferSize(),
                )
            };
            store_cached_shader(cache_key, raw_bytes, bypass_cache);
            Ok(super::CompiledShader::Fxc(shader_data))
        }
        Err(e) => {
            let mut full_msg = format!("FXC D3DCompile error ({e})");
            if let Some(error) = error {
                use std::fmt::Write as _;
                let message = unsafe {
                    std::slice::from_raw_parts(
                        error.GetBufferPointer().cast(),
                        error.GetBufferSize(),
                    )
                };
                let _ = write!(full_msg, ": {}", String::from_utf8_lossy(message));
            }
            Err(crate::PipelineError::Linkage(stage_bit, full_msg))
        }
    }
}

trait DxcObj: Interface {
    const CLSID: windows::core::GUID;
}
impl DxcObj for Dxc::IDxcCompiler3 {
    const CLSID: windows::core::GUID = Dxc::CLSID_DxcCompiler;
}
impl DxcObj for Dxc::IDxcUtils {
    const CLSID: windows::core::GUID = Dxc::CLSID_DxcUtils;
}
impl DxcObj for Dxc::IDxcValidator {
    const CLSID: windows::core::GUID = Dxc::CLSID_DxcValidator;
}

#[derive(Debug)]
struct DxcLib {
    lib: crate::dx12::DynLib,
}

impl DxcLib {
    fn new_dynamic(lib_path: PathBuf) -> Result<Self, libloading::Error> {
        unsafe { crate::dx12::DynLib::new(lib_path).map(|lib| Self { lib }) }
    }

    pub fn create_instance<T: DxcObj>(&self) -> Result<T, crate::DeviceError> {
        unsafe {
            type DxcCreateInstanceFn = unsafe extern "system" fn(
                rclsid: *const windows_core::GUID,
                riid: *const windows_core::GUID,
                ppv: *mut *mut core::ffi::c_void,
            )
                -> windows_core::HRESULT;

            let func: libloading::Symbol<DxcCreateInstanceFn> =
                self.lib.get(c"DxcCreateInstance".to_bytes())?;
            dxc_create_instance::<T>(|clsid, iid, ppv| func(clsid, iid, ppv))
        }
    }
}

/// Invokes the provided library function to create a DXC object.
unsafe fn dxc_create_instance<T: DxcObj>(
    f: impl Fn(
        *const windows_core::GUID,
        *const windows_core::GUID,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
) -> Result<T, crate::DeviceError> {
    let mut result__ = None;
    f(&T::CLSID, &T::IID, <*mut _>::cast(&mut result__))
        .ok()
        .into_device_result("DxcCreateInstance")?;
    result__.ok_or(crate::DeviceError::Unexpected)
}

pub(super) struct DxcContainer {
    pub(super) max_shader_model: wgt::DxcShaderModel,
    compiler_fingerprint: Option<[u8; 32]>,
    libraries: DxcLibraries,
}

enum DxcLibraries {
    Dynamic {
        dxc: DxcLib,
        dxil: DxcLib,
    },
    #[cfg(static_dxc)]
    Static,
}

// Devices share libraries across pipeline workers. DXC objects must stay on their creating thread.
// https://github.com/microsoft/DirectXShaderCompiler/wiki/Using-dxc.exe-and-dxcompiler.dll#dxcompiler-dll-interface
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DxcContainer>();
};

struct DxcObjects {
    compiler: Dxc::IDxcCompiler3,
    utils: Dxc::IDxcUtils,
    validator: Option<Dxc::IDxcValidator>,
}

impl DxcContainer {
    fn new(
        max_shader_model: wgt::DxcShaderModel,
        compiler_fingerprint: Option<[u8; 32]>,
        libraries: DxcLibraries,
    ) -> Result<Self, crate::DeviceError> {
        let container = Self {
            max_shader_model,
            compiler_fingerprint,
            libraries,
        };
        container.create_objects()?;
        Ok(container)
    }

    fn create_objects(&self) -> Result<DxcObjects, crate::DeviceError> {
        match &self.libraries {
            DxcLibraries::Dynamic { dxc, dxil } => Ok(DxcObjects {
                compiler: dxc.create_instance()?,
                utils: dxc.create_instance()?,
                validator: Some(dxil.create_instance()?),
            }),
            #[cfg(static_dxc)]
            DxcLibraries::Static => {
                fn create<T: DxcObj>() -> Result<T, crate::DeviceError> {
                    unsafe {
                        dxc_create_instance(|clsid, iid, ppv| {
                            windows_core::HRESULT(mach_dxcompiler_rs::DxcCreateInstance(
                                clsid.cast(),
                                iid.cast(),
                                ppv,
                            ))
                        })
                    }
                }
                Ok(DxcObjects {
                    compiler: create()?,
                    utils: create()?,
                    validator: None,
                })
            }
        }
    }
}

#[derive(Debug, Error)]
pub(super) enum GetDynamicDXCContainerError {
    #[error(transparent)]
    Device(#[from] crate::DeviceError),
    #[error("Failed to load {0}: {1}")]
    FailedToLoad(&'static str, libloading::Error),
}

pub(super) fn get_dynamic_dxc_container(
    dxc_path: PathBuf,
    dxil_path: PathBuf,
    max_shader_model: wgt::DxcShaderModel,
) -> Result<DxcContainer, GetDynamicDXCContainerError> {
    let dxc = DxcLib::new_dynamic(dxc_path.clone())
        .map_err(|e| GetDynamicDXCContainerError::FailedToLoad("dxcompiler.dll", e))?;

    let dxil = DxcLib::new_dynamic(dxil_path.clone())
        .map_err(|e| GetDynamicDXCContainerError::FailedToLoad("dxil.dll", e))?;

    let mut fp = CacheKey::default();
    fp.push_field(b"dynamic-dxc");
    fingerprint_dll(&mut fp, b"dxc", &dxc_path);
    fingerprint_dll(&mut fp, b"dxil", &dxil_path);
    let compiler_fingerprint = fp.finalize();

    Ok(DxcContainer::new(
        max_shader_model,
        compiler_fingerprint,
        DxcLibraries::Dynamic { dxc, dxil },
    )?)
}

/// Creates a [`DxcContainer`] that delegates to the statically-linked version of DXC.
pub(super) fn get_static_dxc_container() -> Result<DxcContainer, crate::DeviceError> {
    #[cfg(static_dxc)]
    {
        let mut fp = CacheKey::default();
        fp.push_field(b"static-dxc-v6_7");
        if let Ok(exe) = std::env::current_exe() {
            fingerprint_dll(&mut fp, b"exe", &exe);
        }
        DxcContainer::new(
            wgt::DxcShaderModel::V6_7,
            fp.finalize(),
            DxcLibraries::Static,
        )
    }
    #[cfg(not(static_dxc))]
    {
        panic!("Attempted to create a static DXC shader compiler, but the static-dxc feature was not enabled")
    }
}

/// Owned PCWSTR
#[allow(clippy::upper_case_acronyms)]
struct OPCWSTR {
    inner: Vec<u16>,
}

impl OPCWSTR {
    fn new(s: &str) -> Self {
        let mut inner: Vec<_> = s.encode_utf16().collect();
        inner.push(0);
        Self { inner }
    }

    fn ptr(&self) -> PCWSTR {
        PCWSTR(self.inner.as_ptr())
    }
}

fn get_output<T: Interface>(
    res: &Dxc::IDxcResult,
    kind: Dxc::DXC_OUT_KIND,
) -> Result<T, crate::DeviceError> {
    let mut result__: Option<T> = None;
    unsafe { res.GetOutput::<T>(kind, &mut None, <*mut _>::cast(&mut result__)) }
        .into_device_result("GetOutput")?;
    result__.ok_or(crate::DeviceError::Unexpected)
}

fn as_err_str(blob: &Dxc::IDxcBlobUtf8) -> Result<&str, crate::DeviceError> {
    let ptr = unsafe { blob.GetStringPointer() };
    let len = unsafe { blob.GetStringLength() };
    core::str::from_utf8(unsafe { core::slice::from_raw_parts(ptr.0, len) })
        .map_err(|_| crate::DeviceError::Unexpected)
}

pub(super) fn compile_dxc(
    device: &crate::dx12::Device,
    source: &str,
    source_name: Option<&CStr>,
    raw_ep: &str,
    stage_bit: wgt::ShaderStages,
    full_stage: &str,
    dxc_container: &DxcContainer,
    bypass_cache: bool,
) -> Result<crate::dx12::CompiledShader, crate::PipelineError> {
    profiling::scope!("compile_dxc");

    let source_name_str = source_name.and_then(|cstr| cstr.to_str().ok());
    let debug = device
        .shared
        .private_caps
        .instance_flags
        .contains(wgt::InstanceFlags::DEBUG);
    let f16 = device.features.contains(wgt::Features::SHADER_F16);

    let cache_key = compute_shader_cache_key(
        b"dxc",
        dxc_container.compiler_fingerprint,
        debug,
        f16,
        source_name_str,
        raw_ep,
        full_stage,
        source,
    );
    if let Some(shader) = cache_key
        .filter(|_| !bypass_cache)
        .and_then(lookup_cached_shader)
    {
        return Ok(shader);
    }

    let source_name = source_name_str.map(OPCWSTR::new);
    let raw_ep = OPCWSTR::new(raw_ep);
    let full_stage = OPCWSTR::new(full_stage);

    let mut compile_args = arrayvec::ArrayVec::<PCWSTR, 13>::new_const();

    if let Some(source_name) = source_name.as_ref() {
        compile_args.push(source_name.ptr())
    }

    compile_args.extend([
        windows::core::w!("-E"),
        raw_ep.ptr(),
        windows::core::w!("-T"),
        full_stage.ptr(),
        windows::core::w!("-HV"),
        windows::core::w!("2018"), // Use HLSL 2018, Naga doesn't supported 2021 yet.
        windows::core::w!("-no-warnings"),
        Dxc::DXC_ARG_ENABLE_STRICTNESS,
    ]);

    let objects = dxc_container.create_objects()?;
    if objects.validator.is_some() {
        compile_args.push(Dxc::DXC_ARG_SKIP_VALIDATION); // Disable implicit validation to work around bugs when dxil.dll isn't in the local directory.)
    }

    if debug {
        compile_args.push(Dxc::DXC_ARG_DEBUG);
        compile_args.push(Dxc::DXC_ARG_SKIP_OPTIMIZATIONS);
    }

    if f16 {
        compile_args.push(windows::core::w!("-enable-16bit-types"));
    }

    let buffer = Dxc::DxcBuffer {
        Ptr: source.as_ptr().cast(),
        Size: source.len(),
        Encoding: Dxc::DXC_CP_UTF8.0,
    };

    let compile_res: Dxc::IDxcResult =
        unsafe { objects.compiler.Compile(&buffer, Some(&compile_args), None) }
            .into_device_result("Compile")?;

    drop(compile_args);
    drop(source_name);
    drop(raw_ep);
    drop(full_stage);

    let err_blob = get_output::<Dxc::IDxcBlobUtf8>(&compile_res, Dxc::DXC_OUT_ERRORS)?;

    let len = unsafe { err_blob.GetStringLength() };
    if len != 0 {
        let err = as_err_str(&err_blob)?;
        return Err(crate::PipelineError::Linkage(
            stage_bit,
            format!("DXC compile error: {err}"),
        ));
    }

    let blob = get_output::<Dxc::IDxcBlob>(&compile_res, Dxc::DXC_OUT_OBJECT)?;

    if let Some(validator) = &objects.validator {
        let err_blob = {
            let res = unsafe { validator.Validate(&blob, Dxc::DxcValidatorFlags_InPlaceEdit) }
                .into_device_result("Validate")?;

            unsafe { res.GetErrorBuffer() }.into_device_result("GetErrorBuffer")?
        };

        let size = unsafe { err_blob.GetBufferSize() };
        if size != 0 {
            let err_blob = unsafe { objects.utils.GetBlobAsUtf8(&err_blob) }
                .into_device_result("GetBlobAsUtf8")?;
            let err = as_err_str(&err_blob)?;
            return Err(crate::PipelineError::Linkage(
                stage_bit,
                format!("DXC validation error: {err}"),
            ));
        }
    }

    let raw_bytes = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    };
    store_cached_shader(cache_key, raw_bytes, bypass_cache);

    Ok(crate::dx12::CompiledShader::Dxc(blob))
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        let empty = sha256_bytes(b"").unwrap();
        assert_eq!(
            hex_key(&empty),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_key(&sha256_bytes(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn dxbc_container_and_envelope_validation_rejects_corrupt_blobs() {
        assert!(!is_valid_dxbc_container(&[]));
        assert!(!is_valid_dxbc_container(
            b"NOT_DXBC_HEADER_PADDING_0123456789"
        ));
        let mut valid = vec![0u8; 64];
        valid[0..4].copy_from_slice(b"DXBC");
        valid[24..28].copy_from_slice(&(64u32).to_le_bytes());
        valid[28..32].copy_from_slice(&(1u32).to_le_bytes());
        valid[32..36].copy_from_slice(&(36u32).to_le_bytes());
        valid[36..40].copy_from_slice(b"DXIL");
        valid[40..44].copy_from_slice(&(20u32).to_le_bytes());
        assert!(is_valid_dxbc_container(&valid));

        let mut encoded = encode_cache_envelope(&valid).unwrap();
        assert_eq!(decode_cache_envelope(&encoded), Some(valid.as_slice()));
        // Flip one payload bit -> checksum mismatch must reject.
        *encoded.last_mut().unwrap() ^= 0x01;
        assert!(decode_cache_envelope(&encoded).is_none());

        // Chunk extending past container length must reject.
        valid[40..44].copy_from_slice(&(21u32).to_le_bytes());
        assert!(!is_valid_dxbc_container(&valid));
    }
}
