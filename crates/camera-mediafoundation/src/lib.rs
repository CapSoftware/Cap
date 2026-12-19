#![cfg(windows)]
#![allow(non_snake_case)]

use cap_mediafoundation_utils::*;
use parking_lot::Mutex;
use std::{
    ffi::OsString,
    fmt::Display,
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
    os::windows::ffi::{OsStrExt, OsStringExt},
    slice::from_raw_parts,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{
            Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel,
        },
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{S_FALSE, *},
    Media::MediaFoundation::*,
    System::{
        Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoInitialize, CoTaskMemFree},
        Performance::QueryPerformanceCounter,
    },
};
use windows_core::{ComObjectInner, HRESULT, Interface, PCWSTR, PWSTR, implement};

pub fn initialize_mediafoundation() -> windows_core::Result<()> {
    unsafe { CoInitialize(None) }.ok()?;
    unsafe { MFStartup(MF_API_VERSION, MFSTARTUP_NOSOCKET) }
}

pub struct DeviceSourcesIterator {
    _attributes: IMFAttributes,
    count: u32,
    devices: *mut Option<IMFActivate>,
    index: u32,
}

impl DeviceSourcesIterator {
    pub fn new() -> Result<Self, windows_core::Error> {
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 1)? };
        let attributes = attributes.unwrap();

        unsafe {
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
        }

        let mut count = 0;
        let mut devices = MaybeUninit::uninit();

        unsafe {
            MFEnumDeviceSources(&attributes, devices.as_mut_ptr(), &mut count)?;
        }

        Ok(DeviceSourcesIterator {
            _attributes: attributes,
            devices: unsafe { devices.assume_init() },
            count,
            index: 0,
        })
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

// MFEnumDeviceSources hands over one IMFActivate reference per device plus the
// CoTaskMemAlloc'd array itself; without this Drop every enumeration leaked
// both for the life of the process (CapSoftware/Cap#2132).
impl Drop for DeviceSourcesIterator {
    fn drop(&mut self) {
        unsafe {
            for index in 0..self.count {
                (*self.devices.add(index as usize)).take();
            }
            CoTaskMemFree(Some(self.devices as *const _));
        }
    }
}

impl Iterator for DeviceSourcesIterator {
    type Item = Device;

    fn next(&mut self) -> Option<Self::Item> {
        if self.count == 0 {
            return None;
        }

        loop {
            let index = self.index;
            if index >= self.count {
                return None;
            }

            self.index += 1;

            let Some(device) = (unsafe { &(*self.devices.add(index as usize)) }) else {
                continue;
            };

            return Some(Device {
                activate: device.clone(),
                media_source: OnceLock::new(),
            });
        }
    }
}

/// Activating the media source opens the physical device through its driver,
/// which costs real OS resources that are only reclaimed by `Shutdown`. Plain
/// enumeration (name/id/model) must never pay that price, so activation is
/// deferred until formats or capture genuinely need it
/// (CapSoftware/Cap#2132).
#[derive(Clone)]
pub struct Device {
    activate: IMFActivate,
    media_source: OnceLock<IMFMediaSource>,
}

#[derive(thiserror::Error, Debug)]
pub enum StartCapturingError {
    #[error("ActivateDevice: {0}")]
    ActivateDevice(windows_core::Error),
    #[error("CreateEngine: {0}")]
    CreateEngine(windows_core::Error),
    #[error("ConfigureEngine: {0}")]
    ConfigureEngine(windows_core::Error),
    #[error("InitializeEngine: {0}")]
    InitializeEngine(windows_core::Error),
    #[error("ConfigureSource: {0}")]
    ConfigureSource(windows_core::Error),
    #[error("ConfigureSink: {0}")]
    ConfigureSink(windows_core::Error),
    #[error("StartPreview: {0}")]
    StartPreview(windows_core::Error),
}

impl Device {
    fn media_source(&self) -> windows_core::Result<&IMFMediaSource> {
        if let Some(media_source) = self.media_source.get() {
            return Ok(media_source);
        }

        let media_source = unsafe { self.activate.ActivateObject::<IMFMediaSource>() }?;
        let _ = self.media_source.set(media_source);
        self.media_source.get().ok_or_else(|| E_FAIL.into())
    }

    /// Retires this instance's Media Foundation path for good, releasing the
    /// device at the driver so another backend can open it. Any cached source
    /// stays shut down afterwards; only call this when abandoning MF for this
    /// device.
    pub fn shutdown(&self) {
        if let Some(media_source) = self.media_source.get() {
            let _ = unsafe { media_source.Shutdown() };
        }
        let _ = unsafe { self.activate.ShutdownObject() };
    }

    pub fn name(&self) -> windows_core::Result<OsString> {
        unsafe { self.read_allocated_string(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME) }
    }

    pub fn id(&self) -> windows_core::Result<OsString> {
        unsafe {
            self.read_allocated_string(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
        }
    }

    unsafe fn read_allocated_string(
        &self,
        key: &windows_core::GUID,
    ) -> windows_core::Result<OsString> {
        let mut raw = PWSTR::null();
        let mut length = 0;
        unsafe {
            self.activate
                .GetAllocatedString(key, &mut raw, &mut length)?;
            let value = OsString::from_wide(from_raw_parts(raw.0, length as usize));
            CoTaskMemFree(Some(raw.0 as *const _));
            Ok(value)
        }
    }

    pub fn model_id(&self) -> Option<String> {
        self.id()
            .ok()
            .and_then(|v| get_device_model_id(&v.to_string_lossy()))
    }

    pub fn formats(&self) -> windows_core::Result<impl Iterator<Item = IMFMediaType>> {
        let mut stream_index = 0;
        // A disconnected reader can hang on release on Windows virtual cameras (#5369).
        // Let the reader shut down a dedicated source, never the cached capture source.
        let reader = unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.ok_or_else(|| windows_core::Error::from_hresult(E_FAIL))?;
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            attributes.SetString(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                &windows_core::HSTRING::from(self.id()?),
            )?;
            let source = MFCreateDeviceSource(&attributes)?;
            match MFCreateSourceReaderFromMediaSource(&source, None) {
                Ok(inner) => SourceReader { inner },
                Err(error) => {
                    let _ = source.Shutdown();
                    return Err(error);
                }
            }
        };

        Ok(std::iter::from_fn(move || {
            let media_type = unsafe {
                reader
                    .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, stream_index)
            }
            .ok()?;

            stream_index += 1;

            Some(media_type)
        }))
    }

    pub fn start_capturing(
        &self,
        requested_format: &IMFMediaType,
        callback: Box<dyn FnMut(CallbackData) + 'static>,
    ) -> Result<CaptureHandle, StartCapturingError> {
        let media_source = self
            .media_source()
            .map_err(StartCapturingError::ActivateDevice)?;
        // Shared with the capture engine's COM callback, which MF may release
        // on its own thread while a sharing-mode retry still holds a clone.
        #[allow(clippy::arc_with_non_send_sync)]
        let callback: SampleCallback = Arc::new(Mutex::new(callback));

        let controlling =
            || Self::start_engine(media_source, Some(requested_format), callback.clone(), None);
        match controlling() {
            Err(StartCapturingError::StartPreview(error)) if camera_in_use(error.code()) => {
                // Cap's own previous stream on this camera can still be stopping
                // (a new camera selection), and reads as another app for a moment.
                std::thread::sleep(OWN_STREAM_RELEASE);
                if let Ok(handle) = controlling() {
                    return Ok(handle);
                }
                tracing::warn!(%error, "camera is held by another app, opening it in sharing mode");
                let shared = self
                    .shared_media_source()
                    .map_err(StartCapturingError::ActivateDevice)?;
                let started = Self::start_engine(&shared, None, callback, Some(shared.clone()));
                if started.is_err() {
                    let _ = unsafe { shared.Shutdown() };
                }
                started
            }
            result => result,
        }
    }

    /// A second source on the same camera in Frame Server sharing mode, which
    /// streams alongside the app that controls the camera, in its format.
    fn shared_media_source(&self) -> windows_core::Result<IMFMediaSource> {
        let link: Vec<u16> = self.id()?.encode_wide().chain([0]).collect();
        let mut attributes = None;
        unsafe {
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.ok_or_else(|| windows_core::Error::from(E_FAIL))?;
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            attributes.SetString(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                PCWSTR(link.as_ptr()),
            )?;
            attributes.SetUINT32(&FRAMESERVER_SHARE_MODE, 1)?;
            MFCreateDeviceSource(&attributes)
        }
    }

    /// `requested_format: None` is sharing mode: the camera's current media type,
    /// since a sharing source cannot change it.
    fn start_engine(
        media_source: &IMFMediaSource,
        requested_format: Option<&IMFMediaType>,
        callback: SampleCallback,
        shared_source: Option<IMFMediaSource>,
    ) -> Result<CaptureHandle, StartCapturingError> {
        unsafe {
            let capture_engine_factory: IMFCaptureEngineClassFactory = CoCreateInstance(
                &CLSID_MFCaptureEngineClassFactory,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .map_err(StartCapturingError::CreateEngine)?;

            let engine: IMFCaptureEngine = capture_engine_factory
                .CreateInstance(&CLSID_MFCaptureEngine)
                .map_err(StartCapturingError::CreateEngine)?;

            let (event_tx, event_rx) = channel();
            let delivered = Arc::new(AtomicBool::new(false));
            let mut shared_worker = None;
            let video_callback = VideoCallback {
                event_tx,
                sample_callback: callback.clone(),
                shared: Mutex::new(None),
                delivered: delivered.clone(),
                dropped: AtomicU64::new(0),
                worker_gone: AtomicBool::new(false),
                short_frames: AtomicBool::new(false),
            }
            .into_object();

            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1).map_err(StartCapturingError::ConfigureEngine)?;
            let attributes = attributes.ok_or_else(|| {
                StartCapturingError::ConfigureEngine(windows_core::Error::from_hresult(S_FALSE))
            })?;
            attributes
                .SetUINT32(&MF_CAPTURE_ENGINE_USE_VIDEO_DEVICE_ONLY, 1)
                .map_err(StartCapturingError::ConfigureEngine)?;

            tracing::debug!(
                shared = requested_format.is_none(),
                "Initializing Media Foundation capture engine"
            );

            engine
                .Initialize(
                    &video_callback.to_interface::<IMFCaptureEngineOnEventCallback>(),
                    &attributes,
                    None,
                    media_source,
                )
                .map_err(StartCapturingError::InitializeEngine)?;

            let Ok(_) = wait_for_event(&event_rx, CaptureEngineEventVariant::Initialized) else {
                return Err(StartCapturingError::InitializeEngine(
                    windows_core::Error::from_hresult(S_FALSE),
                ));
            };

            tracing::debug!("Media Foundation capture engine initialized");

            let source = engine
                .GetSource()
                .map_err(StartCapturingError::ConfigureSource)?;

            let stream_count = retry_on_invalid_request(|| source.GetDeviceStreamCount())
                .map_err(StartCapturingError::ConfigureSource)?;

            let mut maybe_format = None;

            for stream_index in 0..stream_count {
                let Ok(category) =
                    retry_on_invalid_request(|| source.GetDeviceStreamCategory(stream_index))
                else {
                    continue;
                };

                if category != MF_CAPTURE_ENGINE_STREAM_CATEGORY_VIDEO_CAPTURE
                    && category != MF_CAPTURE_ENGINE_STREAM_CATEGORY_VIDEO_PREVIEW
                {
                    continue;
                }

                let Some(requested_format) = requested_format else {
                    if let Ok(current) =
                        retry_on_invalid_request(|| source.GetCurrentDeviceMediaType(stream_index))
                    {
                        maybe_format = Some((current, stream_index));
                        break;
                    }
                    continue;
                };

                let mut media_type_index = 0;

                loop {
                    let mut media_type = None;
                    if retry_on_invalid_request(|| {
                        source.GetAvailableDeviceMediaType(
                            stream_index,
                            media_type_index,
                            Some(&mut media_type),
                        )
                    })
                    .is_err()
                    {
                        break;
                    }

                    let Some(media_type) = media_type else {
                        continue;
                    };

                    media_type_index += 1;

                    if media_type.IsEqual(requested_format) == Ok(0b1111) {
                        maybe_format = Some((media_type, stream_index));
                    }
                }
            }

            let Some((format, stream_index)) = maybe_format else {
                return Err(StartCapturingError::ConfigureSource(
                    MF_E_INVALIDREQUEST.into(),
                ));
            };

            if requested_format.is_some() {
                source
                    .SetCurrentDeviceMediaType(stream_index, &format)
                    .map_err(StartCapturingError::ConfigureSource)?;
            }

            let sink = engine
                .GetSink(MF_CAPTURE_ENGINE_SINK_TYPE_PREVIEW)
                .map_err(StartCapturingError::ConfigureSink)?;
            let preview_sink: IMFCapturePreviewSink =
                sink.cast().map_err(StartCapturingError::ConfigureSink)?;
            preview_sink
                .RemoveAllStreams()
                .map_err(StartCapturingError::ConfigureSink)?;

            let mut preview_stream_index = 0;
            preview_sink
                .AddStream(
                    stream_index,
                    Some(&format),
                    None,
                    Some(&mut preview_stream_index),
                )
                .map_err(StartCapturingError::ConfigureSink)?;
            if requested_format.is_none() {
                let (handoff, worker) = spawn_shared_handoff(callback).map_err(|error| {
                    StartCapturingError::ConfigureSink(windows_core::Error::new(
                        E_FAIL,
                        error.to_string(),
                    ))
                })?;
                shared_worker = Some(worker);
                *video_callback.shared.lock() = Some(SharedStream {
                    min_frame_bytes: min_frame_bytes(&format),
                    media_type: format.clone(),
                    handoff,
                });
            }
            preview_sink
                .SetSampleCallback(preview_stream_index, Some(&video_callback.into_interface()))
                .map_err(StartCapturingError::ConfigureSink)?;

            engine
                .StartPreview()
                .map_err(StartCapturingError::StartPreview)?;

            wait_for_event(&event_rx, CaptureEngineEventVariant::PreviewStarted)
                .map_err(|v| StartCapturingError::StartPreview(v.into()))?;

            if let Err(status) = wait_for_first_sample(&event_rx, &delivered, FIRST_SAMPLE_WAIT) {
                let _ = engine.StopPreview();
                return Err(StartCapturingError::StartPreview(status.into()));
            }

            Ok(CaptureHandle {
                engine,
                event_rx,
                shared_source,
                shared_worker,
            })
        }
    }
}

/// `MF_DEVSOURCE_ATTRIBUTE_FRAMESERVER_SHARE_MODE` (mfidl.h, Windows 11 build
/// 26100 and later), which the pinned `windows` crate does not define. Older
/// Windows ignores it and opens the camera in controlling mode.
const FRAMESERVER_SHARE_MODE: windows_core::GUID =
    windows_core::GUID::from_u128(0x44d1a9bc_2999_4238_ae43_0730ceb2ab1b);

/// A started preview raises the capture engine's error right after
/// `PreviewStarted` when another app controls the camera, and then delivers
/// nothing. Waiting this long for the first sample or that error turns it into
/// a start failure instead of a silent capture the caller times out on.
const FIRST_SAMPLE_WAIT: Duration = Duration::from_secs(1);

const OWN_STREAM_RELEASE: Duration = Duration::from_millis(250);

fn camera_in_use(status: HRESULT) -> bool {
    status == MF_E_HW_MFT_FAILED_START_STREAMING
        || status == MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED
        || status == HRESULT::from_win32(ERROR_SHARING_VIOLATION.0)
}

/// `Ok` once a sample arrived or the wait ran out with no verdict, `Err` with
/// the status of an engine error raised before the first sample.
fn wait_for_first_sample(
    rx: &Receiver<CaptureEngineEvent>,
    delivered: &AtomicBool,
    limit: Duration,
) -> Result<(), HRESULT> {
    let deadline = Instant::now() + limit;
    loop {
        if delivered.load(Ordering::Acquire) {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        match rx.recv_timeout(left.min(Duration::from_millis(10))) {
            Ok(event) if event.variant() == Some(CaptureEngineEventVariant::Error) => {
                return Err(unsafe { event.0.GetStatus() }.unwrap_or(E_FAIL));
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

fn retry_on_invalid_request<T>(
    mut cb: impl FnMut() -> windows_core::Result<T>,
) -> windows_core::Result<T> {
    let mut retry_count = 0;

    const MAX_RETRIES: u32 = 50;
    const INITIAL_DELAY_MS: u64 = 1;
    const MAX_DELAY_MS: u64 = 50;

    let mut current_delay_ms = INITIAL_DELAY_MS;

    loop {
        match cb() {
            Ok(result) => return Ok(result),
            Err(e) if e.code() == MF_E_INVALIDREQUEST => {
                if retry_count >= MAX_RETRIES {
                    return Err(e);
                }
                retry_count += 1;
                std::thread::sleep(Duration::from_millis(current_delay_ms));
                current_delay_ms = (current_delay_ms * 2).min(MAX_DELAY_MS);
            }
            Err(e) => return Err(e),
        }
    }
}

pub struct CaptureHandle {
    event_rx: Receiver<CaptureEngineEvent>,
    engine: IMFCaptureEngine,
    shared_source: Option<IMFMediaSource>,
    shared_worker: Option<Arc<SharedWorker>>,
}

impl CaptureHandle {
    pub fn event_rx(&self) -> &Receiver<CaptureEngineEvent> {
        &self.event_rx
    }

    pub fn stop_capturing(mut self) -> windows_core::Result<()> {
        let stopped = unsafe { self.engine.StopPreview() };
        if let Some(source) = self.shared_source.take() {
            if stopped.is_ok() {
                let _ = wait_for_event_within(
                    &self.event_rx,
                    CaptureEngineEventVariant::PreviewStopped,
                    Duration::from_secs(2),
                );
            }
            if let Some(worker) = self.shared_worker.take() {
                worker.halt();
            }
            let _ = unsafe { source.Shutdown() };
        }
        stopped
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        if let Some(source) = self.shared_source.take() {
            let _ = unsafe { self.engine.StopPreview() };
            if let Some(worker) = self.shared_worker.take() {
                worker.halt();
            }
            let _ = unsafe { source.Shutdown() };
        }
    }
}

impl Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            self.name()
                .map(|v| v.to_string_lossy().to_string())
                .unwrap_or_else(|_| "Unknown device name".to_string())
        )
    }
}

#[derive(Clone)]
pub struct SourceReader {
    inner: IMFSourceReader,
}

impl SourceReader {
    pub fn native_media_types(
        &self,
        stream_index: u32,
    ) -> windows_core::Result<NativeMediaTypesIterator<'_>> {
        NativeMediaTypesIterator::new(&self.inner, stream_index)
    }

    pub fn set_current_media_type(
        &self,
        stream_index: u32,
        media_type: &IMFMediaType,
    ) -> windows_core::Result<()> {
        unsafe {
            self.inner
                .SetCurrentMediaType(stream_index, None, media_type)
        }
    }

    pub fn try_read_sample(&self, stream_index: u32) -> windows_core::Result<Option<VideoSample>> {
        let mut imf_sample = None;
        let mut stream_flags = 0;

        let imf_sample = loop {
            unsafe {
                self.ReadSample(
                    stream_index,
                    0,
                    None,
                    Some(&mut stream_flags),
                    None,
                    Some(&mut imf_sample),
                )?;
            }

            if let Some(imf_sample) = imf_sample {
                break imf_sample;
            }
        };

        if stream_flags as i32 & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0
            == MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0
        {
            return Ok(None);
            // selected_format =
            //     VideoFormat::new(reader.GetCurrentMediaType(stream_index).unwrap())
            //         .unwrap();
        }

        Ok(Some(VideoSample(imf_sample)))
    }
}

pub struct VideoSample(IMFSample);

impl VideoSample {
    pub fn bytes(&self) -> windows_core::Result<Vec<u8>> {
        unsafe {
            let buffer = self.0.ConvertToContiguousBuffer()?;
            let locked = buffer.lock()?;
            Ok(locked.to_vec())
        }
    }
}

pub struct NativeMediaTypesIterator<'a> {
    reader: &'a IMFSourceReader,
    i: u32,
    stream_index: u32,
}

impl<'a> NativeMediaTypesIterator<'a> {
    fn new(reader: &'a IMFSourceReader, stream_index: u32) -> windows_core::Result<Self> {
        unsafe { reader.GetNativeMediaType(stream_index, 0) }?;

        Ok(Self {
            reader,
            i: 0,
            stream_index,
        })
    }
}

impl Iterator for NativeMediaTypesIterator<'_> {
    type Item = IMFMediaType;

    fn next(&mut self) -> Option<Self::Item> {
        let ret = unsafe { self.reader.GetNativeMediaType(self.stream_index, self.i) }.ok()?;
        self.i += 1;
        Some(ret)
    }
}

impl Deref for SourceReader {
    type Target = IMFSourceReader;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for SourceReader {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

fn get_device_model_id(device_id: &str) -> Option<String> {
    // const VID_PID_SIZE: usize = 4;

    let vid_location = device_id.find("vid_")?;
    let pid_location = device_id.find("pid_")?;

    if vid_location + "vid_".len() + 4 > device_id.len()
        || pid_location + "pid_".len() + 4 > device_id.len()
    {
        return None;
    }

    let id_vendor = &device_id[vid_location + 4..vid_location + 8];
    let id_product = &device_id[pid_location + 4..pid_location + 8];

    Some(format!("{id_vendor}:{id_product}"))
}

type SampleCallback = Arc<Mutex<Box<dyn FnMut(CallbackData)>>>;

pub struct CallbackData {
    pub sample: IMFSample,
    /// Set only in sharing mode, where the camera delivers the media type of
    /// the app that controls it instead of the requested one.
    pub shared_media_type: Option<IMFMediaType>,
    pub timestamp: Duration,
    pub perf_counter: i64,
}

/// A shared camera's samples belong to Frame Server, which holds back the app
/// controlling the camera while any client keeps one. So each sample is
/// copied and handed to a worker, and dropped when the worker is still busy.
struct SharedStream {
    media_type: IMFMediaType,
    min_frame_bytes: u32,
    handoff: SyncSender<SharedFrame>,
}

struct SharedFrame(CallbackData);

// Media Foundation samples and media types are free-threaded objects.
unsafe impl Send for SharedFrame {}

struct SharedCallback(SampleCallback);

// The callback already runs on Media Foundation's own threads in
// controlling mode; the worker only moves where it runs, under the same lock.
unsafe impl Send for SharedCallback {}

impl SharedCallback {
    fn call(&self, data: CallbackData) {
        (self.0.lock())(data);
    }
}

/// Lets a stopping capture discard queued frames and wait out a callback that is
/// already running, so no frame of a stopped camera reaches the feed afterwards.
#[derive(Default)]
struct SharedWorker {
    stopped: AtomicBool,
    busy: AtomicBool,
}

impl SharedWorker {
    fn halt(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.busy.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn spawn_shared_handoff(
    callback: SampleCallback,
) -> std::io::Result<(SyncSender<SharedFrame>, Arc<SharedWorker>)> {
    let (handoff, frames) = sync_channel::<SharedFrame>(1);
    let callback = SharedCallback(callback);
    let worker = Arc::new(SharedWorker::default());
    let state = worker.clone();
    std::thread::Builder::new()
        .name("camera-shared-frames".to_string())
        .spawn(move || {
            for SharedFrame(data) in frames {
                state.busy.store(true, Ordering::SeqCst);
                if !state.stopped.load(Ordering::SeqCst) {
                    callback.call(data);
                }
                state.busy.store(false, Ordering::SeqCst);
            }
        })?;
    Ok((handoff, worker))
}

/// `None` when the sample is smaller than `min_bytes`: described with the shared
/// format's size, it would be read past its end downstream.
fn copy_sample(sample: &IMFSample, min_bytes: u32) -> windows_core::Result<Option<IMFSample>> {
    unsafe {
        let source = sample.ConvertToContiguousBuffer()?;
        let mut bytes = std::ptr::null_mut();
        let mut length = 0u32;
        source.Lock(&mut bytes, None, Some(&mut length))?;
        if length < min_bytes {
            source.Unlock()?;
            return Ok(None);
        }
        let copied = MFCreateMemoryBuffer(length).and_then(|buffer| {
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            std::ptr::copy_nonoverlapping(bytes, target, length as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(length)?;
            Ok(buffer)
        });
        source.Unlock()?;
        let owned = MFCreateSample()?;
        owned.AddBuffer(&copied?)?;
        owned.SetSampleTime(sample.GetSampleTime()?)?;
        if let Ok(duration) = sample.GetSampleDuration() {
            owned.SetSampleDuration(duration)?;
        }
        Ok(Some(owned))
    }
}

/// A lower bound on one packed frame of `media_type`, 0 when compressed or
/// unknown so nothing is held back.
fn min_frame_bytes(media_type: &IMFMediaType) -> u32 {
    let Ok(size) = (unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }) else {
        return 0;
    };
    let Ok(subtype) = (unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }) else {
        return 0;
    };
    let pixels = (size >> 32) * (size & 0xFFFF_FFFF);
    let bytes = match subtype {
        s if s == MFVideoFormat_RGB32 || s == MFVideoFormat_ARGB32 => pixels * 4,
        s if s == MFVideoFormat_RGB24 => pixels * 3,
        s if s == MFVideoFormat_YUY2
            || s == MFVideoFormat_UYVY
            || s == MFVideoFormat_RGB565
            || s == MFVideoFormat_L16 =>
        {
            pixels * 2
        }
        s if s == MFVideoFormat_NV12
            || s == MFVideoFormat_NV21
            || s == MFVideoFormat_I420
            || s == MFVideoFormat_IYUV
            || s == MFVideoFormat_YV12 =>
        {
            pixels * 3 / 2
        }
        s if s == MFVideoFormat_P010 => pixels * 3,
        s if s == MFVideoFormat_L8 => pixels,
        _ => 0,
    };
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

#[implement(IMFCaptureEngineOnSampleCallback, IMFCaptureEngineOnEventCallback)]
struct VideoCallback {
    event_tx: Sender<CaptureEngineEvent>,
    sample_callback: SampleCallback,
    shared: Mutex<Option<SharedStream>>,
    delivered: Arc<AtomicBool>,
    dropped: AtomicU64,
    worker_gone: AtomicBool,
    short_frames: AtomicBool,
}

impl Drop for VideoCallback {
    fn drop(&mut self) {
        let dropped = self.dropped.load(Ordering::Relaxed);
        if dropped > 0 {
            tracing::info!(dropped, "shared camera frames dropped while Cap was busy");
        }
    }
}

impl IMFCaptureEngineOnSampleCallback_Impl for VideoCallback_Impl {
    fn OnSample(&self, psample: windows_core::Ref<'_, IMFSample>) -> windows_core::Result<()> {
        let mut perf_counter = 0;
        unsafe { QueryPerformanceCounter(&mut perf_counter)? };

        let Some(sample) = psample.as_ref() else {
            return Ok(());
        };
        self.delivered.store(true, Ordering::Release);

        let sample_time = unsafe { sample.GetSampleTime() }?;
        let timestamp = Duration::from_micros(sample_time as u64 / 10);

        if let Some(shared) = &*self.shared.lock() {
            let copy = match copy_sample(sample, shared.min_frame_bytes) {
                Ok(Some(copy)) => copy,
                Ok(None) => {
                    if !self.short_frames.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            "shared camera frames are smaller than their format, the other app changed it; dropping them"
                        );
                    }
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                Err(_) => {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
            };
            let frame = SharedFrame(CallbackData {
                sample: copy,
                shared_media_type: Some(shared.media_type.clone()),
                timestamp,
                perf_counter,
            });
            match shared.handoff.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    if !self.worker_gone.swap(true, Ordering::Relaxed) {
                        tracing::warn!("shared camera frame worker stopped, dropping frames");
                    }
                }
            }
            return Ok(());
        }

        let mut callback = self.sample_callback.lock();

        (callback)(CallbackData {
            sample: sample.clone(),
            shared_media_type: None,
            timestamp,
            perf_counter,
        });

        Ok(())
    }
}

impl IMFCaptureEngineOnEventCallback_Impl for VideoCallback_Impl {
    fn OnEvent(&self, pevent: windows_core::Ref<'_, IMFMediaEvent>) -> windows_core::Result<()> {
        let Some(event) = pevent.as_ref() else {
            return S_OK.ok();
        };

        let _ = self.event_tx.send(CaptureEngineEvent(event.clone()));

        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct CaptureEngineEvent(IMFMediaEvent);

impl CaptureEngineEvent {
    pub fn variant(&self) -> Option<CaptureEngineEventVariant> {
        Some(match unsafe { self.0.GetExtendedType() }.ok()? {
            MF_CAPTURE_ENGINE_ALL_EFFECTS_REMOVED => CaptureEngineEventVariant::AllEffectsRemoved,
            MF_CAPTURE_ENGINE_CAMERA_STREAM_BLOCKED => {
                CaptureEngineEventVariant::CameraStreamBlocked
            }
            MF_CAPTURE_ENGINE_CAMERA_STREAM_UNBLOCKED => {
                CaptureEngineEventVariant::CameraStreamUnblocked
            }
            MF_CAPTURE_ENGINE_EFFECT_ADDED => CaptureEngineEventVariant::EffectAdded,
            MF_CAPTURE_ENGINE_EFFECT_REMOVED => CaptureEngineEventVariant::EffectRemoved,
            MF_CAPTURE_ENGINE_ERROR => CaptureEngineEventVariant::Error,
            MF_CAPTURE_ENGINE_INITIALIZED => CaptureEngineEventVariant::Initialized,
            MF_CAPTURE_ENGINE_PHOTO_TAKEN => CaptureEngineEventVariant::PhotoTaken,
            MF_CAPTURE_ENGINE_PREVIEW_STARTED => CaptureEngineEventVariant::PreviewStarted,
            MF_CAPTURE_ENGINE_PREVIEW_STOPPED => CaptureEngineEventVariant::PreviewStopped,
            MF_CAPTURE_ENGINE_RECORD_STARTED => CaptureEngineEventVariant::RecordStarted,
            MF_CAPTURE_ENGINE_RECORD_STOPPED => CaptureEngineEventVariant::RecordStopped,
            MF_CAPTURE_ENGINE_OUTPUT_MEDIA_TYPE_SET => {
                CaptureEngineEventVariant::OutputMediaTypeSet
            }
            MF_CAPTURE_SINK_PREPARED => CaptureEngineEventVariant::SinkPrepared,
            MF_CAPTURE_SOURCE_CURRENT_DEVICE_MEDIA_TYPE_SET => {
                CaptureEngineEventVariant::SourceCurrentDeviceMediaTypeSet
            }
            _ => return None,
        })
    }
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum CaptureEngineEventVariant {
    Initialized,
    Error,
    PreviewStarted,
    AllEffectsRemoved,
    CameraStreamBlocked,
    CameraStreamUnblocked,
    EffectAdded,
    EffectRemoved,
    PhotoTaken,
    PreviewStopped,
    RecordStarted,
    RecordStopped,
    SinkPrepared,
    SourceCurrentDeviceMediaTypeSet,
    OutputMediaTypeSet,
}

fn wait_for_event_within(
    rx: &Receiver<CaptureEngineEvent>,
    variant: CaptureEngineEventVariant,
    limit: Duration,
) -> bool {
    let deadline = Instant::now() + limit;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(event) if event.variant() == Some(variant) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

fn wait_for_event(
    rx: &Receiver<CaptureEngineEvent>,
    variant: CaptureEngineEventVariant,
) -> Result<CaptureEngineEvent, windows_core::HRESULT> {
    rx.iter()
        .find_map(|e| match e.variant() {
            Some(v) if v == variant => Some(Ok(e)),
            Some(CaptureEngineEventVariant::Error) => {
                Some(Err(unsafe { e.0.GetStatus() }.unwrap()))
            }
            _ => None,
        })
        .ok_or(windows_core::HRESULT::from_win32(
            MF_E_INVALIDREQUEST.0 as u32,
        ))
        .and_then(|v| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_event(kind: windows_core::GUID, status: HRESULT) -> CaptureEngineEvent {
        let event =
            unsafe { MFCreateMediaEvent(MEExtendedType.0 as u32, &kind, status, None) }.unwrap();
        CaptureEngineEvent(event)
    }

    #[test]
    fn a_camera_another_app_holds_fails_the_start_instead_of_staying_silent() {
        let (tx, rx) = channel();
        tx.send(engine_event(MF_CAPTURE_ENGINE_PREVIEW_STARTED, HRESULT(0)))
            .unwrap();
        tx.send(engine_event(
            MF_CAPTURE_ENGINE_ERROR,
            MF_E_HW_MFT_FAILED_START_STREAMING,
        ))
        .unwrap();
        let started = Instant::now();
        let result = wait_for_first_sample(&rx, &AtomicBool::new(false), Duration::from_secs(5));
        assert_eq!(result, Err(MF_E_HW_MFT_FAILED_START_STREAMING));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(camera_in_use(result.unwrap_err()));
    }

    #[test]
    fn a_delivered_sample_or_no_verdict_keeps_the_start() {
        let (tx, rx) = channel();
        assert_eq!(
            wait_for_first_sample(&rx, &AtomicBool::new(true), Duration::from_secs(5)),
            Ok(())
        );
        assert_eq!(
            wait_for_first_sample(&rx, &AtomicBool::new(false), Duration::from_millis(50)),
            Ok(())
        );
        drop(tx);
    }

    fn sample_with(bytes: &[u8], time: i64) -> IMFSample {
        unsafe {
            MFStartup(
                windows::Win32::Media::MediaFoundation::MF_VERSION,
                MFSTARTUP_LITE,
            )
            .unwrap();
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32).unwrap();
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(bytes.len() as u32).unwrap();
            let sample = MFCreateSample().unwrap();
            sample.AddBuffer(&buffer).unwrap();
            sample.SetSampleTime(time).unwrap();
            sample
        }
    }

    fn sample_bytes(sample: &IMFSample) -> Vec<u8> {
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer().unwrap();
            let mut bytes = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut bytes, None, Some(&mut length)).unwrap();
            let copy = std::slice::from_raw_parts(bytes, length as usize).to_vec();
            buffer.Unlock().unwrap();
            copy
        }
    }

    #[test]
    fn a_shared_sample_is_copied_out_of_the_camera_buffer() {
        let original = sample_with(&[1, 2, 3, 4, 5], 1234);
        let copy = copy_sample(&original, 5).unwrap().unwrap();
        assert_eq!(sample_bytes(&copy), vec![1, 2, 3, 4, 5]);
        assert_eq!(unsafe { copy.GetSampleTime() }.unwrap(), 1234);
        let original_buffer = unsafe { original.GetBufferByIndex(0) }.unwrap();
        let copy_buffer = unsafe { copy.GetBufferByIndex(0) }.unwrap();
        assert_ne!(original_buffer.as_raw(), copy_buffer.as_raw());
    }

    #[test]
    fn a_shared_sample_smaller_than_its_format_is_not_passed_on() {
        let short = sample_with(&[1, 2, 3], 0);
        assert!(copy_sample(&short, 4).unwrap().is_none());
        unsafe {
            let nv12 = MFCreateMediaType().unwrap();
            nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
            nv12.SetUINT64(&MF_MT_FRAME_SIZE, (1280u64 << 32) | 720)
                .unwrap();
            assert_eq!(min_frame_bytes(&nv12), 1280 * 720 * 3 / 2);
            nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_MJPG).unwrap();
            assert_eq!(min_frame_bytes(&nv12), 0);
        }
    }

    #[test]
    fn a_busy_consumer_never_holds_up_a_shared_camera() {
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        #[allow(clippy::arc_with_non_send_sync)]
        let callback: SampleCallback = Arc::new(Mutex::new(Box::new(move |_| {
            let _ = entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
        })));
        let (handoff, _) = spawn_shared_handoff(callback).unwrap();
        let frame = || {
            SharedFrame(CallbackData {
                sample: sample_with(&[0], 0),
                shared_media_type: None,
                timestamp: Duration::ZERO,
                perf_counter: 0,
            })
        };
        handoff.try_send(frame()).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        handoff.try_send(frame()).unwrap();
        let started = Instant::now();
        assert!(matches!(
            handoff.try_send(frame()),
            Err(TrySendError::Full(_))
        ));
        assert!(started.elapsed() < Duration::from_millis(50));
        drop(release_tx);
    }

    #[test]
    fn a_stopped_shared_camera_hands_on_no_more_frames() {
        let calls = Arc::new(AtomicU64::new(0));
        let seen = calls.clone();
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        #[allow(clippy::arc_with_non_send_sync)]
        let callback: SampleCallback = Arc::new(Mutex::new(Box::new(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = entered_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
        })));
        let (handoff, worker) = spawn_shared_handoff(callback).unwrap();
        let frame = || {
            SharedFrame(CallbackData {
                sample: sample_with(&[0], 0),
                shared_media_type: None,
                timestamp: Duration::ZERO,
                perf_counter: 0,
            })
        };
        handoff.try_send(frame()).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        handoff.try_send(frame()).unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let _ = release_tx.send(());
        });
        let started = Instant::now();
        worker.halt();
        assert!(started.elapsed() >= Duration::from_millis(50));
        releaser.join().unwrap();
        drop(handoff);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn only_in_use_errors_open_the_camera_in_sharing_mode() {
        assert!(camera_in_use(MF_E_HW_MFT_FAILED_START_STREAMING));
        assert!(camera_in_use(MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED));
        assert!(camera_in_use(HRESULT::from_win32(
            ERROR_SHARING_VIOLATION.0
        )));
        assert!(!camera_in_use(E_FAIL));
        assert!(!camera_in_use(MF_E_INVALIDREQUEST));
    }
}
