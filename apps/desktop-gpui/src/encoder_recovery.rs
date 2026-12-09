//! Breaks the hardware video encoder crash loop on Windows.
//!
//! Hardware encoders run vendor driver code inside Cap. When that code faults
//! (Intel's Media Foundation H264 encoder has been seen doing it on every
//! recording, after NVENC failed its self-test on an old NVIDIA card), nothing
//! can fall back, and every recording after it picks the same encoder and
//! dies again. The session marker names the hardware encoders that are live;
//! when the previous session died in a native crash inside an encoder's own
//! module, or inside the GPU driver a live encoder runs on, that encoder is
//! skipped until the next app version, and recording falls through to the
//! next encoder in the order and, at worst, libx264.
//!
//! Linux does the same for VA-API and NVENC, and for VA-API and NVDEC decode
//! sessions (`vaapi_decode`, `cuda_decode`), which then decode in software.

use serde_json::{Value, json};

use crate::crash_capture::{self, UncleanEnd};

const DISABLED_BY_CRASH: &str = "hardwareEncodersDisabledByCrash";

/// Call once at startup, after [`crash_capture::begin_session`] and before any
/// recording or export can open an encoder.
pub fn configure(previous: Option<&UncleanEnd>) {
    if !cfg!(any(target_os = "windows", target_os = "linux")) {
        return;
    }
    cap_enc_ffmpeg::hardware_crash::set_hardware_encoder_observer(|name, active| {
        if active {
            crash_capture::enter_hardware_encoder(name);
            #[cfg(all(any(debug_assertions, test), target_os = "linux"))]
            test_crash::fault_if_requested(name);
        } else {
            crash_capture::exit_hardware_encoder(name);
        }
    });

    let current = env!("CARGO_PKG_VERSION");
    let raw = crate::store::store_section(crate::store::GENERAL_SETTINGS)
        .get(DISABLED_BY_CRASH)
        .cloned();
    let stored = raw.as_ref().and_then(Disabled::from_value);
    let crashed = previous.map(blamed_encoders).unwrap_or_default();
    let next = next_disabled(stored.as_ref(), &crashed, current);

    let next_value = next.as_ref().map(Disabled::to_value);
    if next_value != raw.filter(|value| !value.is_null()) {
        let value = next_value.unwrap_or(Value::Null);
        if !crate::store::set_store_setting(
            crate::store::GENERAL_SETTINGS,
            DISABLED_BY_CRASH,
            value,
        ) {
            tracing::warn!("could not save the hardware encoder crash recovery state");
        }
    }

    let module = previous
        .and_then(|previous| previous.native_crash.as_ref())
        .and_then(|crash| crash.module.as_deref());
    if !crashed.is_empty() {
        tracing::error!(
            encoders = ?crashed,
            module = ?module,
            "the previous Cap session crashed inside a hardware video encoder; recording skips it until the next app update"
        );
    } else if let Some(previous) = previous
        && previous.native_crash.is_some()
        && !previous.hardware_encoders.is_empty()
    {
        tracing::warn!(
            encoders = ?previous.hardware_encoders,
            module = ?module,
            "the previous Cap session crashed outside the live hardware video encoders and their GPU drivers; keeping them"
        );
    }
    match (&next, &stored) {
        (Some(next), _) if crashed.is_empty() => tracing::warn!(
            encoders = ?next.encoders,
            "hardware video encoders stay off after a crash in this app version"
        ),
        (None, Some(stored)) => tracing::info!(
            previous_version = %stored.version,
            encoders = ?stored.encoders,
            "app version changed; hardware video encoders that crashed get another try"
        ),
        _ => {}
    }

    cap_enc_ffmpeg::hardware_crash::set_disabled_hardware_encoders(
        next.map(|next| next.encoders).unwrap_or_default(),
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Disabled {
    version: String,
    encoders: Vec<String>,
}

impl Disabled {
    fn from_value(value: &Value) -> Option<Self> {
        let version = value.get("version")?.as_str()?.to_owned();
        let encoders = value
            .get("encoders")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        Some(Self { version, encoders })
    }

    fn to_value(&self) -> Value {
        json!({ "version": self.version, "encoders": self.encoders })
    }
}

/// What a faulting module says about the hardware encoders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// The encoder's own module.
    Encoder(&'static str),
    /// A GPU vendor's driver or media runtime, shared with rendering and
    /// capture: only the live encoders running on that vendor are blamed.
    /// `h264_mf` is on every list because Media Foundation loads whichever
    /// vendor's encoder transform is installed.
    Driver(&'static [&'static str]),
    /// Windows, Cap or anything else: not an encoder's doing.
    Elsewhere,
}

fn classify_module(module: &str) -> Fault {
    #[cfg(target_os = "linux")]
    if let Some(fault) = classify_linux_module(module) {
        return fault;
    }
    const INTEL: &[&str] = &["h264_qsv", "h264_mf"];
    const NVIDIA: &[&str] = &["h264_nvenc", "h264_mf"];
    const AMD: &[&str] = &["h264_amf", "h264_mf"];
    // First match wins, so each encoder transform comes before its vendor's
    // runtime (`mfx_mft*` before `mfx*`).
    const MODULES: &[(&str, Fault)] = &[
        // Media Foundation encoder transforms (Intel, NVIDIA, AMD).
        ("mfx_mft", Fault::Encoder("h264_mf")),
        ("nvencmft", Fault::Encoder("h264_mf")),
        ("amdh264enc", Fault::Encoder("h264_mf")),
        ("nvencodeapi", Fault::Encoder("h264_nvenc")),
        ("amfrt", Fault::Encoder("h264_amf")),
        // Intel: D3D drivers, shader compiler, Quick Sync runtimes.
        ("igd", Fault::Driver(INTEL)),
        ("igxe", Fault::Driver(INTEL)),
        ("igc", Fault::Driver(INTEL)),
        ("intel_gfx_api", Fault::Driver(INTEL)),
        ("libmfx", Fault::Driver(INTEL)),
        ("libvpl", Fault::Driver(INTEL)),
        ("mfx", Fault::Driver(INTEL)),
        // NVIDIA: CUDA and the D3D drivers.
        ("nvcuda", Fault::Driver(NVIDIA)),
        ("nvwgf2um", Fault::Driver(NVIDIA)),
        ("nvd3dum", Fault::Driver(NVIDIA)),
        ("nvldumd", Fault::Driver(NVIDIA)),
        ("nvlddmkm", Fault::Driver(NVIDIA)),
        // AMD: the D3D drivers.
        ("atiumd", Fault::Driver(AMD)),
        ("atidxx", Fault::Driver(AMD)),
        ("amdxx", Fault::Driver(AMD)),
    ];
    let module = module.to_ascii_lowercase();
    MODULES
        .iter()
        .find(|(prefix, _)| module.starts_with(prefix))
        .map_or(Fault::Elsewhere, |(_, fault)| *fault)
}

/// Export's GPU frame input (`cap_enc_ffmpeg::linux_gpu_input`): the
/// renderer's frames go straight to NVENC or VA-API. While it is live, a
/// fault in a hardware library turns it off first, so the next export reads
/// frames back to the CPU and keeps the hardware encoder.
#[cfg(target_os = "linux")]
const GPU_INPUT: &str = cap_enc_ffmpeg::linux_gpu_input::CRASH_GUARD_NAME;

/// Linux libraries that run hardware video code inside Cap. FFmpeg loads
/// NVENC (`libnvidia-encode`) and NVDEC (`libnvcuvid`) itself; libva loads
/// the VA-API driver (`*_drv_video.so`), which runs on gmmlib (Intel), Mesa
/// (`libgallium`, AMD) and libdrm. Those are shared with rendering, so they
/// blame only the live sessions of their kind.
#[cfg(target_os = "linux")]
fn classify_linux_module(module: &str) -> Option<Fault> {
    const VAAPI: &[&str] = &["h264_vaapi", "vaapi_decode", GPU_INPUT];
    const NVIDIA: &[&str] = &["h264_nvenc", "cuda_decode", GPU_INPUT];
    // First match wins.
    const MODULES: &[(&str, Fault)] = &[
        ("libnvidia-encode", Fault::Encoder("h264_nvenc")),
        ("libnvcuvid", Fault::Encoder("cuda_decode")),
        ("libcuda", Fault::Driver(NVIDIA)),
        ("libnvidia-", Fault::Driver(NVIDIA)),
        ("libegl_nvidia", Fault::Driver(NVIDIA)),
        ("libglx_nvidia", Fault::Driver(NVIDIA)),
        ("libva", Fault::Driver(VAAPI)),
        ("libigdgmm", Fault::Driver(VAAPI)),
        ("libgallium", Fault::Driver(VAAPI)),
        ("libdrm", Fault::Driver(VAAPI)),
    ];
    let module = module.to_ascii_lowercase();
    if module.contains("_drv_video") {
        return Some(Fault::Driver(VAAPI));
    }
    MODULES
        .iter()
        .find(|(prefix, _)| module.starts_with(prefix))
        .map(|(_, fault)| *fault)
}

/// Debug and test builds only, for rigs whose GPU does not crash on demand
/// (or that have none): `CAP_GPUI_TEST_HW_CRASH=<session>` faults inside the
/// real library the moment that hardware session goes live, the way a driver
/// fault would. `h264_vaapi` and `vaapi_decode` fault in libva,
/// `h264_nvenc` in libnvidia-encode, `cuda_decode` in libcuda.
/// `<session>:cap` faults in Cap's own code instead, which must not blame it.
#[cfg(all(any(debug_assertions, test), target_os = "linux"))]
mod test_crash {
    use std::ffi::{CStr, c_int, c_uint, c_void};

    pub fn fault_if_requested(name: &str) {
        let Ok(spec) = std::env::var("CAP_GPUI_TEST_HW_CRASH") else {
            return;
        };
        let (session, place) = spec.split_once(':').unwrap_or((spec.as_str(), "library"));
        if session != name {
            return;
        }
        tracing::warn!(
            session,
            place,
            "test hook: faulting with a hardware session live"
        );
        if place == "cap" {
            unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1) }
        }
        // Each call is handed a bad pointer that the library reads through.
        let bad = 8 as *mut c_void;
        unsafe {
            match name {
                "h264_vaapi" | "vaapi_decode" => {
                    let Some(initialize) = symbol(c"libva.so.2", c"vaInitialize") else {
                        return;
                    };
                    let initialize: unsafe extern "C" fn(
                        *mut c_void,
                        *mut c_int,
                        *mut c_int,
                    ) -> c_int = std::mem::transmute(initialize);
                    let (mut major, mut minor) = (0, 0);
                    initialize(bad, &mut major, &mut minor);
                }
                "h264_nvenc" => {
                    let Some(create) =
                        symbol(c"libnvidia-encode.so.1", c"NvEncodeAPICreateInstance")
                    else {
                        return;
                    };
                    let create: unsafe extern "C" fn(*mut c_void) -> c_int =
                        std::mem::transmute(create);
                    create(bad);
                }
                "cuda_decode" => {
                    let (Some(init), Some(device_get)) = (
                        symbol(c"libcuda.so.1", c"cuInit"),
                        symbol(c"libcuda.so.1", c"cuDeviceGet"),
                    ) else {
                        return;
                    };
                    let init: unsafe extern "C" fn(c_uint) -> c_int = std::mem::transmute(init);
                    let device_get: unsafe extern "C" fn(*mut c_void, c_int) -> c_int =
                        std::mem::transmute(device_get);
                    init(0);
                    device_get(bad, 0);
                }
                _ => return,
            }
        }
        tracing::error!(session, "test hook: the library did not fault");
    }

    unsafe fn symbol(library: &CStr, name: &CStr) -> Option<*mut c_void> {
        let handle = unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW) };
        let symbol = if handle.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { libc::dlsym(handle, name.as_ptr()) }
        };
        if symbol.is_null() {
            tracing::error!(
                ?library,
                ?name,
                "test hook: could not load the library to fault in"
            );
            return None;
        }
        Some(symbol)
    }
}

/// The encoders a previous session's death is blamed on. Only a native crash
/// in a known module counts: an encoder's own module names it, and a GPU
/// driver blames the live encoders running on that vendor. A kill, a fault in
/// Windows (`ntdll`, `KERNELBASE`, `ucrtbase`), in Cap, in an unknown module
/// or in no module blames nothing, since those crash for many other reasons.
fn blamed_encoders(previous: &UncleanEnd) -> Vec<String> {
    let Some(module) = previous
        .native_crash
        .as_ref()
        .and_then(|crash| crash.module.as_deref())
    else {
        return Vec::new();
    };
    let fault = classify_module(module);
    #[cfg(target_os = "linux")]
    if fault != Fault::Elsewhere
        && previous
            .hardware_encoders
            .iter()
            .any(|live| live == GPU_INPUT)
    {
        return vec![GPU_INPUT.to_owned()];
    }
    match fault {
        Fault::Encoder(encoder) => vec![encoder.to_owned()],
        Fault::Driver(encoders) => previous
            .hardware_encoders
            .iter()
            .filter(|live| encoders.contains(&live.as_str()))
            .cloned()
            .collect(),
        Fault::Elsewhere => Vec::new(),
    }
}

/// A fresh crash adds its encoders at this version; an existing disable
/// carries over within the same version; an update clears it.
fn next_disabled(stored: Option<&Disabled>, crashed: &[String], current: &str) -> Option<Disabled> {
    let mut encoders: Vec<String> = stored
        .filter(|stored| stored.version == current)
        .map(|stored| stored.encoders.clone())
        .unwrap_or_default();
    for encoder in crashed {
        if !encoders.contains(encoder) {
            encoders.push(encoder.clone());
        }
    }
    (!encoders.is_empty()).then(|| Disabled {
        version: current.to_owned(),
        encoders,
    })
}

#[cfg(test)]
mod tests {
    use super::{Disabled, Fault, blamed_encoders, classify_module, next_disabled};
    use crate::crash_capture::{NativeCrash, UncleanEnd};

    fn crash(module: Option<&str>, live: &[&str]) -> UncleanEnd {
        UncleanEnd {
            hardware_encoders: live.iter().map(|name| name.to_string()).collect(),
            native_crash: Some(NativeCrash {
                module: module.map(str::to_owned),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn modules_are_classified_by_encoder_and_vendor() {
        let encoder = |name| Fault::Encoder(name);
        assert_eq!(classify_module("mfx_mft_h264ve_64.dll"), encoder("h264_mf"));
        assert_eq!(classify_module("nvEncMFTH264x.dll"), encoder("h264_mf"));
        assert_eq!(classify_module("nvEncodeAPI64.dll"), encoder("h264_nvenc"));
        assert_eq!(classify_module("amfrt64.dll"), encoder("h264_amf"));
        assert_eq!(
            classify_module("igd10iumd64.dll"),
            Fault::Driver(&["h264_qsv", "h264_mf"])
        );
        assert_eq!(
            classify_module("libmfxhw64.dll"),
            Fault::Driver(&["h264_qsv", "h264_mf"])
        );
        assert_eq!(
            classify_module("nvwgf2umx.dll"),
            Fault::Driver(&["h264_nvenc", "h264_mf"])
        );
        assert_eq!(
            classify_module("atiumd64.dll"),
            Fault::Driver(&["h264_amf", "h264_mf"])
        );
        for elsewhere in [
            "ntdll.dll",
            "KERNELBASE.dll",
            "ucrtbase.dll",
            "mfplat.dll",
            "d3d11.dll",
            "Cap.exe",
        ] {
            assert_eq!(classify_module(elsewhere), Fault::Elsewhere, "{elsewhere}");
        }
    }

    #[test]
    fn only_a_crash_in_an_encoder_or_its_driver_blames_it() {
        // The reported crash: Intel's encoder faulted with h264_mf live.
        assert_eq!(
            blamed_encoders(&crash(Some("mfx_mft_h264ve_64.dll"), &["h264_mf"])),
            ["h264_mf"]
        );
        // The encoder's own module names it even if the marker missed it.
        assert_eq!(
            blamed_encoders(&crash(Some("mfx_mft_h264ve_64.dll"), &[])),
            ["h264_mf"]
        );
        // A vendor driver blames only that vendor's live encoders.
        assert_eq!(
            blamed_encoders(&crash(Some("nvwgf2umx.dll"), &["h264_nvenc"])),
            ["h264_nvenc"]
        );
        assert_eq!(
            blamed_encoders(&crash(Some("nvwgf2umx.dll"), &["h264_qsv"])),
            Vec::<String>::new()
        );
        assert_eq!(
            blamed_encoders(&crash(Some("igd10iumd64.dll"), &["h264_nvenc", "h264_mf"])),
            ["h264_mf"]
        );
        assert!(blamed_encoders(&crash(Some("igd10iumd64.dll"), &[])).is_empty());
        // Windows, Cap, unknown modules and no module blame nothing.
        for module in [
            Some("ntdll.dll"),
            Some("ucrtbase.dll"),
            Some("Cap.exe"),
            None,
        ] {
            assert!(
                blamed_encoders(&crash(module, &["h264_nvenc"])).is_empty(),
                "{module:?}"
            );
        }
        // A kill or force quit with an encoder live leaves no crash record.
        let killed = UncleanEnd {
            hardware_encoders: vec!["h264_mf".into()],
            ..Default::default()
        };
        assert!(blamed_encoders(&killed).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_libraries_are_classified_by_session_kind() {
        const VAAPI: Fault = Fault::Driver(&["h264_vaapi", "vaapi_decode", "linux_gpu_input"]);
        const NVIDIA: Fault = Fault::Driver(&["h264_nvenc", "cuda_decode", "linux_gpu_input"]);
        assert_eq!(
            classify_module("libnvidia-encode.so.1"),
            Fault::Encoder("h264_nvenc")
        );
        assert_eq!(
            classify_module("libnvcuvid.so.1"),
            Fault::Encoder("cuda_decode")
        );
        for nvidia in [
            "libcuda.so.1",
            "libnvidia-glcore.so.550.120",
            "libnvidia-eglcore.so.550.120",
            "libEGL_nvidia.so.0",
            "libGLX_nvidia.so.0",
        ] {
            assert_eq!(classify_module(nvidia), NVIDIA, "{nvidia}");
        }
        for vaapi in [
            "libva.so.2",
            "libva-drm.so.2.2000.0",
            "iHD_drv_video.so",
            "i965_drv_video.so",
            "radeonsi_drv_video.so",
            "nvidia_drv_video.so",
            "iHD_drv_video.so (deleted)",
            "libigdgmm.so.12.4.0",
            "libgallium-24.2.8-1ubuntu1~24.04.1.so",
            "libdrm_amdgpu.so.1.0.0",
            "libdrm.so.2",
        ] {
            assert_eq!(classify_module(vaapi), VAAPI, "{vaapi}");
        }
        for elsewhere in [
            "libc.so.6",
            "libstdc++.so.6",
            "libavcodec.so.61",
            "libvulkan_radeon.so",
            "libwayland-client.so.0",
            "cap-gpui",
            "Cap.AppImage",
        ] {
            assert_eq!(classify_module(elsewhere), Fault::Elsewhere, "{elsewhere}");
        }

        // A VA-API driver fault blames the live VA-API sessions only.
        assert_eq!(
            blamed_encoders(&crash(
                Some("iHD_drv_video.so"),
                &["h264_vaapi", "h264_nvenc"]
            )),
            ["h264_vaapi"]
        );
        assert_eq!(
            blamed_encoders(&crash(Some("libva.so.2"), &["vaapi_decode"])),
            ["vaapi_decode"]
        );
        assert!(blamed_encoders(&crash(Some("libva.so.2"), &["h264_nvenc"])).is_empty());
        // With export's GPU input live, a hardware fault turns off GPU input
        // only; the encoder stays on for CPU frames.
        assert_eq!(
            blamed_encoders(&crash(
                Some("iHD_drv_video.so"),
                &["h264_vaapi", "linux_gpu_input"]
            )),
            ["linux_gpu_input"]
        );
        assert_eq!(
            blamed_encoders(&crash(
                Some("libnvidia-encode.so.1"),
                &["h264_nvenc", "linux_gpu_input"]
            )),
            ["linux_gpu_input"]
        );
        assert!(
            blamed_encoders(&crash(
                Some("libc.so.6"),
                &["h264_vaapi", "linux_gpu_input"]
            ))
            .is_empty()
        );
        assert_eq!(
            blamed_encoders(&crash(Some("libnvidia-encode.so.1"), &[])),
            ["h264_nvenc"]
        );
        assert_eq!(
            blamed_encoders(&crash(Some("libcuda.so.1"), &["cuda_decode", "h264_vaapi"])),
            ["cuda_decode"]
        );
        for module in [Some("libc.so.6"), Some("cap-gpui"), None] {
            assert!(
                blamed_encoders(&crash(module, &["h264_vaapi", "vaapi_decode"])).is_empty(),
                "{module:?}"
            );
        }
    }

    #[test]
    fn a_crash_disables_its_encoder_until_the_next_version() {
        let disabled = |version: &str, encoders: &[&str]| Disabled {
            version: version.into(),
            encoders: encoders.iter().map(|name| name.to_string()).collect(),
        };
        let mf = ["h264_mf".to_string()];
        let qsv = ["h264_qsv".to_string()];

        assert_eq!(next_disabled(None, &[], "0.6.2"), None);
        assert_eq!(
            next_disabled(None, &mf, "0.6.2"),
            Some(disabled("0.6.2", &["h264_mf"]))
        );
        // Carries over, and the next encoder that crashes joins it.
        let after_mf = disabled("0.6.2", &["h264_mf"]);
        assert_eq!(
            next_disabled(Some(&after_mf), &[], "0.6.2"),
            Some(after_mf.clone())
        );
        assert_eq!(
            next_disabled(Some(&after_mf), &qsv, "0.6.2"),
            Some(disabled("0.6.2", &["h264_mf", "h264_qsv"]))
        );
        assert_eq!(
            next_disabled(Some(&after_mf), &mf, "0.6.2"),
            Some(after_mf.clone())
        );
        // An update gives every encoder another try.
        assert_eq!(next_disabled(Some(&after_mf), &[], "0.6.3"), None);
        assert_eq!(
            next_disabled(Some(&after_mf), &qsv, "0.6.3"),
            Some(disabled("0.6.3", &["h264_qsv"]))
        );
        // The stored shape round-trips.
        assert_eq!(Disabled::from_value(&after_mf.to_value()), Some(after_mf));
        assert_eq!(Disabled::from_value(&serde_json::json!("0.6.2")), None);
    }
}

/// Each launch runs in a child copy of this test binary: crash capture, the
/// encoder observer and the disabled list are all process-wide.
#[cfg(all(test, windows))]
mod process_tests {
    use std::{
        path::{Path, PathBuf},
        process::Command,
    };

    const CHILD: &str = "CAP_ENCODER_RECOVERY_CHILD";
    const LOGS: &str = "CAP_ENCODER_RECOVERY_LOGS";
    const TRACE_FILE: &str = "trace.log";
    const RECORD_TEST: &str = "encoder_recovery::process_tests::next_launch_after_an_encoder_crash_records_with_the_next_encoder";
    const NTDLL_CRASH: &str = "native crash: unhandled exception 0xc0000005 at 0x00007ffdc1a2f0e1 in ntdll.dll+0x0002f0e1\r\n";
    /// The line the reported crash left in the crash record.
    const INTEL_MFT_CRASH: &str = "native crash: unhandled exception 0xc0000005 at 0x00007ffda598ccd0 in mfx_mft_h264ve_64.dll+0x0013ccd0\r\n";

    /// Startup as `main` runs it: crash capture, then encoder recovery.
    fn start(logs: &Path) -> Option<crate::crash_capture::UncleanEnd> {
        let trace = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join(TRACE_FILE))
            .unwrap();
        let _ = tracing_subscriber::fmt()
            .with_writer(std::sync::Mutex::new(trace))
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .try_init();
        crate::crash_capture::install(logs);
        let previous = crate::crash_capture::begin_session(logs);
        super::configure(previous.as_ref());
        previous
    }

    fn child(kind: &str) -> bool {
        if std::env::var(CHILD).as_deref() != Ok(kind) {
            return false;
        }
        let logs = PathBuf::from(std::env::var(LOGS).unwrap());
        start(&logs);
        match kind {
            // A recording encoder opened with Media Foundation first, as the
            // NVIDIA order reaches it once NVENC fails its self-test.
            "record" => {
                ffmpeg::init().unwrap();
                let mut output = ffmpeg::format::output(&logs.join("out.mp4")).unwrap();
                let info = cap_media_info::VideoInfo::from_raw_ffmpeg(
                    ffmpeg::format::Pixel::NV12,
                    1280,
                    720,
                    30,
                );
                let encoder = cap_enc_ffmpeg::h264::H264Encoder::builder(info)
                    .with_encoder_priority_override(&["h264_mf", "libx264"])
                    .build(&mut output)
                    .unwrap();
                println!("selected encoder={}", encoder.codec_name());
                drop(encoder);
                crate::crash_capture::mark_clean_exit();
            }
            // A native fault while Media Foundation's encoder is live.
            "fault" => {
                let _session =
                    cap_enc_ffmpeg::hardware_crash::HardwareEncoderSession::begin("h264_mf");
                unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1) }
            }
            _ => {}
        }
        true
    }

    struct Launch {
        stdout: String,
        trace: String,
        success: bool,
    }

    fn launch(test: &str, kind: &str, logs: &Path) -> Launch {
        let _ = std::fs::remove_file(logs.join(TRACE_FILE));
        let output = Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, kind)
            .env(LOGS, logs)
            .env("CAP_GPUI_TAURI_STORE", logs.join("store"))
            .output()
            .unwrap();
        Launch {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            trace: std::fs::read_to_string(logs.join(TRACE_FILE)).unwrap_or_default(),
            success: output.status.success(),
        }
    }

    /// What each launch chose, for the test output.
    fn report(label: &str, launch: &Launch) {
        let lines = launch
            .stdout
            .lines()
            .chain(launch.trace.lines())
            .filter(|line| {
                line.contains("selected encoder=")
                    || line.contains("h264_mf")
                    || line.contains("hardware video encoder")
            });
        println!("--- {label}");
        for line in lines {
            println!("{line}");
        }
    }

    fn tried_media_foundation(trace: &str) -> bool {
        trace.lines().any(|line| {
            line.contains("encoder=h264_mf")
                && (line.contains("self-test") || line.contains("Selected hardware H264 encoder"))
        })
    }

    #[test]
    fn next_launch_after_an_encoder_crash_records_with_the_next_encoder() {
        if child("record") {
            return;
        }
        assert!(
            ffmpeg::encoder::find_by_name("h264_mf").is_some(),
            "this FFmpeg build has no h264_mf"
        );

        // Without a crash, recording hands Media Foundation the encode.
        let clean = tempfile::tempdir().unwrap();
        let first = launch(RECORD_TEST, "record", clean.path());
        report("clean previous session", &first);
        assert!(first.success, "{}\n{}", first.stdout, first.trace);
        assert!(tried_media_foundation(&first.trace), "{}", first.trace);

        // The marker and crash record the reported crash left behind.
        let crashed = tempfile::tempdir().unwrap();
        std::fs::write(
            crashed.path().join("cap-gpui.session"),
            format!(
                "pid=1 started=2026-11-01T14:53:29.189Z version={} hwenc=h264_mf\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        std::fs::write(
            crashed.path().join(crate::crash_capture::CRASH_FILE),
            INTEL_MFT_CRASH,
        )
        .unwrap();
        let next = launch(RECORD_TEST, "record", crashed.path());
        report("after the Intel encoder crash", &next);
        assert!(next.success, "{}\n{}", next.stdout, next.trace);
        assert!(
            next.trace
                .contains("crashed inside a hardware video encoder"),
            "{}",
            next.trace
        );
        assert!(
            next.trace.lines().any(|line| line
                .contains("Skipping hardware H264 encoder disabled after it crashed Cap")
                && line.contains("encoder=h264_mf")),
            "{}",
            next.trace
        );
        assert!(!tried_media_foundation(&next.trace), "{}", next.trace);
        assert!(
            next.stdout.contains("selected encoder=libx264"),
            "{}",
            next.stdout
        );

        // A crash in Windows itself with Media Foundation live is not blamed on it.
        let system = tempfile::tempdir().unwrap();
        std::fs::write(
            system.path().join("cap-gpui.session"),
            format!(
                "pid=1 started=2026-11-01T14:53:29.189Z version={} hwenc=h264_mf\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        std::fs::write(
            system.path().join(crate::crash_capture::CRASH_FILE),
            NTDLL_CRASH,
        )
        .unwrap();
        let after_system = launch(RECORD_TEST, "record", system.path());
        report("after a crash in ntdll", &after_system);
        assert!(
            after_system.success,
            "{}\n{}",
            after_system.stdout, after_system.trace
        );
        assert!(
            after_system
                .trace
                .contains("crashed outside the live hardware video encoders"),
            "{}",
            after_system.trace
        );
        assert!(
            tried_media_foundation(&after_system.trace),
            "{}",
            after_system.trace
        );

        // A clean launch after it keeps Media Foundation off in this version.
        let after = launch(RECORD_TEST, "record", crashed.path());
        report("the launch after that", &after);
        assert!(after.success, "{}\n{}", after.stdout, after.trace);
        assert!(
            after.trace.contains("stay off after a crash"),
            "{}",
            after.trace
        );
        assert!(!tried_media_foundation(&after.trace), "{}", after.trace);
        assert!(
            after.stdout.contains("selected encoder=libx264"),
            "{}",
            after.stdout
        );
    }

    /// A real fault with an encoder live leaves what the next launch reads:
    /// the encoder in the marker and the faulting module in the crash record.
    #[test]
    fn a_fault_with_an_encoder_live_is_recorded_for_the_next_launch() {
        if child("fault") {
            return;
        }
        let logs = tempfile::tempdir().unwrap();
        let died = launch(
            "encoder_recovery::process_tests::a_fault_with_an_encoder_live_is_recorded_for_the_next_launch",
            "fault",
            logs.path(),
        );
        assert!(!died.success);
        let marker = std::fs::read_to_string(logs.path().join("cap-gpui.session")).unwrap();
        assert!(marker.contains(" hwenc=h264_mf"), "{marker}");
        let crash_log =
            std::fs::read_to_string(logs.path().join(crate::crash_capture::CRASH_FILE)).unwrap();
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_string_lossy();
        assert!(crash_log.contains(&format!(" in {own}+0x")), "{crash_log}");

        // That fault was in Cap's own code, so the next launch keeps the encoder.
        let next = launch(RECORD_TEST, "record", logs.path());
        report("after a fault in Cap's own code", &next);
        assert!(next.success, "{}\n{}", next.stdout, next.trace);
        assert!(
            next.trace
                .contains("crashed outside the live hardware video encoders"),
            "{}",
            next.trace
        );
        assert!(tried_media_foundation(&next.trace), "{}", next.trace);
    }
}

/// Linux: the whole loop with real faults. Each launch runs in a child copy of
/// this test binary, as on Windows; a crash is a real signal through
/// `crash_capture`'s handler, inside the real libva where one is installed.
#[cfg(all(test, target_os = "linux"))]
mod linux_process_tests {
    use std::{
        path::{Path, PathBuf},
        process::Command,
    };

    const CHILD: &str = "CAP_ENCODER_RECOVERY_CHILD";
    const LOGS: &str = "CAP_ENCODER_RECOVERY_LOGS";
    const SESSION: &str = "CAP_ENCODER_RECOVERY_SESSION";
    const TRACE_FILE: &str = "trace.log";
    const TESTS: &str = "encoder_recovery::linux_process_tests::";

    fn start(logs: &Path) {
        let trace = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join(TRACE_FILE))
            .unwrap();
        let _ = tracing_subscriber::fmt()
            .with_writer(std::sync::Mutex::new(trace))
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .try_init();
        crate::crash_capture::install(logs);
        let previous = crate::crash_capture::begin_session(logs);
        super::configure(previous.as_ref());
    }

    fn child(kind: &str) -> bool {
        if std::env::var(CHILD).as_deref() != Ok(kind) {
            return false;
        }
        let logs = PathBuf::from(std::env::var(LOGS).unwrap());
        start(&logs);
        match kind {
            // A recording encoder with VA-API first, as a host with an Intel
            // or AMD render node orders it.
            "record" => {
                for name in [
                    "h264_vaapi",
                    "vaapi_decode",
                    "h264_nvenc",
                    "cuda_decode",
                    "linux_gpu_input",
                ] {
                    if cap_enc_ffmpeg::hardware_crash::hardware_encoder_disabled(name) {
                        println!("disabled={name}");
                    }
                }
                ffmpeg::init().unwrap();
                let mut output = ffmpeg::format::output(&logs.join("out.mp4")).unwrap();
                let info = cap_media_info::VideoInfo::from_raw_ffmpeg(
                    ffmpeg::format::Pixel::NV12,
                    1280,
                    720,
                    30,
                );
                let encoder = cap_enc_ffmpeg::h264::H264Encoder::builder(info)
                    .with_encoder_priority_override(&["h264_vaapi", "libx264"])
                    .build(&mut output)
                    .unwrap();
                println!("selected encoder={}", encoder.codec_name());
                drop(encoder);
                crate::crash_capture::mark_clean_exit();
            }
            // A hardware session goes live and the debug hook faults where
            // `CAP_GPUI_TEST_HW_CRASH` says.
            "session" => {
                let name = std::env::var(SESSION).unwrap();
                let _session = cap_enc_ffmpeg::hardware_crash::HardwareEncoderSession::begin(&name);
                println!("survived");
            }
            "abort" => {
                let _session =
                    cap_enc_ffmpeg::hardware_crash::HardwareEncoderSession::begin("h264_vaapi");
                std::process::abort();
            }
            _ => {}
        }
        true
    }

    struct Launch {
        stdout: String,
        trace: String,
        success: bool,
    }

    fn launch(test: &str, kind: &str, logs: &Path, env: &[(&str, &str)]) -> Launch {
        let _ = std::fs::remove_file(logs.join(TRACE_FILE));
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                &format!("{TESTS}{test}"),
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, kind)
            .env(LOGS, logs)
            .env("CAP_GPUI_TAURI_STORE", logs.join("store"))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        Launch {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            trace: std::fs::read_to_string(logs.join(TRACE_FILE)).unwrap_or_default(),
            success: output.status.success(),
        }
    }

    fn report(label: &str, launch: &Launch) {
        println!("--- {label}");
        for line in launch
            .stdout
            .lines()
            .chain(launch.trace.lines())
            .filter(|line| {
                line.contains("selected encoder=")
                    || line.contains("disabled=")
                    || line.contains("h264_vaapi")
                    || line.contains("hardware video encoder")
                    || line.contains("test hook")
            })
        {
            println!("{line}");
        }
    }

    fn crash_record(logs: &Path) -> String {
        std::fs::read_to_string(logs.join(crate::crash_capture::CRASH_FILE)).unwrap_or_default()
    }

    fn libva_installed() -> bool {
        let handle = unsafe { libc::dlopen(c"libva.so.2".as_ptr(), libc::RTLD_NOW) };
        !handle.is_null()
    }

    fn tried_vaapi(launch: &Launch) -> bool {
        !launch.trace.lines().any(|line| {
            line.contains("Skipping hardware H264 encoder disabled after it crashed Cap")
                && line.contains("encoder=h264_vaapi")
        })
    }

    const RECORD: &str = "next_launch_after_a_vaapi_fault_records_in_software";

    #[test]
    fn next_launch_after_a_vaapi_fault_records_in_software() {
        if child("record") || child("session") {
            return;
        }
        if !libva_installed() {
            eprintln!("libva.so.2 is not installed here; skipping");
            return;
        }
        let logs = tempfile::tempdir().unwrap();

        let first = launch(RECORD, "record", logs.path(), &[]);
        report("clean start", &first);
        assert!(first.success, "{}\n{}", first.stdout, first.trace);
        assert!(tried_vaapi(&first), "{}", first.trace);

        // VA-API's driver code faults while the encoder is live.
        let died = launch(
            RECORD,
            "session",
            logs.path(),
            &[
                (SESSION, "h264_vaapi"),
                ("CAP_GPUI_TEST_HW_CRASH", "h264_vaapi"),
            ],
        );
        report("fault in libva with h264_vaapi live", &died);
        assert!(!died.success && !died.stdout.contains("survived"));
        let marker = std::fs::read_to_string(logs.path().join("cap-gpui.session")).unwrap();
        assert!(marker.contains(" hwenc=h264_vaapi"), "{marker}");
        let record = crash_record(logs.path());
        println!("{record}");
        assert!(record.contains(" in libva.so.2"), "{record}");

        // The next launch skips VA-API and records with libx264.
        let next = launch(RECORD, "record", logs.path(), &[]);
        report("after the libva fault", &next);
        assert!(next.success, "{}\n{}", next.stdout, next.trace);
        assert!(
            next.trace
                .contains("crashed inside a hardware video encoder"),
            "{}",
            next.trace
        );
        assert!(
            next.stdout.contains("disabled=h264_vaapi"),
            "{}",
            next.stdout
        );
        assert!(
            !next.stdout.contains("disabled=vaapi_decode"),
            "{}",
            next.stdout
        );
        assert!(!tried_vaapi(&next), "{}", next.trace);
        assert!(
            next.stdout.contains("selected encoder=libx264"),
            "{}",
            next.stdout
        );

        // And the launch after that still does, in this version.
        let after = launch(RECORD, "record", logs.path(), &[]);
        report("the launch after that", &after);
        assert!(after.success);
        assert!(
            after.trace.contains("stay off after a crash"),
            "{}",
            after.trace
        );
        assert!(!tried_vaapi(&after), "{}", after.trace);
    }

    #[test]
    fn a_vaapi_decode_fault_turns_off_vaapi_decode_only() {
        if child("record") || child("session") {
            return;
        }
        if !libva_installed() {
            eprintln!("libva.so.2 is not installed here; skipping");
            return;
        }
        let logs = tempfile::tempdir().unwrap();
        let test = "a_vaapi_decode_fault_turns_off_vaapi_decode_only";
        let died = launch(
            test,
            "session",
            logs.path(),
            &[
                (SESSION, "vaapi_decode"),
                ("CAP_GPUI_TEST_HW_CRASH", "vaapi_decode"),
            ],
        );
        report("fault in libva with vaapi_decode live", &died);
        assert!(!died.success);
        let next = launch(test, "record", logs.path(), &[]);
        report("after the decode fault", &next);
        assert!(next.success, "{}\n{}", next.stdout, next.trace);
        assert!(
            next.stdout.contains("disabled=vaapi_decode"),
            "{}",
            next.stdout
        );
        assert!(
            !next.stdout.contains("disabled=h264_vaapi"),
            "{}",
            next.stdout
        );
        assert!(tried_vaapi(&next), "{}", next.trace);
    }

    /// Faults that are not VA-API's: Cap's own code and an abort in libc,
    /// both with the VA-API encoder live. Neither turns it off.
    #[test]
    fn faults_outside_hardware_libraries_keep_the_encoder() {
        if child("record") || child("session") || child("abort") {
            return;
        }
        let test = "faults_outside_hardware_libraries_keep_the_encoder";
        for (label, kind, env) in [
            (
                "fault in Cap's own code",
                "session",
                &[
                    (SESSION, "h264_vaapi"),
                    ("CAP_GPUI_TEST_HW_CRASH", "h264_vaapi:cap"),
                ][..],
            ),
            ("abort", "abort", &[][..]),
        ] {
            let logs = tempfile::tempdir().unwrap();
            let died = launch(test, kind, logs.path(), env);
            report(label, &died);
            assert!(!died.success);
            println!("{}", crash_record(logs.path()));
            let next = launch(test, "record", logs.path(), &[]);
            report(&format!("after {label}"), &next);
            assert!(next.success, "{}\n{}", next.stdout, next.trace);
            assert!(
                next.trace
                    .contains("crashed outside the live hardware video encoders"),
                "{label}: {}",
                next.trace
            );
            assert!(
                !next.stdout.contains("disabled="),
                "{label}: {}",
                next.stdout
            );
            assert!(tried_vaapi(&next), "{label}: {}", next.trace);
        }
    }

    /// A VA-API driver fault while export's GPU input was live turns off
    /// GPU input only. A second fault, with GPU input no longer live,
    /// follows the normal rule and turns off the encoder.
    #[test]
    fn a_fault_with_gpu_input_live_turns_off_gpu_input_first() {
        if child("record") {
            return;
        }
        let test = "a_fault_with_gpu_input_live_turns_off_gpu_input_first";
        let logs = tempfile::tempdir().unwrap();
        let seed = |live: &str| {
            std::fs::write(
                logs.path().join("cap-gpui.session"),
                format!(
                    "pid=1 started=2026-12-08T21:00:00.000Z version={} hwenc={live}\n",
                    env!("CARGO_PKG_VERSION")
                ),
            )
            .unwrap();
            std::fs::write(
                logs.path().join(crate::crash_capture::CRASH_FILE),
                "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000008 pid 1\n\
                 native crash: pc 0x00007f3a1c2d3e4f in iHD_drv_video.so+0x0000000000023e4f\n",
            )
            .unwrap();
        };
        seed("h264_vaapi,linux_gpu_input");
        let first = launch(test, "record", logs.path(), &[]);
        report("after a VA-API fault with GPU input live", &first);
        assert!(first.success, "{}\n{}", first.stdout, first.trace);
        assert!(
            first.stdout.contains("disabled=linux_gpu_input"),
            "{}",
            first.stdout
        );
        assert!(
            !first.stdout.contains("disabled=h264_vaapi"),
            "{}",
            first.stdout
        );

        seed("h264_vaapi");
        let second = launch(test, "record", logs.path(), &[]);
        report("after a second VA-API fault, GPU input off", &second);
        assert!(second.success, "{}\n{}", second.stdout, second.trace);
        assert!(
            second.stdout.contains("disabled=h264_vaapi"),
            "{}",
            second.stdout
        );
    }

    /// The marker and crash record an NVENC driver fault leaves (as the
    /// handler writes them), for hosts without an NVIDIA GPU.
    #[test]
    fn an_nvenc_fault_record_turns_off_nvenc_only() {
        if child("record") {
            return;
        }
        let logs = tempfile::tempdir().unwrap();
        std::fs::write(
            logs.path().join("cap-gpui.session"),
            format!(
                "pid=1 started=2026-12-08T21:00:00.000Z version={} hwenc=h264_nvenc\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        std::fs::write(
            logs.path().join(crate::crash_capture::CRASH_FILE),
            "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000008 pid 1\n\
             native crash: pc 0x00007f3a1c2d3e4f in libnvidia-encode.so.550.120+0x0000000000023e4f\n",
        )
        .unwrap();
        let next = launch(
            "an_nvenc_fault_record_turns_off_nvenc_only",
            "record",
            logs.path(),
            &[],
        );
        report("after an NVENC fault", &next);
        assert!(next.success, "{}\n{}", next.stdout, next.trace);
        assert!(
            next.stdout.contains("disabled=h264_nvenc"),
            "{}",
            next.stdout
        );
        assert!(
            !next.stdout.contains("disabled=h264_vaapi"),
            "{}",
            next.stdout
        );
    }
}
