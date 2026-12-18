//! Windows capture helpers for protected Studio recordings.
//!
//! Two copies of the app run as capture helpers (`--capture-helper`). Each
//! one captures the target with Windows Graphics Capture on the pipeline's
//! adapter and copies every frame into a fixed pool of shared D3D11 textures
//! (NT handles, keyed mutex). The pipeline opens the pool on its own device
//! and reads frames from it exactly as it reads a captured frame; only small
//! control messages travel over the helper's stdin and stdout, which are
//! anonymous pipes the helper inherits. `crate::standby` owns the protocol
//! and the failover rules.

use crate::{
    output_pipeline::{self, PipelineHealthEvent},
    screen_capture::{Direct3DCapture, ScreenFrame, VideoFrame, cadence::FrameCadenceGate},
    sources::screen_capture::{
        FirstScreenFrame, VideoControl, WindowsFrameScaler, ask_device_state_at_stop,
    },
    standby::{self, Decision, Gate, HelperMessage, PipelineMessage, Ring, Supervisor, Watchdog},
};
use anyhow::{Context, anyhow, bail};
use cap_media_info::VideoInfo;
use cap_timestamp::{PerformanceCounterTimestamp, Timestamp};
use futures::channel::{mpsc, oneshot};
use scap_targets::{Display, DisplayId, Window, WindowId};
use serde::{Deserialize, Serialize};
use std::{
    io,
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant},
};
use tracing::*;
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
                D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Device,
                ID3D11Device1, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
            },
            Dxgi::{
                Common::DXGI_SAMPLE_DESC, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE,
                IDXGIDevice, IDXGIKeyedMutex, IDXGIResource1,
            },
        },
    },
    core::{HSTRING, Interface, PCWSTR},
};

/// The role argument that starts a capture helper.
pub const HELPER_ARG: &str = "--capture-helper";
/// Shared textures per helper beyond its ring (`standby::ring_depth` for
/// the take's frame rate): the ring reaches the encoder in one burst at a
/// promotion, plus room for the next frame while the encoder reads that
/// burst. Measured: never more than the ring in flight.
const SPARE_SLOTS: u32 = 2;
/// The fewest shared textures a helper runs with: the shortest ring and its
/// spares. A GPU that cannot give a helper all it asks for gets a shorter
/// ring, down to this, rather than no protection.
const MIN_SLOTS: u32 = standby::RING_MIN as u32 + SPARE_SLOTS;
const KEY: u64 = 0;
const STOP_GRACE: Duration = Duration::from_millis(800);
const TARGET_LOST: &str = "target-lost: ";
/// A helper whose capture device was removed (a GPU reset or driver update)
/// or sits on another adapter than the pipeline's.
const DEVICE_LOST: &str = "device-lost: ";
/// A helper that could not create even the fewest shared textures it runs
/// with (the GPU is short of memory).
const NO_TEXTURES: &str = "no-textures: ";
/// First wait before a standby that could not find the target tries again;
/// doubles on each failure up to `STANDBY_RETRY_MAX`.
const STANDBY_RETRY: Duration = Duration::from_secs(1);
const STANDBY_RETRY_MAX: Duration = Duration::from_secs(30);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Set by each Studio recording as it is built: whether its screen capture
/// runs in capture helpers. Instant recordings never read it.
pub fn set_requested(requested: bool) {
    REQUESTED.store(requested, Ordering::Relaxed);
}

pub fn requested() -> bool {
    REQUESTED.load(Ordering::Relaxed)
}

fn launch_helper() -> io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .arg(HELPER_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

/// What a helper needs to capture exactly what the in-app source would.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelperConfig {
    pub name_prefix: String,
    pub slots: u32,
    pub adapter_luid: (u32, i32),
    pub display_id: DisplayId,
    /// Which display was recorded. A display change hands out new monitor
    /// handles, so a helper started later finds the display by this when the
    /// handle is gone.
    pub display_key: Option<DisplayKey>,
    pub window_id: Option<WindowId>,
    pub width: u32,
    pub height: u32,
    pub crop: Option<[u32; 4]>,
    pub cursor: Option<bool>,
    pub border_required: Option<bool>,
    pub min_update_interval_ns: Option<u64>,
    pub even_dimensions: bool,
    pub follow_item_size: bool,
    pub cadence_interval_hns: Option<i64>,
    pub refresh_pacing: bool,
}

fn slot_name(prefix: &str, slot: u32) -> HSTRING {
    HSTRING::from(format!("{prefix}-{slot}"))
}

fn adapter_luid(device: &ID3D11Device) -> windows::core::Result<(u32, i32)> {
    let dxgi: IDXGIDevice = device.cast()?;
    let desc = unsafe { dxgi.GetAdapter()?.GetDesc()? };
    Ok((desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart))
}

fn protect(device: &ID3D11Device) {
    if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }
    }
}

/// `AcquireSync` reports a timeout as a success code, which the bindings turn
/// into `Ok`, so read the raw result.
fn acquire(mutex: &IDXGIKeyedMutex, timeout_ms: u32) -> bool {
    let hr = unsafe {
        (Interface::vtable(mutex).AcquireSync)(Interface::as_raw(mutex), KEY, timeout_ms)
    };
    // S_OK, or WAIT_ABANDONED when the other side died holding it.
    hr.0 == 0 || hr.0 == 0x80
}

fn release(mutex: &IDXGIKeyedMutex) {
    unsafe {
        let _ = mutex.ReleaseSync(KEY);
    }
}

// ---------------------------------------------------------------------------
// Helper process
// ---------------------------------------------------------------------------

/// Runs a capture helper when the process was started with
/// [`HELPER_ARG`]; returns its exit code. `None` means this is not a helper.
pub fn run_if_requested() -> Option<i32> {
    if !std::env::args().skip(1).any(|arg| arg == HELPER_ARG) {
        return None;
    }
    let writer = Arc::new(HelperWriter::new());
    let code = match helper_main(writer.clone()) {
        Ok(()) => 0,
        Err(error) => {
            writer.send(&HelperMessage::Failed(format!("{error:#}")));
            1
        }
    };
    Some(code)
}

struct HelperWriter {
    out: Mutex<io::Stdout>,
    last: Mutex<Instant>,
}

impl HelperWriter {
    fn new() -> Self {
        Self {
            out: Mutex::new(io::stdout()),
            last: Mutex::new(Instant::now()),
        }
    }

    fn send(&self, message: &HelperMessage) -> bool {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        let ok = standby::write_message(&mut *out, message).is_ok();
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        ok
    }

    fn idle_for(&self) -> Duration {
        self.last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }
}

struct PoolSlot {
    texture: ID3D11Texture2D,
    mutex: IDXGIKeyedMutex,
    _handle: OwnedHandle,
    busy: bool,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

struct HelperState {
    slots: Vec<PoolSlot>,
    ring: Ring<u32>,
    active: bool,
    ready: bool,
    stopping: bool,
    seq: u64,
    dropped: u64,
    context: ID3D11DeviceContext,
    scaler: WindowsFrameScaler,
    width: u32,
    height: u32,
}

unsafe impl Send for HelperState {}

impl HelperState {
    fn free(&mut self, slot: u32) {
        if let Some(entry) = self.slots.get_mut(slot as usize) {
            entry.busy = false;
        }
    }

    fn on_frame(&mut self, frame: scap_direct3d::Frame, ticks: i64, writer: &HelperWriter) {
        if self.stopping || frame.width() == 0 || frame.height() == 0 {
            return;
        }
        let Some(slot) = self.slots.iter().position(|slot| !slot.busy) else {
            self.dropped += 1;
            return;
        };
        let scaled;
        let source = if frame.width() == self.width && frame.height() == self.height {
            frame.texture()
        } else {
            match self.scaler.scale_frame(&frame) {
                Some(frame) => {
                    scaled = frame;
                    scaled.texture()
                }
                None => {
                    self.dropped += 1;
                    return;
                }
            }
        };
        let entry = &mut self.slots[slot];
        if !acquire(&entry.mutex, 100) {
            self.dropped += 1;
            return;
        }
        unsafe { self.context.CopyResource(&entry.texture, source) };
        release(&entry.mutex);
        entry.busy = true;
        let slot = slot as u32;
        let timestamp_ns = (ticks.max(0) as u64).saturating_mul(100);
        if self.active {
            self.seq += 1;
            writer.send(&HelperMessage::Frame {
                seq: self.seq,
                timestamp_ns,
                slot,
            });
        } else {
            if let Some(old) = self.ring.push(timestamp_ns, slot) {
                self.free(old);
            }
            writer.send(&HelperMessage::Latest { timestamp_ns });
            if !self.ready {
                self.ready = true;
                writer.send(&HelperMessage::Ready);
            }
        }
    }

    fn activate(&mut self, after_ns: Option<u64>, writer: &HelperWriter) {
        self.active = true;
        let (send, drop) = self.ring.drain_after(after_ns);
        for slot in drop {
            self.free(slot);
        }
        for (timestamp_ns, slot) in send {
            self.seq += 1;
            writer.send(&HelperMessage::Frame {
                seq: self.seq,
                timestamp_ns,
                slot,
            });
        }
    }
}

enum HelperEvent {
    Done,
    Closed(String),
}

fn create_slot(
    device: &ID3D11Device,
    name: &HSTRING,
    width: u32,
    height: u32,
) -> anyhow::Result<PoolSlot> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: Direct3DCapture::PIXEL_FORMAT.as_dxgi(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0)
            as u32,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .context("create shared texture")?;
    let texture = texture.ok_or_else(|| anyhow!("no shared texture"))?;
    let resource: IDXGIResource1 = texture.cast()?;
    let handle = unsafe {
        resource.CreateSharedHandle(
            None,
            DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
            PCWSTR(name.as_ptr()),
        )
    }
    .context("name shared texture")?;
    let mutex: IDXGIKeyedMutex = texture.cast()?;
    Ok(PoolSlot {
        texture,
        mutex,
        _handle: OwnedHandle(handle),
        busy: false,
    })
}

fn capture_item(
    config: &HelperConfig,
) -> anyhow::Result<windows::Graphics::Capture::GraphicsCaptureItem> {
    Ok(match &config.window_id {
        Some(id) => Window::from_id_direct(id)
            .ok_or_else(|| anyhow!("{TARGET_LOST}window not found"))?
            .raw_handle()
            .try_as_capture_item()?,
        None => find_display(config)
            .ok_or_else(|| anyhow!("{TARGET_LOST}display not found"))?
            .raw_handle()
            .try_as_capture_item()?,
    })
}

/// What identifies a display across display changes and GPU driver restarts:
/// the monitor's device interface name, which stays the same, and the GDI
/// device name and physical size, which Windows can hand out again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayKey {
    monitor: Option<String>,
    device: String,
    size: (u32, u32),
}

pub(crate) fn display_key(display: &Display) -> Option<DisplayKey> {
    use windows::Win32::Graphics::Gdi::{
        DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, MONITORINFO, MONITORINFOEXW,
    };
    use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let found = unsafe {
        GetMonitorInfoW(
            display.raw_handle().inner(),
            &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
        )
    };
    if !found.as_bool() {
        return None;
    }
    let len = info
        .szDevice
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(info.szDevice.len());
    let mut monitor = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    let monitor = unsafe {
        EnumDisplayDevicesW(
            PCWSTR(info.szDevice.as_ptr()),
            0,
            &mut monitor,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
    }
    .as_bool()
    .then(|| {
        let len = monitor
            .DeviceID
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(monitor.DeviceID.len());
        String::from_utf16_lossy(&monitor.DeviceID[..len])
    })
    .filter(|id| !id.is_empty());
    let rect = info.monitorInfo.rcMonitor;
    Some(DisplayKey {
        monitor,
        device: String::from_utf16_lossy(&info.szDevice[..len]),
        size: (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        ),
    })
}

/// The recorded display: by its handle, or after a display change gave it a
/// new one, by `find_display_by_key`.
fn find_display(config: &HelperConfig) -> Option<Display> {
    if let Some(display) = Display::from_id(&config.display_id) {
        return Some(display);
    }
    find_display_by_key(config.display_key.as_ref()?)
}

/// The attached display on the same monitor, or with the same GDI device name
/// and size. Never another display: when neither matches, the recorded one is
/// gone.
pub(crate) fn find_display_by_key(wanted: &DisplayKey) -> Option<Display> {
    let displays = Display::list();
    let keys = displays.iter().map(display_key).collect::<Vec<_>>();
    let index = pick_display(wanted, &keys)?;
    displays.into_iter().nth(index)
}

/// Which of `keys` is the recorded display: the same monitor first. The GDI
/// name and size decide only when one side has no monitor name, since a
/// different monitor can come back under the recorded one's GDI name.
fn pick_display(wanted: &DisplayKey, keys: &[Option<DisplayKey>]) -> Option<usize> {
    keys.iter()
        .position(|key| {
            key.as_ref()
                .is_some_and(|key| wanted.monitor.is_some() && key.monitor == wanted.monitor)
        })
        .or_else(|| {
            keys.iter().position(|key| {
                key.as_ref().is_some_and(|key| {
                    key.device == wanted.device
                        && key.size == wanted.size
                        && (wanted.monitor.is_none() || key.monitor.is_none())
                })
            })
        })
}

fn helper_main(writer: Arc<HelperWriter>) -> anyhow::Result<()> {
    let mut input = io::BufReader::new(io::stdin());
    let config: HelperConfig = standby::read_message(&mut input)?
        .ok_or_else(|| anyhow!("pipeline closed before configuring the helper"))?;
    // Windows Graphics Capture needs WinRT on this thread; the helper never
    // touches Media Foundation, so it skips `thread_init`'s MFStartup.
    let _ = unsafe {
        windows::Win32::System::WinRT::RoInitialize(
            windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
        )
    };

    let device = crate::capture_pipeline::create_d3d_device().context("create D3D11 device")?;
    let luid = adapter_luid(&device)?;
    if luid != config.adapter_luid {
        bail!(
            "{DEVICE_LOST}helper adapter {luid:?} differs from the pipeline's {:?}",
            config.adapter_luid
        );
    }
    protect(&device);
    let context = unsafe { device.GetImmediateContext()? };
    let mut slots = Vec::with_capacity(config.slots as usize);
    for slot in 0..config.slots {
        match create_slot(
            &device,
            &slot_name(&config.name_prefix, slot),
            config.width,
            config.height,
        ) {
            Ok(created) => slots.push(created),
            Err(error) if slot >= MIN_SLOTS => {
                warn!(
                    error = %format!("{error:#}"),
                    kept = slot,
                    wanted = config.slots,
                    "Capture helper runs with fewer shared textures and a shorter ring"
                );
                break;
            }
            Err(error) => return Err(anyhow!("{NO_TEXTURES}{error:#}")),
        }
    }
    let kept = slots.len() as u32;

    let state = Arc::new(Mutex::new(HelperState {
        slots,
        ring: Ring::with_depth(kept.saturating_sub(SPARE_SLOTS) as usize),
        active: false,
        ready: false,
        stopping: false,
        seq: 0,
        dropped: 0,
        context,
        scaler: WindowsFrameScaler::new(
            config.width,
            config.height,
            Direct3DCapture::PIXEL_FORMAT,
            device.clone(),
        ),
        width: config.width,
        height: config.height,
    }));

    let settings = scap_direct3d::Settings {
        is_border_required: config.border_required,
        is_cursor_capture_enabled: config.cursor,
        min_update_interval: config.min_update_interval_ns.map(Duration::from_nanos),
        pixel_format: Direct3DCapture::PIXEL_FORMAT,
        crop: config.crop.map(|[left, top, right, bottom]| D3D11_BOX {
            left,
            top,
            right,
            bottom,
            front: 0,
            back: 1,
        }),
        // Only sizes WGC's own frame pool. Every frame is copied out inside the
        // callback, so the smallest pool is enough.
        fps: None,
        even_dimensions: config.even_dimensions,
        follow_item_size: config.follow_item_size,
    };

    let (events_tx, events_rx) = std_mpsc::channel::<HelperEvent>();
    let admission = config
        .cadence_interval_hns
        .filter(|_| config.refresh_pacing)
        .map(|interval| {
            let mut gate = FrameCadenceGate::nearest_deadline(interval);
            move |time: windows::Foundation::TimeSpan| gate.admit(time.Duration)
        });
    let mut capturer = scap_direct3d::Capturer::new_with_optional_admission(
        capture_item(&config)?,
        settings,
        admission,
        {
            let state = state.clone();
            let writer = writer.clone();
            let mut gate = config
                .cadence_interval_hns
                .filter(|_| !config.refresh_pacing)
                .map(FrameCadenceGate::new);
            move |frame| {
                let ticks = frame.inner().SystemRelativeTime()?.Duration;
                if let Some(gate) = gate.as_mut()
                    && !gate.admit(ticks)
                {
                    return Ok(());
                }
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_frame(frame, ticks, &writer);
                Ok(())
            }
        },
        {
            let events_tx = events_tx.clone();
            let device = device.clone();
            move || {
                let reason = match unsafe { device.GetDeviceRemovedReason() } {
                    Err(error) => {
                        format!("{DEVICE_LOST}device removed (0x{:08x})", error.code().0)
                    }
                    Ok(()) => format!("{TARGET_LOST}capture target lost"),
                };
                let _ = events_tx.send(HelperEvent::Closed(reason));
                Ok(())
            }
        },
        Some(device.clone()),
    )
    .map_err(|error| anyhow!("{error}"))?;

    writer.send(&HelperMessage::Hello {
        pid: std::process::id(),
        width: config.width,
        height: config.height,
        slots: kept,
    });
    capturer.start()?;

    std::thread::spawn({
        let state = state.clone();
        let writer = writer.clone();
        let events_tx = events_tx.clone();
        move || {
            loop {
                match standby::read_message::<_, PipelineMessage>(&mut input) {
                    Ok(Some(PipelineMessage::Activate { after_ns })) => state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .activate(after_ns, &writer),
                    Ok(Some(PipelineMessage::Release { slot })) => {
                        state.lock().unwrap_or_else(|e| e.into_inner()).free(slot)
                    }
                    // Pacing is Linux only for now.
                    Ok(Some(PipelineMessage::Pace { .. })) => {}
                    Ok(Some(PipelineMessage::Stop)) | Ok(None) | Err(_) => break,
                }
            }
            let _ = events_tx.send(HelperEvent::Done);
        }
    });
    // WGC calls the capture callback only when a frame arrives, so the
    // heartbeat runs on its own thread but goes out under the capture state
    // lock: a callback stuck inside it silences the helper.
    std::thread::spawn({
        let writer = writer.clone();
        let state = state.clone();
        move || {
            loop {
                std::thread::sleep(standby::HEARTBEAT_INTERVAL / 2);
                let _capture = state.lock().unwrap_or_else(|e| e.into_inner());
                if writer.idle_for() >= standby::HEARTBEAT_INTERVAL
                    && !writer.send(&HelperMessage::Heartbeat)
                {
                    break;
                }
            }
        }
    });

    let event = events_rx.recv().unwrap_or(HelperEvent::Done);
    state.lock().unwrap_or_else(|e| e.into_inner()).stopping = true;
    let _ = capturer.stop();
    match event {
        HelperEvent::Done => {
            writer.send(&HelperMessage::Ended);
            Ok(())
        }
        HelperEvent::Closed(reason) => Err(anyhow!(reason)),
    }
}

// ---------------------------------------------------------------------------
// Pipeline side
// ---------------------------------------------------------------------------

struct OpenedSlot {
    texture: ID3D11Texture2D,
    mutex: IDXGIKeyedMutex,
}

unsafe impl Send for OpenedSlot {}
unsafe impl Sync for OpenedSlot {}

struct FrameReader {
    device: ID3D11Device,
    context: Mutex<(ID3D11DeviceContext, Option<ID3D11Texture2D>)>,
}

unsafe impl Send for FrameReader {}
unsafe impl Sync for FrameReader {}

/// A frame a capture helper wrote into one of its shared textures, opened on
/// the pipeline's device. Dropping it hands the texture back to the helper.
///
/// When the encoder holds nearly every shared texture, the frame is copied on
/// the GPU into a texture of the pipeline's own and its shared texture goes
/// back to the helper at once, so the active helper always has one to write
/// to.
pub struct SharedFrame {
    slot: Arc<OpenedSlot>,
    reader: Arc<FrameReader>,
    _release: Option<SlotRelease>,
    copied: Option<CopiedFrame>,
    width: u32,
    height: u32,
}

/// Most memory the copies may hold, beyond the helper's ring.
const COPY_BUDGET_BYTES: usize = 256 * 1024 * 1024;

/// Textures for copied frames. Past `limit` in use, a frame the encoder has
/// no room for is dropped, as the in-app capture drops one when the encoder
/// holds all of its frames.
struct CopyPool {
    device: ID3D11Device,
    free: Mutex<Vec<ID3D11Texture2D>>,
    in_use: std::sync::atomic::AtomicUsize,
    limit: usize,
}

unsafe impl Send for CopyPool {}
unsafe impl Sync for CopyPool {}

impl CopyPool {
    fn new(device: ID3D11Device, ring: usize, width: u32, height: u32) -> Self {
        let frame_bytes = (width as usize * height as usize * 4).max(1);
        Self {
            device,
            free: Mutex::new(Vec::new()),
            in_use: Default::default(),
            limit: ring.max(COPY_BUDGET_BYTES / frame_bytes),
        }
    }

    fn take(&self, width: u32, height: u32) -> Option<ID3D11Texture2D> {
        if self.in_use.load(Ordering::Relaxed) >= self.limit {
            return None;
        }
        let texture = match self.free.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            Some(texture) => texture,
            None => {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: Direct3DCapture::PIXEL_FORMAT.as_dxgi(),
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut texture = None;
                unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.ok()?;
                texture?
            }
        };
        self.in_use.fetch_add(1, Ordering::Relaxed);
        Some(texture)
    }

    fn give(&self, texture: ID3D11Texture2D) {
        self.free
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(texture);
        self.in_use.fetch_sub(1, Ordering::Relaxed);
    }
}

struct CopiedFrame {
    texture: Option<ID3D11Texture2D>,
    pool: Arc<CopyPool>,
}

impl Drop for CopiedFrame {
    fn drop(&mut self) {
        if let Some(texture) = self.texture.take() {
            self.pool.give(texture);
        }
    }
}

enum CopyOut {
    Copied,
    OverBudget,
    Failed,
}

unsafe impl Send for SharedFrame {}

struct SlotRelease {
    to_helper: std_mpsc::Sender<PipelineMessage>,
    slot: u32,
    in_flight: Arc<std::sync::atomic::AtomicUsize>,
}

impl Drop for SlotRelease {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
        let _ = self
            .to_helper
            .send(PipelineMessage::Release { slot: self.slot });
    }
}

impl SharedFrame {
    pub fn texture(&self) -> &ID3D11Texture2D {
        self.copied
            .as_ref()
            .and_then(|copied| copied.texture.as_ref())
            .unwrap_or(&self.slot.texture)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn as_ffmpeg(&self) -> Result<ffmpeg::frame::Video, windows::core::Error> {
        match self
            .copied
            .as_ref()
            .and_then(|copied| copied.texture.as_ref())
        {
            Some(texture) => self.read(texture, None),
            None => self.read(&self.slot.texture, Some(&self.slot.mutex)),
        }
    }

    /// Copies the frame on the GPU into a texture of the pipeline's own and
    /// hands its shared texture back to the helper. Only queues the copy; the
    /// encoder's read waits for it. Unchanged unless `Copied`.
    fn copy_out(&mut self, pool: &Arc<CopyPool>) -> CopyOut {
        let Some(texture) = pool.take(self.width, self.height) else {
            return CopyOut::OverBudget;
        };
        let copied = {
            let guard = self
                .reader
                .context
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if acquire(&self.slot.mutex, 100) {
                unsafe { guard.0.CopyResource(&texture, &self.slot.texture) };
                release(&self.slot.mutex);
                true
            } else {
                false
            }
        };
        if !copied {
            pool.give(texture);
            return CopyOut::Failed;
        }
        self.copied = Some(CopiedFrame {
            texture: Some(texture),
            pool: pool.clone(),
        });
        self._release = None;
        CopyOut::Copied
    }

    fn read(
        &self,
        source: &ID3D11Texture2D,
        mutex: Option<&IDXGIKeyedMutex>,
    ) -> Result<ffmpeg::frame::Video, windows::core::Error> {
        // After a GPU reset every frame still queued would wait out the keyed
        // mutex below, so a long queue would hold Stop for many seconds.
        unsafe { self.reader.device.GetDeviceRemovedReason() }?;
        let timeout = || windows::core::Error::from(windows::core::HRESULT(0x8000_000Au32 as i32));
        let mut guard = self
            .reader
            .context
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (context, staging) = &mut *guard;
        if staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.width,
                Height: self.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: Direct3DCapture::PIXEL_FORMAT.as_dxgi(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut texture = None;
            unsafe {
                self.reader
                    .device
                    .CreateTexture2D(&desc, None, Some(&mut texture))?
            };
            *staging = texture;
        }
        let staging = staging.as_ref().ok_or_else(timeout)?;
        if let Some(mutex) = mutex
            && !acquire(mutex, 200)
        {
            return Err(timeout());
        }
        unsafe { context.CopyResource(staging, source) };
        if let Some(mutex) = mutex {
            release(mutex);
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))? };
        let result: Result<ffmpeg::frame::Video, windows::core::Error> = (|| {
            let mut frame =
                scap_ffmpeg::pooled_frame(ffmpeg::format::Pixel::RGBA, self.width, self.height)?;
            let row = self.width as usize * 4;
            let src_stride = mapped.RowPitch as usize;
            let dest_stride = frame.stride(0);
            let src = unsafe {
                std::slice::from_raw_parts(
                    mapped.pData.cast::<u8>(),
                    src_stride * self.height as usize,
                )
            };
            let dest = frame.data_mut(0);
            for y in 0..self.height as usize {
                dest[y * dest_stride..y * dest_stride + row]
                    .copy_from_slice(&src[y * src_stride..y * src_stride + row]);
            }
            Ok(frame)
        })();
        unsafe { context.Unmap(staging, 0) };
        result
    }
}

enum Event {
    Message(usize, HelperMessage),
    Gone(usize, String),
    /// The in-app capture started; hand over once the active helper has a
    /// frame.
    PipelineStarted,
    /// The in-app capture stopped after the frame stamped `after_ns`: start
    /// forwarding helper frames newer than that.
    TakeOver(Option<u64>, std_mpsc::SyncSender<anyhow::Result<()>>),
    /// Stops the helpers. `true` when the take itself stops, so the device
    /// state at stop is reported; not when the in-app capture takes over.
    Stop(std_mpsc::SyncSender<()>, bool),
}

/// How long the helpers get to deliver a frame after the recording started
/// before the recording stays with the in-app capture.
const HANDOVER_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Active,
    Standby,
}

struct HelperProcess {
    id: usize,
    pid: u32,
    role: Role,
    child: Child,
    to_helper: std_mpsc::Sender<PipelineMessage>,
    slots: Vec<Arc<OpenedSlot>>,
    hello: bool,
    ready: bool,
    latest_ns: Option<u64>,
    watchdog: Watchdog,
    spawned: Instant,
}

struct PendingSwitch {
    lost_at: Instant,
    last_ns: Option<u64>,
    cause: &'static str,
}

struct Helpers {
    template: HelperConfig,
    token: String,
    device: ID3D11Device1,
    reader: Arc<FrameReader>,
    events_tx: std_mpsc::Sender<Event>,
    events_rx: std_mpsc::Receiver<Event>,
    helpers: Vec<HelperProcess>,
    next_id: usize,
    rules: Supervisor,
    gate: Gate,
    started: bool,
    stopping: bool,
    fatal: Option<oneshot::Sender<anyhow::Error>>,
    switch: Option<PendingSwitch>,
    video_tx: mpsc::Sender<VideoFrame>,
    health_tx: output_pipeline::HealthSender,
    first_frame: FirstScreenFrame,
    pipeline_ctrl: std_mpsc::SyncSender<VideoControl>,
    pipeline_started: Option<Instant>,
    handover_sent: bool,
    begun: Instant,
    spawned: usize,
    forwarded: u64,
    dropped: u64,
    gaps_ms: Vec<f64>,
    in_flight: Arc<std::sync::atomic::AtomicUsize>,
    max_in_flight: usize,
    /// Textures for frames copied out of a shared texture while the encoder
    /// holds nearly all of them.
    copies: Arc<CopyPool>,
    copied: u64,
    stalls: usize,
    /// A helper started since the last one that shared all its textures
    /// could not get them: the GPU is short of memory, so replacements keep
    /// failing whatever ends the next one.
    textures_short: bool,
    /// When a standby that could not find the target tries again, and the
    /// wait after that.
    standby_retry: Option<(Instant, Duration)>,
    /// The helpers stopped after a device loss and the in-app capture took
    /// the recording back.
    taken_back: bool,
}

unsafe impl Send for Helpers {}

impl Helpers {
    fn spawn(&mut self, role: Role) -> anyhow::Result<usize> {
        let id = self.next_id;
        self.next_id += 1;
        let mut config = self.template.clone();
        config.name_prefix = format!("CapCapture-{}-{id}", self.token);
        let mut child = launch_helper().context("start capture helper")?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("no helper stdin"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("no helper stdout"))?;
        let (to_helper, from_pipeline) = std_mpsc::channel::<PipelineMessage>();
        std::thread::Builder::new()
            .name(format!("capture-helper-{id}-in"))
            .spawn(move || {
                if standby::write_message(&mut stdin, &config).is_err() {
                    return;
                }
                while let Ok(message) = from_pipeline.recv() {
                    if standby::write_message(&mut stdin, &message).is_err() {
                        break;
                    }
                }
            })?;
        let events = self.events_tx.clone();
        std::thread::Builder::new()
            .name(format!("capture-helper-{id}-out"))
            .spawn(move || {
                let mut reader = io::BufReader::new(&mut stdout);
                let reason = loop {
                    match standby::read_message::<_, HelperMessage>(&mut reader) {
                        Ok(Some(message)) => {
                            if events.send(Event::Message(id, message)).is_err() {
                                return;
                            }
                        }
                        Ok(None) => break "control channel closed".to_string(),
                        Err(error) => break format!("control channel error: {error}"),
                    }
                };
                let _ = events.send(Event::Gone(id, reason));
            })?;
        let now = Instant::now();
        self.helpers.push(HelperProcess {
            id,
            role,
            pid: child.id(),
            child,
            to_helper,
            slots: Vec::new(),
            hello: false,
            ready: false,
            latest_ns: None,
            watchdog: Watchdog::new(now),
            spawned: now,
        });
        self.spawned += 1;
        info!(
            helper = id,
            ?role,
            pid = ?self.helpers.last().map(|h| h.pid),
            "Capture helper started"
        );
        self.log_roles();
        Ok(id)
    }

    fn log_roles(&self) {
        let pid = |role| {
            self.role(role)
                .map(|index| self.helpers[index].pid)
                .unwrap_or(0)
        };
        info!(
            active_pid = pid(Role::Active),
            standby_pid = pid(Role::Standby),
            "Capture helper roles"
        );
    }

    fn index(&self, id: usize) -> Option<usize> {
        self.helpers.iter().position(|helper| helper.id == id)
    }

    fn role(&self, role: Role) -> Option<usize> {
        self.helpers.iter().position(|helper| helper.role == role)
    }

    /// Opens the helper's shared textures. A helper the GPU could not give
    /// every texture made fewer (never under `MIN_SLOTS`), all in order.
    fn open_slots(&self, id: usize) -> anyhow::Result<Vec<Arc<OpenedSlot>>> {
        let prefix = format!("CapCapture-{}-{id}", self.token);
        let mut slots = Vec::with_capacity(self.template.slots as usize);
        for slot in 0..self.template.slots {
            let texture: anyhow::Result<ID3D11Texture2D> = unsafe {
                self.device.OpenSharedResourceByName(
                    PCWSTR(slot_name(&prefix, slot).as_ptr()),
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                )
            }
            .with_context(|| format!("open shared texture {slot}"));
            let texture = match texture {
                Ok(texture) => texture,
                Err(error) if slot >= MIN_SLOTS => {
                    warn!(
                        helper = id,
                        error = %format!("{error:#}"),
                        slots = slot,
                        "Capture helper shares fewer textures"
                    );
                    break;
                }
                Err(error) => return Err(error),
            };
            let mutex: IDXGIKeyedMutex = texture.cast()?;
            slots.push(Arc::new(OpenedSlot { texture, mutex }));
        }
        Ok(slots)
    }

    /// Shared textures of the helper at `index`, once it has said hello.
    fn slot_count(&self, index: usize) -> usize {
        match self.helpers[index].slots.len() {
            0 => self.template.slots as usize,
            slots => slots,
        }
    }

    fn fail(&mut self, error: anyhow::Error) {
        if !self.started {
            warn!(
                error = %format!("{error:#}"),
                "Capture helpers stopped before taking over; the recording stays with the in-app capture"
            );
            self.fatal = None;
        } else if let Some(fatal) = self.fatal.take() {
            error!(error = %format!("{error:#}"), "Capture helpers failed");
            let _ = fatal.send(error);
        }
        self.stopping = true;
        for helper in &self.helpers {
            let _ = helper.to_helper.send(PipelineMessage::Stop);
        }
    }

    fn activate(&self, index: usize, after_ns: Option<u64>) {
        let _ = self.helpers[index]
            .to_helper
            .send(PipelineMessage::Activate { after_ns });
    }

    /// Takes a helper out of service and applies the failover rules.
    fn lost(&mut self, id: usize, why: &str) {
        let Some(index) = self.index(id) else {
            return;
        };
        let helper = self.helpers.remove(index);
        let role = helper.role;
        end_helper(helper);
        if self.stopping {
            return;
        }
        if self.pipeline_device_removed() {
            self.take_back(why);
            return;
        }
        if why.starts_with(NO_TEXTURES) {
            self.textures_short = true;
        }
        let now = Instant::now();
        warn!(helper = id, ?role, why, "Capture helper lost");
        self.lost_role(id, role, why, now);
        self.log_roles();
    }

    /// The pipeline's own device was removed: no helper can share frames with
    /// it, and only a new device on the pipeline side can carry on. A helper
    /// that lost only its own device is replaced like any other.
    fn pipeline_device_removed(&self) -> bool {
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    /// Stops the helpers and hands the screen capture back to the in-app
    /// capture, which recreates its device the way it does without
    /// protection. Before the handover the in-app capture never stopped, so
    /// the helpers just step aside.
    fn take_back(&mut self, why: &str) {
        if !self.started {
            self.fail(anyhow!("{why}"));
            return;
        }
        warn!(
            why,
            "Capture device lost; the in-app capture takes the recording back"
        );
        output_pipeline::emit_health(
            &self.health_tx,
            PipelineHealthEvent::DeviceLost {
                subsystem: "d3d11".to_string(),
            },
        );
        self.stopping = true;
        self.taken_back = true;
        self.fatal = None;
        for helper in std::mem::take(&mut self.helpers) {
            let _ = helper.to_helper.send(PipelineMessage::Stop);
            end_helper(helper);
        }
        if let Err(std_mpsc::TrySendError::Full(control)) =
            self.pipeline_ctrl.try_send(VideoControl::TakeBack)
        {
            let ctrl = self.pipeline_ctrl.clone();
            std::thread::spawn(move || {
                let _ = ctrl.send(control);
            });
        }
    }

    /// A standby that could not find the target leaves without a stand-in,
    /// and tries again later. The active keeps recording meanwhile.
    fn standby_target_lost(&mut self, id: usize, why: &str) {
        let Some(index) = self.index(id) else {
            return;
        };
        let helper = self.helpers.remove(index);
        end_helper(helper);
        let wait = self
            .standby_retry
            .map(|(_, wait)| (wait * 2).min(STANDBY_RETRY_MAX))
            .unwrap_or(STANDBY_RETRY);
        self.standby_retry = Some((Instant::now() + wait, wait));
        warn!(
            helper = id,
            why,
            retry_ms = wait.as_millis() as u64,
            "Standby capture helper could not find the target"
        );
        self.log_roles();
    }

    fn retry_standby(&mut self) {
        let Some((at, _)) = self.standby_retry else {
            return;
        };
        if Instant::now() < at || self.role(Role::Standby).is_some() {
            return;
        }
        if let Err(error) = self.spawn(Role::Standby) {
            warn!(%error, "Could not start a new standby capture helper");
        }
    }

    fn lost_role(&mut self, id: usize, role: Role, why: &str, now: Instant) {
        match role {
            Role::Standby => {
                if self.rules.standby_lost(now) {
                    if let Err(error) = self.spawn(Role::Standby) {
                        warn!(%error, "Could not replace the standby capture helper");
                    }
                } else {
                    warn!("Standby capture helper not replaced: too many replacements");
                }
            }
            Role::Active => {
                let standby = self.role(Role::Standby);
                let ready = standby.is_some_and(|index| self.helpers[index].ready);
                match self.rules.active_lost(ready, now) {
                    Decision::Promote => {
                        let index = standby.expect("ready standby");
                        self.helpers[index].role = Role::Active;
                        if self.started {
                            self.activate(index, self.gate.last());
                        }
                        self.switch = Some(PendingSwitch {
                            lost_at: now,
                            last_ns: self.gate.last(),
                            cause: "promote",
                        });
                        info!(
                            lost = id,
                            promoted = self.helpers[index].id,
                            promotions = self.rules.promotions(),
                            "Capture helper standby promoted"
                        );
                        if let Err(error) = self.spawn(Role::Standby) {
                            warn!(%error, "Could not start a new standby capture helper");
                        }
                    }
                    Decision::ColdRestart => {
                        if let Some(index) = standby {
                            self.helpers[index].role = Role::Active;
                            if self.started {
                                self.activate(index, self.gate.last());
                            }
                        } else {
                            match self.spawn(Role::Active) {
                                Ok(new) => {
                                    if self.started {
                                        let index = self.index(new).expect("spawned helper");
                                        self.activate(index, self.gate.last());
                                    }
                                }
                                Err(error) => {
                                    self.fail(error.context("restart capture helper"));
                                    return;
                                }
                            }
                        }
                        self.switch = Some(PendingSwitch {
                            lost_at: now,
                            last_ns: self.gate.last(),
                            cause: "cold restart",
                        });
                        info!(
                            lost = id,
                            cold_restarts = self.rules.cold_restarts(),
                            "Capture helper cold restart"
                        );
                        if self.role(Role::Standby).is_none()
                            && let Err(error) = self.spawn(Role::Standby)
                        {
                            warn!(%error, "Could not start a new standby capture helper");
                        }
                    }
                    // Helpers that keep losing their device, or cannot get
                    // their textures: the in-app capture carries on, as
                    // without protection.
                    Decision::GiveUp
                        if why.starts_with(DEVICE_LOST)
                            || why.starts_with(NO_TEXTURES)
                            || self.textures_short =>
                    {
                        self.take_back(why)
                    }
                    Decision::GiveUp => {
                        self.fail(anyhow!(
                            "Windows screen capture helpers stopped too often: {why}"
                        ));
                    }
                }
            }
        }
    }

    fn release(&self, index: usize, slot: u32) {
        let _ = self.helpers[index]
            .to_helper
            .send(PipelineMessage::Release { slot });
    }

    fn handle(&mut self, id: usize, message: HelperMessage) {
        let Some(index) = self.index(id) else {
            return;
        };
        self.helpers[index].watchdog.seen(Instant::now());
        match message {
            HelperMessage::Hello {
                width,
                height,
                slots: made,
                ..
            } => {
                if (width, height) != (self.template.width, self.template.height) {
                    self.lost(id, "helper frame size differs");
                    return;
                }
                match self.open_slots(id) {
                    Ok(slots) => {
                        if let Some(why) = missing_textures(made, slots.len()) {
                            warn!(
                                helper = id,
                                why = %why,
                                "Capture helper shares textures the pipeline cannot open"
                            );
                            self.lost(id, &why);
                            return;
                        }
                        let helper = &mut self.helpers[index];
                        helper.slots = slots;
                        helper.hello = true;
                        self.textures_short = false;
                        debug!(
                            helper = id,
                            start_ms = helper.spawned.elapsed().as_millis() as u64,
                            "Capture helper ready to share frames"
                        );
                    }
                    Err(error) => self.lost(id, &format!("{error:#}")),
                }
            }
            HelperMessage::Ready => {
                self.helpers[index].ready = true;
                if self.helpers[index].role == Role::Standby {
                    self.standby_retry = None;
                }
            }
            HelperMessage::Heartbeat => {}
            HelperMessage::Latest { timestamp_ns } => {
                self.helpers[index].latest_ns = Some(timestamp_ns);
                self.check_stall(index);
            }
            HelperMessage::Frame {
                timestamp_ns, slot, ..
            } => self.frame(index, timestamp_ns, slot),
            HelperMessage::Failed(reason) => {
                let active = self.helpers[index].role == Role::Active;
                if let Some(target) = reason.strip_prefix(TARGET_LOST)
                    && !active
                {
                    self.standby_target_lost(id, target);
                } else if let Some(target) = reason.strip_prefix(TARGET_LOST) {
                    warn!(message = target, "Windows capture target lost");
                    output_pipeline::emit_health(
                        &self.health_tx,
                        PipelineHealthEvent::CaptureTargetLost {
                            target: "display".to_string(),
                        },
                    );
                    self.first_frame.complete(Err(target.to_string()));
                    self.fail(anyhow!("Windows capture target lost: {target}"));
                } else {
                    self.lost(id, &reason);
                }
            }
            HelperMessage::Ended => self.lost(id, "helper ended"),
        }
    }

    /// The standby holds a frame well past the last one the active delivered
    /// and the active has gone quiet: end it now instead of waiting for the
    /// watchdog. Checked on every standby report and on the timer tick.
    fn check_stall(&mut self, standby: usize) {
        let helper = &self.helpers[standby];
        if !self.started || self.stopping || helper.role != Role::Standby || !helper.ready {
            return;
        }
        let Some(active) = self.role(Role::Active) else {
            return;
        };
        let silent_for = self.helpers[active].watchdog.silent_for(Instant::now());
        // With every shared texture of the active still held by the encoder
        // the active has nowhere to put a frame: that is backpressure, not a
        // frozen helper.
        if self.in_flight.load(Ordering::Relaxed) + 1 >= self.slot_count(active) {
            return;
        }
        if standby::active_frozen(self.gate.last(), helper.latest_ns, silent_for) {
            let id = self.helpers[active].id;
            warn!(
                helper = id,
                silent_ms = silent_for.as_secs_f64() * 1000.0,
                behind_ms = helper
                    .latest_ns
                    .unwrap_or(0)
                    .saturating_sub(self.gate.last().unwrap_or(0))
                    as f64
                    / 1e6,
                "Active capture helper stalled"
            );
            self.stalls += 1;
            self.lost(id, "active helper stalled");
        }
    }

    fn frame(&mut self, index: usize, timestamp_ns: u64, slot: u32) {
        let helper = &self.helpers[index];
        let usable = self.started
            && !self.stopping
            && helper.role == Role::Active
            && (slot as usize) < helper.slots.len();
        if !usable || !self.gate.accept(timestamp_ns) {
            self.release(index, slot);
            return;
        }
        let mut frame = SharedFrame {
            slot: helper.slots[slot as usize].clone(),
            reader: self.reader.clone(),
            _release: Some(SlotRelease {
                to_helper: helper.to_helper.clone(),
                slot,
                in_flight: self.in_flight.clone(),
            }),
            copied: None,
            width: self.template.width,
            height: self.template.height,
        };
        let slots = self.slot_count(index);
        let in_flight = self.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
        self.max_in_flight = self.max_in_flight.max(in_flight);
        // An encoder that has stopped draining (a frozen writer) would
        // otherwise hold every shared texture and leave the active helper
        // nowhere to write. Past this point frames wait in copies, up to
        // `COPY_BUDGET_BYTES`; past that they are dropped.
        if in_flight + 1 >= slots {
            match frame.copy_out(&self.copies) {
                CopyOut::Copied => self.copied += 1,
                CopyOut::OverBudget => {
                    self.dropped += 1;
                    return;
                }
                CopyOut::Failed => {}
            }
        }
        let timestamp = Timestamp::PerformanceCounter(PerformanceCounterTimestamp::from_100ns(
            (timestamp_ns / 100) as i64,
        ));
        match output_pipeline::send_with_stall_budget_futures(
            &mut self.video_tx,
            VideoFrame {
                frame: ScreenFrame::Shared(frame),
                timestamp,
            },
            "screen-video",
            &self.health_tx,
        ) {
            output_pipeline::StallSendOutcome::Sent => {
                self.forwarded += 1;
                self.first_frame.complete(Ok(()));
            }
            _ => self.dropped += 1,
        }
        if let Some(switch) = self.switch.take() {
            let gap_ms = switch
                .last_ns
                .map(|last| timestamp_ns.saturating_sub(last) as f64 / 1e6)
                .unwrap_or(0.0);
            self.gaps_ms.push(gap_ms);
            info!(
                cause = switch.cause,
                gap_ms,
                recovered_after_ms = switch.lost_at.elapsed().as_secs_f64() * 1000.0,
                promotions = self.rules.promotions(),
                cold_restarts = self.rules.cold_restarts(),
                "Capture helper switch"
            );
            output_pipeline::emit_health(&self.health_tx, PipelineHealthEvent::SourceRestarted);
        }
    }

    fn check(&mut self) {
        if self.started
            && !self.stopping
            && unsafe { self.device.GetDeviceRemovedReason() }.is_err()
        {
            self.take_back("pipeline capture device removed");
            return;
        }
        if self.started && !self.stopping {
            self.retry_standby();
        }
        if let Some(standby) = self.role(Role::Standby) {
            self.check_stall(standby);
        }
        let now = Instant::now();
        let mut lost = Vec::new();
        for helper in &mut self.helpers {
            if let Ok(Some(status)) = helper.child.try_wait() {
                lost.push((helper.id, format!("helper exited ({status})")));
            } else if helper.watchdog.expired(now) {
                lost.push((helper.id, "helper stopped responding".to_string()));
            }
        }
        for (id, why) in lost {
            self.lost(id, &why);
        }
    }

    /// Asks the in-app capture to hand over once the recording has started
    /// and the active helper holds a frame, or gives up after
    /// `HANDOVER_DEADLINE`.
    fn maybe_hand_over(&mut self) {
        if self.started || self.handover_sent || self.stopping {
            return;
        }
        let Some(since) = self.pipeline_started else {
            return;
        };
        let ready = self
            .role(Role::Active)
            .is_some_and(|index| self.helpers[index].hello && self.helpers[index].ready);
        if ready {
            if self.pipeline_ctrl.try_send(VideoControl::HandOver).is_ok() {
                self.handover_sent = true;
            }
        } else if since.elapsed() >= HANDOVER_DEADLINE {
            self.fail(anyhow!(
                "no capture helper delivered a frame within {HANDOVER_DEADLINE:?}"
            ));
        }
    }

    fn take_over(&mut self, after_ns: Option<u64>) -> anyhow::Result<()> {
        let index = self
            .role(Role::Active)
            .filter(|index| self.helpers[*index].hello && !self.stopping)
            .ok_or_else(|| anyhow!("no capture helper is ready"))?;
        if let Some(after) = after_ns {
            self.gate.accept(after);
        }
        self.started = true;
        self.activate(index, after_ns);
        info!(
            since_setup_ms = self.begun.elapsed().as_millis() as u64,
            since_start_ms = self
                .pipeline_started
                .map(|at| at.elapsed().as_millis() as u64),
            "Capture helpers took over the screen capture"
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.stopping = true;
        for helper in &self.helpers {
            let _ = helper.to_helper.send(PipelineMessage::Stop);
        }
        let deadline = Instant::now() + STOP_GRACE;
        for mut helper in std::mem::take(&mut self.helpers) {
            while Instant::now() < deadline {
                if matches!(helper.child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // A helper stuck in the driver cannot finish terminating until
            // the driver lets go; Stop does not wait for that.
            end_helper(helper);
        }
        info!(
            helpers_started = self.spawned,
            promotions = self.rules.promotions(),
            cold_restarts = self.rules.cold_restarts(),
            frames = self.forwarded,
            dropped = self.dropped,
            gaps_ms = ?self.gaps_ms,
            stalls = self.stalls,
            max_in_flight = self.max_in_flight,
            copied = self.copied,
            "Capture helper summary"
        );
    }

    fn run(mut self, device: ID3D11Device, capture_at_stop: output_pipeline::ScreenCaptureAtStop) {
        let mut checked = Instant::now();
        loop {
            match self.events_rx.recv_timeout(standby::HEARTBEAT_INTERVAL / 2) {
                Ok(Event::Message(id, message)) => self.handle(id, message),
                Ok(Event::Gone(id, why)) => self.lost(id, &why),
                Ok(Event::PipelineStarted) => {
                    // The helpers set up their capture once the in-app
                    // capture runs, so they never slow its start.
                    self.pipeline_started = Some(Instant::now());
                    if let Err(error) = self.spawn(Role::Active) {
                        self.fail(error.context("start capture helper"));
                    } else if let Err(error) = self.spawn(Role::Standby) {
                        warn!(%error, "Standby capture helper did not start; continuing with one");
                    }
                }
                Ok(Event::TakeOver(after_ns, reply)) => {
                    let _ = reply.send(self.take_over(after_ns));
                }
                Ok(Event::Stop(reply, take_stops)) => {
                    if self.started && take_stops {
                        let at_stop = capture_at_stop.clone();
                        ask_device_state_at_stop(&device, move |delivering| {
                            at_stop.report(delivering)
                        });
                    }
                    self.stop();
                    let _ = reply.send(());
                    return;
                }
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                    self.stop();
                    return;
                }
            }
            if self.taken_back {
                self.stop();
                return;
            }
            self.maybe_hand_over();
            if checked.elapsed() >= standby::HEARTBEAT_INTERVAL / 4 {
                checked = Instant::now();
                self.check();
            }
        }
    }
}

/// Why a helper that made `made` shared textures cannot be used when the
/// pipeline opened `opened` of them: frames in the others would be dropped
/// for the whole take. `made` is 0 from a helper that does not say. Tagged
/// like a helper that could not make its textures: if replacements keep
/// failing, the in-app capture takes the recording back.
fn missing_textures(made: u32, opened: usize) -> Option<String> {
    (made > 0 && opened < made as usize)
        .then(|| format!("{NO_TEXTURES}pipeline opened {opened} of {made} shared textures"))
}

/// Kills a helper and reaps it on a thread of its own, so nothing waits on a
/// process the driver is still holding.
fn end_helper(mut helper: HelperProcess) {
    let _ = helper.child.kill();
    std::thread::spawn(move || {
        let _ = helper.child.wait();
    });
}

pub(crate) struct SourceParts {
    pub video_info: VideoInfo,
    pub display_id: DisplayId,
    pub window_id: Option<WindowId>,
    pub settings: scap_direct3d::Settings,
    pub d3d_device: ID3D11Device,
    pub refresh_pacing: bool,
}

/// The pipeline's side of a pair of capture helpers that are starting up
/// while the recording begins with the in-app capture.
pub(crate) struct HelperHandle {
    events: std_mpsc::Sender<Event>,
}

impl HelperHandle {
    pub(crate) fn pipeline_started(&self) {
        let _ = self.events.send(Event::PipelineStarted);
    }

    pub(crate) fn take_over(&self, after_ns: Option<u64>) -> anyhow::Result<()> {
        let (tx, rx) = std_mpsc::sync_channel(1);
        self.events
            .send(Event::TakeOver(after_ns, tx))
            .map_err(|_| anyhow!("capture helpers ended"))?;
        rx.recv_timeout(Duration::from_secs(2))
            .map_err(|_| anyhow!("capture helpers did not answer"))?
    }

    /// Stops the helpers while the take goes on in the app.
    pub(crate) fn stop(&self) {
        self.stop_with(false);
    }

    /// Stops the helpers as the take stops.
    pub(crate) fn finish(&self) {
        self.stop_with(true);
    }

    fn stop_with(&self, take_stops: bool) {
        let (tx, rx) = std_mpsc::sync_channel(1);
        if self.events.send(Event::Stop(tx, take_stops)).is_ok() {
            let _ = rx.recv_timeout(STOP_GRACE * 4);
        }
    }
}

impl Drop for HelperHandle {
    fn drop(&mut self) {
        let (tx, _rx) = std_mpsc::sync_channel(1);
        let _ = self.events.send(Event::Stop(tx, true));
    }
}

/// Prepares two capture helpers for a Studio segment. They start once the
/// in-app capture is running; the recording begins with the in-app capture,
/// which hands over to the helpers once the active one holds a frame
/// (`VideoControl::HandOver`), so protection costs no start delay. An error
/// means the in-app capture simply carries the whole recording.
pub(crate) fn begin(
    parts: SourceParts,
    video_tx: mpsc::Sender<VideoFrame>,
    ctx: &mut output_pipeline::SetupCtx,
    first_frame: FirstScreenFrame,
    pipeline_ctrl: std_mpsc::SyncSender<VideoControl>,
) -> anyhow::Result<HelperHandle> {
    let SourceParts {
        video_info,
        display_id,
        window_id,
        settings,
        d3d_device,
        refresh_pacing,
    } = parts;
    let cadence_interval_hns = if std::env::var("CAP_DISABLE_CAPTURE_CADENCE").is_ok() {
        None
    } else {
        let fps = video_info.fps();
        (fps > 0).then(|| 10_000_000i64 / fps as i64)
    };
    let template = HelperConfig {
        name_prefix: String::new(),
        slots: standby::ring_depth(video_info.fps()) as u32 + SPARE_SLOTS,
        adapter_luid: adapter_luid(&d3d_device)?,
        display_key: Display::from_id(&display_id).as_ref().and_then(display_key),
        display_id,
        window_id,
        width: video_info.width,
        height: video_info.height,
        crop: settings.crop.map(|b| [b.left, b.top, b.right, b.bottom]),
        cursor: settings.is_cursor_capture_enabled,
        border_required: settings.is_border_required,
        min_update_interval_ns: settings.min_update_interval.map(|d| d.as_nanos() as u64),
        even_dimensions: settings.even_dimensions,
        follow_item_size: settings.follow_item_size,
        cadence_interval_hns,
        refresh_pacing,
    };
    protect(&d3d_device);
    let device: ID3D11Device1 = d3d_device.cast()?;
    let context = unsafe { d3d_device.GetImmediateContext()? };
    let (events_tx, events_rx) = std_mpsc::channel();
    let (fatal_tx, fatal_rx) = oneshot::channel::<anyhow::Error>();
    let helpers = Helpers {
        template,
        token: uuid::Uuid::new_v4().simple().to_string(),
        device,
        reader: Arc::new(FrameReader {
            device: d3d_device.clone(),
            context: Mutex::new((context, None)),
        }),
        events_tx: events_tx.clone(),
        events_rx,
        helpers: Vec::new(),
        next_id: 0,
        rules: Supervisor::default(),
        gate: Gate::default(),
        started: false,
        stopping: false,
        fatal: Some(fatal_tx),
        switch: None,
        video_tx,
        health_tx: ctx.health_tx().clone(),
        first_frame,
        pipeline_ctrl,
        pipeline_started: None,
        handover_sent: false,
        begun: Instant::now(),
        spawned: 0,
        forwarded: 0,
        dropped: 0,
        gaps_ms: Vec::new(),
        in_flight: Default::default(),
        max_in_flight: 0,
        copies: Arc::new(CopyPool::new(
            d3d_device.clone(),
            standby::ring_depth(video_info.fps()),
            video_info.width,
            video_info.height,
        )),
        copied: 0,
        stalls: 0,
        textures_short: false,
        standby_retry: None,
        taken_back: false,
    };
    let capture_at_stop = ctx.screen_capture_at_stop();
    ctx.tasks().spawn_thread("capture-helpers", move || {
        cap_mediafoundation_utils::thread_init();
        helpers.run(d3d_device, capture_at_stop);
        Ok(())
    });
    ctx.tasks().spawn("capture-helpers-failover", async move {
        match fatal_rx.await {
            Ok(error) => Err(error),
            Err(_) => Ok(()),
        }
    });
    Ok(HelperHandle { events: events_tx })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(monitor: Option<&str>, device: &str, size: (u32, u32)) -> DisplayKey {
        DisplayKey {
            monitor: monitor.map(str::to_owned),
            device: device.to_owned(),
            size,
        }
    }

    #[test]
    fn a_helper_with_textures_the_pipeline_did_not_open_is_lost() {
        assert_eq!(
            missing_textures(11, 9).as_deref(),
            Some("no-textures: pipeline opened 9 of 11 shared textures")
        );
        assert_eq!(missing_textures(11, 11), None);
        assert_eq!(missing_textures(9, 9), None);
        assert_eq!(missing_textures(0, 8), None);
    }

    #[test]
    fn a_different_monitor_under_the_recorded_name_is_not_the_recorded_display() {
        let wanted = key(Some("monitor-a"), "\\\\.\\DISPLAY1", (1920, 1080));
        let keys = [Some(key(
            Some("monitor-b"),
            "\\\\.\\DISPLAY1",
            (1920, 1080),
        ))];
        assert_eq!(pick_display(&wanted, &keys), None);
    }

    #[test]
    fn the_recorded_monitor_wins_under_any_name_and_size() {
        let wanted = key(Some("monitor-a"), "\\\\.\\DISPLAY1", (1920, 1080));
        let keys = [
            Some(key(Some("monitor-b"), "\\\\.\\DISPLAY1", (1920, 1080))),
            Some(key(Some("monitor-a"), "\\\\.\\DISPLAY6", (1280, 1024))),
        ];
        assert_eq!(pick_display(&wanted, &keys), Some(1));
    }

    #[test]
    fn name_and_size_decide_only_without_a_monitor_name() {
        let named = key(Some("monitor-a"), "\\\\.\\DISPLAY1", (1920, 1080));
        let unnamed = key(None, "\\\\.\\DISPLAY1", (1920, 1080));
        assert_eq!(pick_display(&named, &[Some(unnamed.clone())]), Some(0));
        assert_eq!(pick_display(&unnamed, &[Some(named)]), Some(0));
        assert_eq!(
            pick_display(&unnamed, &[Some(key(None, "\\\\.\\DISPLAY1", (1280, 720)))]),
            None
        );
    }
}
