use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::oneshot;
use wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

use crate::{ProjectUniforms, RenderingError, layer_build::GlContextLock};

#[cfg(target_os = "macos")]
use crate::iosurface_texture::{IOSurfaceTextureCache, import_metal_texture_to_wgpu_with_usage};
#[cfg(target_os = "macos")]
use cidre::{arc, cf, cv, io, mtl};
#[cfg(target_os = "macos")]
use foreign_types::ForeignType;

pub(crate) const DEFAULT_MAX_IN_FLIGHT: usize = 1;
pub(crate) const EXPORT_MAX_IN_FLIGHT: usize = 2;

const GPU_BUFFER_WAIT_TIMEOUT_SECS: u64 = 10;
const SOFTWARE_GPU_BUFFER_WAIT_TIMEOUT_SECS: u64 = 60;

/// Whether this process has selected a software (CPU rasterizer) wgpu adapter.
/// Software adapters like Windows WARP legitimately take tens of seconds for the
/// first cold render (pipeline compilation + full-frame rasterization on the CPU),
/// so readback waits get a much longer deadline before being treated as failures —
/// timing out the first frame is what used to leave the editor on a blank screen.
static SOFTWARE_ADAPTER_IN_USE: AtomicBool = AtomicBool::new(false);

pub(crate) fn note_software_adapter_in_use() {
    SOFTWARE_ADAPTER_IN_USE.store(true, Ordering::Release);
}

fn gpu_buffer_wait_timeout(export_deadlines: bool) -> std::time::Duration {
    if export_deadlines {
        return crate::decoder::EXPORT_STALL_LIMIT;
    }
    let secs = if SOFTWARE_ADAPTER_IN_USE.load(Ordering::Acquire) {
        SOFTWARE_GPU_BUFFER_WAIT_TIMEOUT_SECS
    } else {
        GPU_BUFFER_WAIT_TIMEOUT_SECS
    };
    std::time::Duration::from_secs(secs)
}

/// How long the readback of `frame_number` has been waited for.
fn readback_waited(started: Instant, frame_number: u32) -> std::time::Duration {
    #[cfg(test)]
    {
        started.elapsed() + readback_delay::injected(frame_number)
    }
    #[cfg(not(test))]
    {
        let _ = frame_number;
        started.elapsed()
    }
}

/// Test seam: makes one frame's readback look older than it is, to exercise
/// the readback deadlines without waiting for them.
#[cfg(test)]
pub(crate) mod readback_delay {
    use std::{cell::RefCell, collections::HashMap, time::Duration};

    thread_local! {
        static DELAYS: RefCell<HashMap<u32, Duration>> = RefCell::new(HashMap::new());
    }

    pub(crate) fn inject(frame_number: u32, delay: Duration) {
        DELAYS.with(|delays| delays.borrow_mut().insert(frame_number, delay));
    }

    pub(super) fn injected(frame_number: u32) -> Duration {
        DELAYS.with(|delays| {
            delays
                .borrow()
                .get(&frame_number)
                .copied()
                .unwrap_or_default()
        })
    }
}

#[cfg(target_os = "macos")]
fn metal_completion_signal(queue: &wgpu::Queue) -> Option<oneshot::Receiver<bool>> {
    objc2::rc::autoreleasepool(|_| unsafe {
        queue.as_hal::<wgpu_hal::api::Metal, _, _>(|queue| {
            let queue = queue?.as_raw().lock();
            let queue = &*queue.as_ptr().cast::<mtl::CmdQueue>();
            let mut marker = queue.new_cmd_buf()?;
            let (tx, rx) = oneshot::channel();
            let mut tx = Some(tx);
            let mut handler = mtl::CmdBufHandler::new1(move |buffer: &mut mtl::CmdBuf| {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(buffer.status() == mtl::CmdBufStatus::Completed);
                }
            });
            // A queue-ordered Metal completion marker wakes directly from Metal's
            // completion handler instead of hitting wgpu-hal's 1 ms sleep loop in
            // Device::wait.
            marker.add_completed_handler(&mut handler);
            marker.commit();
            Some(rx)
        })
    })
}

#[cfg(target_os = "macos")]
async fn wait_for_metal_completion(
    mut completed: oneshot::Receiver<bool>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> bool {
    if readback_waited(started, frame_number) > timeout {
        return false;
    }
    match completed.try_recv() {
        Ok(succeeded) => return succeeded && readback_waited(started, frame_number) <= timeout,
        Err(oneshot::error::TryRecvError::Closed) => return false,
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    let Some(remaining) = timeout.checked_sub(readback_waited(started, frame_number)) else {
        return false;
    };
    matches!(
        tokio::time::timeout(remaining, completed).await,
        Ok(Ok(true))
    ) && readback_waited(started, frame_number) <= timeout
}

fn accept_map_result(
    result: Result<(), wgpu::BufferAsyncError>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> Option<Result<(), wgpu::BufferAsyncError>> {
    (result.is_err() || readback_waited(started, frame_number) <= timeout).then_some(result)
}

async fn wait_for_submission(
    device: &wgpu::Device,
    submission: &wgpu::SubmissionIndex,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> bool {
    loop {
        let Some(remaining) = timeout.checked_sub(readback_waited(started, frame_number)) else {
            return false;
        };
        let device = device.clone();
        let submission = submission.clone();
        let waited = tokio::time::timeout(
            remaining,
            tokio::task::spawn_blocking(move || {
                device.poll(wgpu::PollType::WaitForSubmissionIndex(submission))
            }),
        )
        .await;
        match waited {
            Ok(Ok(Ok(_))) => return readback_waited(started, frame_number) <= timeout,
            Ok(Ok(Err(wgpu::PollError::Timeout))) => {}
            _ => return false,
        }
    }
}

async fn wait_for_map(
    device: &wgpu::Device,
    submission: &wgpu::SubmissionIndex,
    rx: &mut oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
    #[cfg(target_os = "macos")] metal_completed: Option<oneshot::Receiver<bool>>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> Result<(), RenderingError> {
    let gl = GlContextLock::for_device(device);
    let mapped = if gl.is_gl() {
        // A timed-out blocking wait keeps running and would hold the shared GL
        // lock through cancellation. Only the callback certifies this map.
        poll_gl_map(gl, rx, started, frame_number, timeout, || {
            device.poll(wgpu::PollType::Poll)
        })
        .await
    } else {
        wait_for_map_non_gl(
            device,
            submission,
            rx,
            #[cfg(target_os = "macos")]
            metal_completed,
            started,
            frame_number,
            timeout,
        )
        .await
    };
    mapped
        .ok_or(RenderingError::BufferMapWaitingFailed)?
        .map_err(RenderingError::BufferMapFailed)
}

async fn wait_for_map_non_gl(
    device: &wgpu::Device,
    submission: &wgpu::SubmissionIndex,
    rx: &mut oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
    #[cfg(target_os = "macos")] metal_completed: Option<oneshot::Receiver<bool>>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> Option<Result<(), wgpu::BufferAsyncError>> {
    if readback_waited(started, frame_number) > timeout {
        return rx.try_recv().ok().filter(Result::is_err);
    }
    match rx.try_recv() {
        Ok(result) => return accept_map_result(result, started, frame_number, timeout),
        Err(oneshot::error::TryRecvError::Closed) => return None,
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    match device.poll(wgpu::PollType::Poll) {
        Ok(status) => {
            match rx.try_recv() {
                Ok(result) => return accept_map_result(result, started, frame_number, timeout),
                Err(oneshot::error::TryRecvError::Closed) => return None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
            if matches!(status, wgpu::PollStatus::QueueEmpty) {
                return mapped_result(rx, started, frame_number, timeout).await;
            }
        }
        Err(_) => return rx.try_recv().ok().filter(Result::is_err),
    }
    #[cfg(target_os = "macos")]
    if let Some(completed) = metal_completed {
        let Some(remaining) = timeout.checked_sub(readback_waited(started, frame_number)) else {
            return rx.try_recv().ok().filter(Result::is_err);
        };
        enum MetalWaitOutcome {
            Mapped(Result<Result<(), wgpu::BufferAsyncError>, oneshot::error::RecvError>),
            Marker(Result<bool, oneshot::error::RecvError>),
        }
        let outcome = tokio::time::timeout(remaining, async {
            tokio::select! {
                biased;
                mapped = &mut *rx => MetalWaitOutcome::Mapped(mapped),
                done = completed => MetalWaitOutcome::Marker(done),
            }
        })
        .await;
        match outcome {
            Ok(MetalWaitOutcome::Mapped(Ok(result))) => {
                return accept_map_result(result, started, frame_number, timeout);
            }
            Ok(MetalWaitOutcome::Mapped(Err(_))) => return None,
            Ok(MetalWaitOutcome::Marker(Ok(true))) => match device.poll(wgpu::PollType::Poll) {
                Ok(status) => {
                    match rx.try_recv() {
                        Ok(result) => {
                            return accept_map_result(result, started, frame_number, timeout);
                        }
                        Err(oneshot::error::TryRecvError::Closed) => return None,
                        Err(oneshot::error::TryRecvError::Empty) => {}
                    }
                    if matches!(status, wgpu::PollStatus::QueueEmpty) {
                        return mapped_result(rx, started, frame_number, timeout).await;
                    }
                }
                Err(_) => return rx.try_recv().ok().filter(Result::is_err),
            },
            Ok(MetalWaitOutcome::Marker(Ok(false))) => {
                let _ = device.poll(wgpu::PollType::Poll);
                return rx.try_recv().ok().filter(Result::is_err);
            }
            Ok(MetalWaitOutcome::Marker(Err(_))) => {}
            Err(_) => return rx.try_recv().ok().filter(Result::is_err),
        }
    }
    if wait_for_submission(device, submission, started, frame_number, timeout).await {
        mapped_result(rx, started, frame_number, timeout).await
    } else {
        rx.try_recv().ok().filter(Result::is_err)
    }
}

#[cfg(any(target_os = "linux", test))]
async fn wait_for_work_done(
    device: &wgpu::Device,
    submission: &wgpu::SubmissionIndex,
    rx: &mut oneshot::Receiver<()>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> Result<(), RenderingError> {
    if readback_waited(started, frame_number) > timeout {
        return Err(RenderingError::BufferMapWaitingFailed);
    }
    match rx.try_recv() {
        Ok(()) => {
            return (readback_waited(started, frame_number) <= timeout)
                .then_some(())
                .ok_or(RenderingError::BufferMapWaitingFailed);
        }
        Err(oneshot::error::TryRecvError::Closed) => {
            return Err(RenderingError::BufferMapWaitingFailed);
        }
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    let status = device.poll(wgpu::PollType::Poll)?;
    match rx.try_recv() {
        Ok(()) => {
            return (readback_waited(started, frame_number) <= timeout)
                .then_some(())
                .ok_or(RenderingError::BufferMapWaitingFailed);
        }
        Err(oneshot::error::TryRecvError::Closed) => {
            return Err(RenderingError::BufferMapWaitingFailed);
        }
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    let ready = if matches!(status, wgpu::PollStatus::QueueEmpty) {
        true
    } else {
        wait_for_submission(device, submission, started, frame_number, timeout).await
    };
    if !ready {
        return Err(RenderingError::BufferMapWaitingFailed);
    }
    match rx.try_recv() {
        Ok(()) => {
            return (readback_waited(started, frame_number) <= timeout)
                .then_some(())
                .ok_or(RenderingError::BufferMapWaitingFailed);
        }
        Err(oneshot::error::TryRecvError::Closed) => {
            return Err(RenderingError::BufferMapWaitingFailed);
        }
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    let remaining = timeout
        .checked_sub(readback_waited(started, frame_number))
        .ok_or(RenderingError::BufferMapWaitingFailed)?;
    tokio::time::timeout(remaining, rx)
        .await
        .map_err(|_| RenderingError::BufferMapWaitingFailed)?
        .map_err(|_| RenderingError::BufferMapWaitingFailed)?;
    (readback_waited(started, frame_number) <= timeout)
        .then_some(())
        .ok_or(RenderingError::BufferMapWaitingFailed)
}

async fn poll_gl_map(
    gl: GlContextLock,
    rx: &mut oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
    mut poll: impl FnMut() -> Result<wgpu::PollStatus, wgpu::PollError>,
) -> Option<Result<(), wgpu::BufferAsyncError>> {
    while readback_waited(started, frame_number) < timeout {
        match rx.try_recv() {
            Ok(result) => return Some(result),
            Err(oneshot::error::TryRecvError::Closed) => return None,
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
        if let Some(_guard) = gl.try_lock() {
            poll().ok()?;
        }
        let remaining = timeout.checked_sub(readback_waited(started, frame_number))?;
        let interval = remaining.min(std::time::Duration::from_millis(1));
        if let Ok(result) = tokio::time::timeout(interval, &mut *rx).await {
            return result.ok().filter(|result| {
                result.is_err() || readback_waited(started, frame_number) <= timeout
            });
        }
    }
    None
}

/// The result of a `map_async` whose submission has finished. wgpu runs map
/// callbacks on whichever thread's poll collected them, so when several
/// renderers share a device, another thread can still be about to run this
/// buffer's callback after this thread's own wait returned.
async fn mapped_result(
    rx: &mut oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
    started: Instant,
    frame_number: u32,
    timeout: std::time::Duration,
) -> Option<Result<(), wgpu::BufferAsyncError>> {
    match rx.try_recv() {
        Ok(result) => return accept_map_result(result, started, frame_number, timeout),
        Err(oneshot::error::TryRecvError::Closed) => return None,
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    let remaining = timeout.checked_sub(readback_waited(started, frame_number))?;
    let result = tokio::time::timeout(remaining, rx).await.ok()?.ok()?;
    accept_map_result(result, started, frame_number, timeout)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FinishEncoderTimings {
    pub wait_previous_duration: std::time::Duration,
    pub resize_duration: std::time::Duration,
    pub submit_readback_duration: std::time::Duration,
}

pub struct NV12BufferPool {
    buffers: Arc<Mutex<Vec<Vec<u8>>>>,
}

const MAX_POOLED_BUFFERS: usize = 8;

struct PooledNv12Buffer {
    data: Vec<u8>,
    pool: Option<Arc<Mutex<Vec<Vec<u8>>>>>,
}

impl Drop for PooledNv12Buffer {
    fn drop(&mut self) {
        let Some(pool) = self.pool.take() else {
            return;
        };

        let mut data = std::mem::take(&mut self.data);
        data.clear();

        if let Ok(mut buffers) = pool.lock()
            && buffers.len() < MAX_POOLED_BUFFERS
        {
            buffers.push(data);
        }
    }
}

#[derive(Clone)]
pub struct SharedNv12Buffer(Arc<PooledNv12Buffer>);

impl SharedNv12Buffer {
    fn new(data: Vec<u8>, pool: Option<Arc<Mutex<Vec<Vec<u8>>>>>) -> Self {
        Self(Arc::new(PooledNv12Buffer { data, pool }))
    }

    pub fn from_vec(data: Vec<u8>) -> Self {
        Self::new(data, None)
    }

    pub fn from_arc_vec(data: Arc<Vec<u8>>) -> Self {
        Self::from_vec(Arc::unwrap_or_clone(data))
    }

    pub fn into_vec(self) -> Vec<u8> {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.pool = None;
                std::mem::take(&mut inner.data)
            }
            Err(shared) => shared.data.clone(),
        }
    }
}

impl AsRef<[u8]> for SharedNv12Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.0.data
    }
}

impl Deref for SharedNv12Buffer {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.0.data
    }
}

impl NV12BufferPool {
    pub fn new(pre_alloc: usize) -> Self {
        Self {
            buffers: Arc::new(Mutex::new(Vec::with_capacity(pre_alloc))),
        }
    }

    pub fn acquire(&self, size: usize) -> Vec<u8> {
        if let Ok(mut buffers) = self.buffers.lock()
            && let Some(pos) = buffers.iter().position(|b| b.capacity() >= size)
        {
            let mut buf = buffers.swap_remove(pos);
            buf.clear();
            return buf;
        }

        Vec::with_capacity(size)
    }

    pub fn wrap(&self, data: Vec<u8>) -> SharedNv12Buffer {
        SharedNv12Buffer::new(data, Some(Arc::clone(&self.buffers)))
    }
}

pub struct RgbaToNv12Converter {
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    params_buffer: wgpu::Buffer,
    nv12_buffer: Option<wgpu::Buffer>,
    readback_buffers: Vec<Option<Arc<wgpu::Buffer>>>,
    current_readback: usize,
    max_in_flight: usize,
    pending: VecDeque<PendingNv12Output>,
    cached_width: u32,
    cached_height: u32,
    cached_stride: u32,
    source_bind_groups: Vec<(wgpu::Texture, wgpu::BindGroup)>,
    surface_output: bool,
    #[cfg(target_os = "macos")]
    surface_ring: Option<Nv12SurfaceRing>,
    #[cfg(target_os = "macos")]
    plane_pipeline: Option<Nv12PlanePipeline>,
    #[cfg(all(test, target_os = "macos"))]
    surface_setup_should_fail: bool,
    #[cfg(target_os = "linux")]
    external_ring: Option<crate::linux_gpu::SharedRing>,
    #[cfg(target_os = "linux")]
    external_output: bool,
    export_deadlines: bool,
}

/// An NV12 CVPixelBuffer produced by the GPU converter, ready for zero-copy
/// VideoToolbox encoding. Consumers outside this crate use the raw-pointer and
/// locked-plane accessors so they need no CoreVideo bindings of their own.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub struct Nv12Surface(arc::R<cv::PixelBuf>);

#[cfg(target_os = "macos")]
unsafe impl Send for Nv12Surface {}
#[cfg(target_os = "macos")]
unsafe impl Sync for Nv12Surface {}

#[cfg(target_os = "macos")]
impl Nv12Surface {
    /// The underlying `CVPixelBufferRef`, valid while `self` is alive.
    pub fn as_pixel_buffer_ptr(&self) -> *mut std::ffi::c_void {
        (self.0.as_ref() as *const cv::PixelBuf as *const std::ffi::c_void).cast_mut()
    }

    /// Locks the buffer for CPU reads and hands the callback both NV12 planes
    /// with their strides: `(y, y_stride, uv, uv_stride)`.
    pub fn with_locked_planes<T>(
        &self,
        callback: impl FnOnce(&[u8], usize, &[u8], usize) -> T,
    ) -> Option<T> {
        let mut buf = self.0.clone();
        unsafe {
            buf.lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY)
                .result()
                .ok()?;
        }
        let y_stride = buf.plane_bytes_per_row(0);
        let uv_stride = buf.plane_bytes_per_row(1);
        let y_height = buf.plane_height(0);
        let uv_height = buf.plane_height(1);
        let result = unsafe {
            let y_plane =
                std::slice::from_raw_parts(buf.plane_base_address(0), y_stride * y_height);
            let uv_plane =
                std::slice::from_raw_parts(buf.plane_base_address(1), uv_stride * uv_height);
            callback(y_plane, y_stride, uv_plane, uv_stride)
        };
        unsafe {
            buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY);
        }
        Some(result)
    }
}

#[cfg(target_os = "macos")]
fn surface_allocation_attributes(limit: usize) -> Result<arc::R<cf::Dictionary>, RenderingError> {
    let threshold = cf::Number::from_usize(limit);
    cf::Dictionary::with_keys_values(
        &[cv::pixel_buffer_pool::aux_attr_keys::allocation_threashold().as_ref()],
        &[threshold.as_ref()],
    )
    .ok_or_else(|| RenderingError::Surface("Failed to create surface allocation limit".to_string()))
}

#[cfg(target_os = "macos")]
async fn acquire_surface_buffer<T: Send>(
    owner: &mut T,
    mut allocate: impl FnMut(&mut T) -> Result<arc::R<cv::PixelBuf>, cidre::os::Error> + Send,
) -> Result<arc::R<cv::PixelBuf>, RenderingError> {
    let started = Instant::now();
    loop {
        let error = match allocate(owner) {
            Ok(buffer) => return Ok(buffer),
            Err(error) => error,
        };
        if error != cv::err::WOULD_EXCEED_ALLOCATION_THRESHOLD
            || started.elapsed() >= std::time::Duration::from_secs(2)
        {
            return Err(RenderingError::Surface(format!(
                "Surface pool is unavailable: {error}"
            )));
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

#[cfg(target_os = "macos")]
// The pool controls reuse; cached imports must not keep a CVPixelBuffer lease.
// CoreVideo also tracks CVMetalTexture consumers that do not retain that buffer.
struct Nv12SurfaceSlot {
    surface: arc::R<io::Surf>,
    y_texture: wgpu::Texture,
    uv_texture: wgpu::Texture,
    plane_bind_groups: Vec<(wgpu::Texture, wgpu::BindGroup)>,
}

#[cfg(target_os = "macos")]
struct Nv12SurfaceRing {
    texture_cache: IOSurfaceTextureCache,
    slots: Vec<Nv12SurfaceSlot>,
    pool: Option<arc::R<cv::PixelBufPool>>,
    allocation_attributes: arc::R<cf::Dictionary>,
    next: usize,
    size: (u32, u32),
    plane_writes: bool,
}

// SAFETY: same contract as RgbaToBgraSurfaceConverter — the CF objects have
// atomic refcounts and all access is serialized by the owning converter.
#[cfg(target_os = "macos")]
unsafe impl Send for Nv12SurfaceRing {}

#[cfg(target_os = "macos")]
impl Nv12SurfaceRing {
    const SLOTS: usize = 8;
    const MAX_BUFFERS: usize = 32;

    fn new(plane_writes: bool) -> Result<Self, RenderingError> {
        let texture_cache = IOSurfaceTextureCache::new()
            .ok_or_else(|| RenderingError::Surface("Metal device is unavailable".to_string()))?;
        Ok(Self {
            texture_cache,
            slots: Vec::new(),
            pool: None,
            allocation_attributes: surface_allocation_attributes(Self::MAX_BUFFERS)?,
            next: 0,
            size: (0, 0),
            plane_writes,
        })
    }

    fn ensure_size(
        &mut self,
        _device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(), RenderingError> {
        if self.size == (width, height) && self.pool.is_some() {
            return Ok(());
        }

        let minimum_count = cf::Number::from_usize(3);
        let width_number = cf::Number::from_usize(width as usize);
        let height_number = cf::Number::from_usize(height as usize);
        let io_surface_properties = cf::Dictionary::new();
        let pool_keys: [&cf::Type; 1] =
            [cv::pixel_buffer_pool::keys::minimum_buffer_count().as_ref()];
        let pool_values: [&cf::Type; 1] = [minimum_count.as_ref()];
        let pool_attributes = cf::Dictionary::with_keys_values(&pool_keys, &pool_values)
            .ok_or_else(|| {
                RenderingError::Surface("Failed to create pixel buffer pool attributes".to_string())
            })?;
        let pixel_buffer_keys: [&cf::Type; 5] = [
            cv::pixel_buffer::keys::pixel_format().as_ref(),
            cv::pixel_buffer::keys::width().as_ref(),
            cv::pixel_buffer::keys::height().as_ref(),
            cv::pixel_buffer::keys::io_surf_props().as_ref(),
            cv::pixel_buffer::keys::metal_compatibility().as_ref(),
        ];
        let pixel_buffer_values: [&cf::Type; 5] = [
            cv::PixelFormat::_420V.to_cf_number().as_ref(),
            width_number.as_ref(),
            height_number.as_ref(),
            io_surface_properties.as_ref(),
            cf::Boolean::value_true().as_ref(),
        ];
        let pixel_buffer_attributes =
            cf::Dictionary::with_keys_values(&pixel_buffer_keys, &pixel_buffer_values).ok_or_else(
                || RenderingError::Surface("Failed to create pixel buffer attributes".to_string()),
            )?;
        let pool = cv::PixelBufPool::new(
            Some(pool_attributes.as_ref()),
            Some(pixel_buffer_attributes.as_ref()),
        )
        .map_err(|error| RenderingError::Surface(error.to_string()))?;

        self.pool = Some(pool);
        self.slots.clear();
        self.next = 0;
        self.size = (width, height);
        Ok(())
    }

    async fn next_slot(
        &mut self,
        device: &wgpu::Device,
    ) -> Result<(arc::R<cv::PixelBuf>, &mut Nv12SurfaceSlot), RenderingError> {
        if self.pool.is_none() {
            return Err(RenderingError::Surface(
                "NV12 pool is unavailable".to_string(),
            ));
        }
        let pixel_buffer = acquire_surface_buffer(self, |this| {
            this.pool
                .as_ref()
                .expect("pool checked above")
                .pixel_buf_with_aux_attrs(Some(&this.allocation_attributes))
        })
        .await?;
        let io_surface = pixel_buffer
            .io_surf()
            .ok_or_else(|| RenderingError::Surface("Pixel buffer has no IOSurface".to_string()))?;
        let index = if let Some(index) = self
            .slots
            .iter()
            .position(|slot| std::ptr::eq(slot.surface.as_ref(), io_surface))
        {
            index
        } else {
            let (width, height) = self.size;
            let (metal_usage, usage) = if self.plane_writes {
                (
                    mtl::TextureUsage::SHADER_WRITE,
                    wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_DST,
                )
            } else {
                (
                    mtl::TextureUsage::SHADER_READ,
                    wgpu::TextureUsages::COPY_DST,
                )
            };
            let y_metal = self
                .texture_cache
                .create_y_texture_with_usage(io_surface, width, height, metal_usage)
                .map_err(|error| RenderingError::Surface(error.to_string()))?;
            let y_texture = import_metal_texture_to_wgpu_with_usage(
                device,
                &y_metal,
                wgpu::TextureFormat::R8Unorm,
                width,
                height,
                usage,
                Some("NV12 IOSurface Y"),
            )
            .map_err(|error| RenderingError::Surface(error.to_string()))?;
            let uv_metal = self
                .texture_cache
                .create_uv_texture_with_usage(io_surface, width, height, metal_usage)
                .map_err(|error| RenderingError::Surface(error.to_string()))?;
            let uv_texture = import_metal_texture_to_wgpu_with_usage(
                device,
                &uv_metal,
                wgpu::TextureFormat::Rg8Unorm,
                width / 2,
                height / 2,
                usage,
                Some("NV12 IOSurface UV"),
            )
            .map_err(|error| RenderingError::Surface(error.to_string()))?;
            let slot = Nv12SurfaceSlot {
                surface: io_surface.retained(),
                y_texture,
                uv_texture,
                plane_bind_groups: Vec::new(),
            };
            if self.slots.len() < Self::SLOTS {
                self.slots.push(slot);
                self.slots.len() - 1
            } else {
                let index = self.next;
                self.slots[index] = slot;
                self.next = (index + 1) % Self::SLOTS;
                index
            }
        };
        Ok((pixel_buffer, &mut self.slots[index]))
    }
}

#[cfg(target_os = "macos")]
struct Nv12PlanePipeline {
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

#[cfg(target_os = "macos")]
impl Nv12PlanePipeline {
    /// Writing the planes needs r8unorm and rg8unorm storage textures, which
    /// WebGPU leaves to adapter-specific format features.
    fn supported(device: &wgpu::Device) -> bool {
        device
            .features()
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
    }

    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RGBA to NV12 Planes Converter"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "shaders/rgba_to_nv12_planes.wgsl"
            ))),
        });
        let storage = |binding, format| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("RGBA to NV12 Planes Bind Group Layout"),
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
                storage(1, wgpu::TextureFormat::R8Unorm),
                storage(2, wgpu::TextureFormat::Rg8Unorm),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("RGBA to NV12 Planes Pipeline Layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("RGBA to NV12 Planes Pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            pipeline,
            bind_group_layout,
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        slot: &mut Nv12SurfaceSlot,
        source_texture: &wgpu::Texture,
        params_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        if let Some((_, bind_group)) = slot
            .plane_bind_groups
            .iter()
            .find(|(texture, _)| texture == source_texture)
        {
            return bind_group.clone();
        }
        let source_view = source_texture.create_view(&Default::default());
        let y_view = slot.y_texture.create_view(&Default::default());
        let uv_view = slot.uv_texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RGBA to NV12 Planes Bind Group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&uv_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: params_buffer.as_entire_binding(),
                },
            ],
        });
        if slot.plane_bind_groups.len() >= 2 {
            slot.plane_bind_groups.remove(0);
        }
        slot.plane_bind_groups
            .push((source_texture.clone(), bind_group.clone()));
        bind_group
    }
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Nv12Params {
    width: u32,
    height: u32,
    y_stride: u32,
    uv_stride: u32,
}

impl RgbaToNv12Converter {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RGBA to NV12 Converter"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "shaders/rgba_to_nv12.wgsl"
            ))),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("RGBA to NV12 Bind Group Layout"),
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
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("RGBA to NV12 Pipeline Layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("RGBA to NV12 Pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("NV12 Params Buffer"),
            size: std::mem::size_of::<Nv12Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            bind_group_layout,
            params_buffer,
            nv12_buffer: None,
            readback_buffers: vec![None; DEFAULT_MAX_IN_FLIGHT + 1],
            current_readback: 0,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            pending: VecDeque::with_capacity(DEFAULT_MAX_IN_FLIGHT + 1),
            cached_width: 0,
            cached_height: 0,
            cached_stride: 0,
            source_bind_groups: Vec::new(),
            surface_output: false,
            #[cfg(target_os = "macos")]
            surface_ring: None,
            #[cfg(target_os = "macos")]
            plane_pipeline: None,
            #[cfg(all(test, target_os = "macos"))]
            surface_setup_should_fail: false,
            #[cfg(target_os = "linux")]
            external_ring: None,
            #[cfg(target_os = "linux")]
            external_output: false,
            export_deadlines: false,
        }
    }

    pub fn set_max_in_flight(&mut self, max_in_flight: usize) {
        self.max_in_flight = max_in_flight.max(1);
    }

    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// See `FrameRenderer::use_export_deadlines`.
    pub fn use_export_deadlines(&mut self) {
        self.export_deadlines = true;
    }

    /// Keep NV12 output on the GPU: the compute result is copied into a ring
    /// of CUDA-shared buffers for NVENC instead of being read back.
    #[cfg(target_os = "linux")]
    pub fn enable_external_output(&mut self) {
        self.external_output = true;
    }

    /// Emit IOSurface-backed NV12 CVPixelBuffers instead of CPU readbacks:
    /// the same compute output is GPU-copied into imported IOSurface planes
    /// (byte-identical pixel values, 256-aligned stride for the buffer→texture
    /// copy). If the surface machinery fails at any point the converter falls
    /// back to readback mode permanently.
    #[cfg(target_os = "macos")]
    pub fn enable_surface_output(&mut self) {
        self.surface_output = true;
    }

    fn aligned_stride(&self, width: u32) -> u32 {
        if self.surface_output {
            width.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT)
        } else {
            (width + 3) & !3
        }
    }

    fn plane_writes(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.surface_output
                && self
                    .surface_ring
                    .as_ref()
                    .is_some_and(|ring| ring.plane_writes)
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn nv12_size(&self, width: u32, height: u32) -> u64 {
        let stride = self.aligned_stride(width) as u64;
        let aligned_height = ((height + 1) & !1) as u64;
        let y_size = stride * aligned_height;
        let uv_size = stride * (aligned_height / 2);
        y_size + uv_size
    }

    fn ensure_buffers(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        #[cfg(target_os = "macos")]
        if self.surface_output {
            let ring_result = {
                #[cfg(all(test, target_os = "macos"))]
                if self.surface_setup_should_fail {
                    Err(RenderingError::Surface(
                        "test surface setup failure".to_string(),
                    ))
                } else {
                    match self.surface_ring.as_mut() {
                        Some(ring) => ring.ensure_size(device, width, height),
                        None => Nv12SurfaceRing::new(Nv12PlanePipeline::supported(device))
                            .and_then(|mut ring| {
                                ring.ensure_size(device, width, height)?;
                                self.surface_ring = Some(ring);
                                Ok(())
                            }),
                    }
                }
                #[cfg(not(all(test, target_os = "macos")))]
                {
                    match self.surface_ring.as_mut() {
                        Some(ring) => ring.ensure_size(device, width, height),
                        None => Nv12SurfaceRing::new(Nv12PlanePipeline::supported(device))
                            .and_then(|mut ring| {
                                ring.ensure_size(device, width, height)?;
                                self.surface_ring = Some(ring);
                                Ok(())
                            }),
                    }
                }
            };
            if let Err(error) = ring_result {
                tracing::warn!(
                    %error,
                    "NV12 IOSurface ring unavailable, falling back to CPU readback output"
                );
                self.surface_output = false;
                self.surface_ring = None;
                self.cached_width = 0;
            }
            if self.plane_writes() && self.plane_pipeline.is_none() {
                self.plane_pipeline = Some(Nv12PlanePipeline::new(device));
            }
        }

        let required_buffers = self.max_in_flight + 1;
        let stride = self.aligned_stride(width);
        let needs_nv12_buffer = !self.plane_writes();
        let dimensions_match = self.cached_width == width
            && self.cached_height == height
            && self.cached_stride == stride
            && self.nv12_buffer.is_some() == needs_nv12_buffer;
        #[cfg(target_os = "macos")]
        if dimensions_match && self.surface_output {
            self.readback_buffers.fill(None);
            return;
        }
        if dimensions_match
            && self.readback_buffers.len() == required_buffers
            && self.readback_buffers.iter().all(Option::is_some)
        {
            return;
        }

        let nv12_size = self.nv12_size(width, height);
        let aligned_size = nv12_size.div_ceil(4) * 4;

        self.nv12_buffer = needs_nv12_buffer.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("NV12 Storage Buffer"),
                size: aligned_size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        });

        let make_readback = || {
            Arc::new(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("NV12 Readback Buffer"),
                size: nv12_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }))
        };

        self.readback_buffers = if self.surface_output {
            vec![None; required_buffers]
        } else {
            (0..required_buffers)
                .map(|_| Some(make_readback()))
                .collect()
        };
        self.current_readback = 0;
        self.cached_width = width;
        self.cached_height = height;
        self.cached_stride = stride;
        self.source_bind_groups.clear();
    }

    fn source_bind_group(
        &mut self,
        device: &wgpu::Device,
        source_texture: &wgpu::Texture,
    ) -> Option<wgpu::BindGroup> {
        if let Some((_, bind_group)) = self
            .source_bind_groups
            .iter()
            .find(|(texture, _)| texture == source_texture)
        {
            return Some(bind_group.clone());
        }
        let nv12_buffer = self.nv12_buffer.as_ref()?;
        let source_view = source_texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RGBA to NV12 Bind Group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: nv12_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.params_buffer.as_entire_binding(),
                },
            ],
        });
        if self.source_bind_groups.len() >= 2 {
            self.source_bind_groups.remove(0);
        }
        self.source_bind_groups
            .push((source_texture.clone(), bind_group.clone()));
        Some(bind_group)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn submit_conversion(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        source_texture: &wgpu::Texture,
        width: u32,
        height: u32,
        frame_number: u32,
        frame_rate: u32,
    ) -> Result<bool, RenderingError> {
        if width == 0 || height == 0 {
            return Ok(false);
        }

        self.ensure_buffers(device, width, height);

        let y_stride = self.aligned_stride(width);
        let uv_stride = self.aligned_stride(width);

        let params = Nv12Params {
            width,
            height,
            y_stride,
            uv_stride,
        };

        #[cfg(target_os = "macos")]
        if self.plane_writes()
            && let (Some(ring), Some(planes)) =
                (self.surface_ring.as_mut(), self.plane_pipeline.as_ref())
        {
            queue.write_buffer(&self.params_buffer, 0, bytemuck::cast_slice(&[params]));
            let (pixel_buffer, slot) = ring.next_slot(device).await?;
            let bind_group = planes.bind_group(device, slot, source_texture, &self.params_buffer);
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("RGBA to NV12 Planes Conversion"),
                    ..Default::default()
                });
                pass.set_pipeline(&planes.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(width.div_ceil(4 * 8), height.div_ceil(2 * 8), 1);
            }
            self.pending
                .push_back(PendingNv12Output::Surface(PendingNv12Surface {
                    pixel_buffer,
                    completed: None,
                    width,
                    height,
                    y_stride,
                    frame_number,
                    frame_rate,
                    export_deadlines: self.export_deadlines,
                }));
            return Ok(true);
        }

        let Some(bind_group) = self.source_bind_group(device, source_texture) else {
            return Ok(false);
        };
        let Some(nv12_buffer) = self.nv12_buffer.as_ref() else {
            return Ok(false);
        };

        queue.write_buffer(&self.params_buffer, 0, bytemuck::cast_slice(&[params]));

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("RGBA to NV12 Conversion"),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(width.div_ceil(4 * 8), height.div_ceil(2 * 8), 1);
        }

        #[cfg(target_os = "macos")]
        if self.surface_output
            && let Some(ring) = self.surface_ring.as_mut()
        {
            let (pixel_buffer, slot) = ring.next_slot(device).await?;
            let y_plane_bytes = (y_stride as u64) * (height as u64);
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: nv12_buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(y_stride),
                        rows_per_image: None,
                    },
                },
                slot.y_texture.as_image_copy(),
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: nv12_buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: y_plane_bytes,
                        bytes_per_row: Some(uv_stride),
                        rows_per_image: None,
                    },
                },
                slot.uv_texture.as_image_copy(),
                wgpu::Extent3d {
                    width: width / 2,
                    height: height / 2,
                    depth_or_array_layers: 1,
                },
            );
            self.pending
                .push_back(PendingNv12Output::Surface(PendingNv12Surface {
                    pixel_buffer,
                    completed: None,
                    width,
                    height,
                    y_stride,
                    frame_number,
                    frame_rate,
                    export_deadlines: self.export_deadlines,
                }));
            return Ok(true);
        }

        #[cfg(target_os = "linux")]
        if self.external_output {
            let nv12_size = self.nv12_size(width, height);
            if self
                .external_ring
                .as_ref()
                .is_none_or(|ring| ring.size() < nv12_size)
            {
                // Frames in flight between renderer and encoder hold slots,
                // so the ring covers both channels' depth.
                match crate::linux_gpu::SharedRing::new(device, 16, nv12_size, "NV12 CUDA Output") {
                    Ok(ring) => self.external_ring = Some(ring),
                    Err(error) => {
                        tracing::warn!(%error, "CUDA output unavailable, reading frames back");
                        self.external_output = false;
                    }
                }
            }
            if let Some(ring) = self.external_ring.as_mut().filter(|_| self.external_output) {
                let slot = ring
                    .acquire(device)
                    .ok_or(RenderingError::BufferMapWaitingFailed)?;
                encoder.copy_buffer_to_buffer(nv12_buffer, 0, &slot.shared.buffer, 0, nv12_size);
                self.pending
                    .push_back(PendingNv12Output::External(PendingNv12External {
                        slot: Some(slot),
                        armed: None,
                        width,
                        height,
                        y_stride,
                        frame_number,
                        frame_rate,
                        export_deadlines: self.export_deadlines,
                    }));
                return Ok(true);
            }
        }

        let readback_idx = self.current_readback;
        if !self.readback_buffers.is_empty() {
            self.current_readback = (self.current_readback + 1) % self.readback_buffers.len();
        }
        let readback_buffer = match self
            .readback_buffers
            .get(readback_idx)
            .and_then(Option::as_ref)
        {
            Some(b) => b.clone(),
            None => return Ok(false),
        };
        let nv12_size = self.nv12_size(width, height);
        encoder.copy_buffer_to_buffer(nv12_buffer, 0, &readback_buffer, 0, nv12_size);

        self.pending
            .push_back(PendingNv12Output::Readback(PendingNv12Readback {
                armed: None,
                #[cfg(target_os = "macos")]
                metal_completed: None,
                mapped: false,
                buffer: readback_buffer,
                width,
                height,
                y_stride,
                frame_number,
                frame_rate,
                export_deadlines: self.export_deadlines,
            }));

        Ok(true)
    }

    /// Arms the pending output after its command buffer has been submitted:
    /// readback mode starts the buffer map, surface mode registers a
    /// native queue completion signal.
    pub fn after_submit(&mut self, queue: &wgpu::Queue, submission: &wgpu::SubmissionIndex) {
        match self.pending.back_mut() {
            Some(PendingNv12Output::Readback(pending)) => {
                let (tx, rx) = oneshot::channel();
                pending
                    .buffer
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        let _ = tx.send(result);
                    });
                pending.armed = Some((rx, submission.clone()));
                #[cfg(target_os = "macos")]
                {
                    pending.metal_completed = metal_completion_signal(queue);
                }
                pending.mapped = true;
            }
            #[cfg(target_os = "macos")]
            Some(PendingNv12Output::Surface(pending)) => {
                pending.completed = metal_completion_signal(queue);
            }
            #[cfg(target_os = "linux")]
            Some(PendingNv12Output::External(pending)) => {
                let (tx, rx) = oneshot::channel();
                queue.on_submitted_work_done(move || {
                    let _ = tx.send(());
                });
                pending.armed = Some((rx, submission.clone()));
            }
            None => {}
        }
        let _ = queue;
    }

    pub fn take_pending(&mut self) -> Option<PendingNv12Output> {
        self.pending.pop_front()
    }
}

pub enum PendingNv12Output {
    Readback(PendingNv12Readback),
    #[cfg(target_os = "macos")]
    Surface(PendingNv12Surface),
    #[cfg(target_os = "linux")]
    External(PendingNv12External),
}

#[cfg(target_os = "linux")]
pub struct PendingNv12External {
    slot: Option<Arc<crate::linux_gpu::RingSlot>>,
    armed: Option<(oneshot::Receiver<()>, wgpu::SubmissionIndex)>,
    width: u32,
    height: u32,
    y_stride: u32,
    frame_number: u32,
    frame_rate: u32,
    export_deadlines: bool,
}

#[cfg(target_os = "linux")]
impl Drop for PendingNv12External {
    fn drop(&mut self) {
        // Abandoned before hand-off (error or flush): free the slot.
        if let Some(slot) = self.slot.take() {
            slot.release();
        }
    }
}

#[cfg(target_os = "linux")]
impl PendingNv12External {
    async fn wait(mut self, device: &wgpu::Device) -> Result<Nv12RenderedFrame, RenderingError> {
        let Some((mut rx, submission)) = self.armed.take() else {
            return Err(RenderingError::BufferMapWaitingFailed);
        };
        let started = Instant::now();
        let timeout_duration = gpu_buffer_wait_timeout(self.export_deadlines);
        wait_for_work_done(
            device,
            &submission,
            &mut rx,
            started,
            self.frame_number,
            timeout_duration,
        )
        .await?;
        let slot = self
            .slot
            .take()
            .ok_or(RenderingError::BufferMapWaitingFailed)?;
        let target_time_ns =
            (self.frame_number as u64 * 1_000_000_000) / self.frame_rate.max(1) as u64;
        Ok(Nv12RenderedFrame {
            data: SharedNv12Buffer::from_vec(Vec::new()),
            width: self.width,
            height: self.height,
            y_stride: self.y_stride,
            frame_number: self.frame_number,
            target_time_ns,
            format: GpuOutputFormat::Nv12,
            gpu: Some(Arc::new(crate::linux_gpu::GpuNv12Output {
                slot,
                y_stride: self.y_stride,
                uv_offset: u64::from(self.y_stride) * u64::from(self.height),
                uv_stride: self.y_stride,
            })),
        })
    }
}

impl PendingNv12Output {
    pub async fn wait_with_pool(
        self,
        device: &wgpu::Device,
        buffer_pool: Option<&mut NV12BufferPool>,
    ) -> Result<Nv12RenderedFrame, RenderingError> {
        match self {
            Self::Readback(pending) => pending.wait_with_pool(device, buffer_pool).await,
            #[cfg(target_os = "macos")]
            Self::Surface(pending) => pending.wait(device).await,
            #[cfg(target_os = "linux")]
            Self::External(pending) => pending.wait(device).await,
        }
    }
}

#[cfg(target_os = "macos")]
pub struct PendingNv12Surface {
    pixel_buffer: arc::R<cv::PixelBuf>,
    completed: Option<oneshot::Receiver<bool>>,
    width: u32,
    height: u32,
    y_stride: u32,
    frame_number: u32,
    frame_rate: u32,
    export_deadlines: bool,
}

#[cfg(target_os = "macos")]
unsafe impl Send for PendingNv12Surface {}

#[cfg(target_os = "macos")]
impl PendingNv12Surface {
    async fn wait(mut self, device: &wgpu::Device) -> Result<Nv12RenderedFrame, RenderingError> {
        let completed = self
            .completed
            .take()
            .ok_or(RenderingError::BufferMapWaitingFailed)?;
        let started = Instant::now();
        let timeout_duration = gpu_buffer_wait_timeout(self.export_deadlines);
        if !wait_for_metal_completion(completed, started, self.frame_number, timeout_duration).await
        {
            return Err(RenderingError::BufferMapWaitingFailed);
        }
        device.poll(wgpu::PollType::Poll)?;

        let target_time_ns =
            (self.frame_number as u64 * 1_000_000_000) / self.frame_rate.max(1) as u64;

        Ok(Nv12RenderedFrame {
            data: SharedNv12Buffer::from_vec(Vec::new()),
            width: self.width,
            height: self.height,
            y_stride: self.y_stride,
            frame_number: self.frame_number,
            target_time_ns,
            format: GpuOutputFormat::Nv12,
            surface: Some(Nv12Surface(self.pixel_buffer)),
            #[cfg(target_os = "linux")]
            gpu: None,
        })
    }
}

pub struct PendingNv12Readback {
    armed: Option<(
        oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
        wgpu::SubmissionIndex,
    )>,
    #[cfg(target_os = "macos")]
    metal_completed: Option<oneshot::Receiver<bool>>,
    mapped: bool,
    buffer: Arc<wgpu::Buffer>,
    pub width: u32,
    pub height: u32,
    pub y_stride: u32,
    pub frame_number: u32,
    pub frame_rate: u32,
    export_deadlines: bool,
}

impl PendingNv12Readback {
    fn unmap(&mut self) {
        if self.mapped {
            self.mapped = false;
            self.buffer.unmap();
        }
    }

    fn cancel(mut self) -> RenderingError {
        self.unmap();
        RenderingError::BufferMapWaitingFailed
    }

    pub async fn wait_with_pool(
        mut self,
        device: &wgpu::Device,
        buffer_pool: Option<&mut NV12BufferPool>,
    ) -> Result<Nv12RenderedFrame, RenderingError> {
        let Some((mut rx, submission)) = self.armed.take() else {
            return Err(self.cancel());
        };
        #[cfg(target_os = "macos")]
        let metal_completed = self.metal_completed.take();

        let started = Instant::now();
        let timeout = gpu_buffer_wait_timeout(self.export_deadlines);
        wait_for_map(
            device,
            &submission,
            &mut rx,
            #[cfg(target_os = "macos")]
            metal_completed,
            started,
            self.frame_number,
            timeout,
        )
        .await?;

        let buffer_slice = self.buffer.slice(..);
        let data = buffer_slice.get_mapped_range();
        let data_len = data.len();

        let nv12_data = if let Some(pool) = buffer_pool {
            let mut buf = pool.acquire(data_len);
            buf.extend_from_slice(&data);
            pool.wrap(buf)
        } else {
            SharedNv12Buffer::from_vec(data.to_vec())
        };

        drop(data);
        self.unmap();

        let target_time_ns =
            (self.frame_number as u64 * 1_000_000_000) / self.frame_rate.max(1) as u64;

        Ok(Nv12RenderedFrame {
            data: nv12_data,
            width: self.width,
            height: self.height,
            y_stride: self.y_stride,
            frame_number: self.frame_number,
            target_time_ns,
            format: GpuOutputFormat::Nv12,
            #[cfg(target_os = "macos")]
            surface: None,
            #[cfg(target_os = "linux")]
            gpu: None,
        })
    }
}

impl Drop for PendingNv12Readback {
    fn drop(&mut self) {
        self.unmap();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GpuOutputFormat {
    Nv12,
    Rgba,
}

pub struct Nv12RenderedFrame {
    pub data: SharedNv12Buffer,
    pub width: u32,
    pub height: u32,
    pub y_stride: u32,
    pub frame_number: u32,
    pub target_time_ns: u64,
    pub format: GpuOutputFormat,
    /// When set, the frame lives in an IOSurface-backed CVPixelBuffer and
    /// `data` is empty (surface-output mode; macOS export path).
    #[cfg(target_os = "macos")]
    pub surface: Option<Nv12Surface>,
    /// When set, the frame lives in a CUDA-shared GPU buffer and `data` is
    /// empty (Linux GPU render hosts, NVENC input).
    #[cfg(target_os = "linux")]
    pub gpu: Option<Arc<crate::linux_gpu::GpuNv12Output>>,
}

impl Nv12RenderedFrame {
    pub fn clone_metadata_with_data(&self) -> Self {
        Self {
            data: self.data.clone(),
            width: self.width,
            height: self.height,
            y_stride: self.y_stride,
            frame_number: self.frame_number,
            target_time_ns: self.target_time_ns,
            format: self.format,
            #[cfg(target_os = "macos")]
            surface: self.surface.clone(),
            #[cfg(target_os = "linux")]
            gpu: self.gpu.clone(),
        }
    }

    pub fn into_data(self) -> Vec<u8> {
        self.data.into_vec()
    }

    pub fn y_plane(&self) -> &[u8] {
        let y_size = (self.y_stride as usize) * (self.height as usize);
        &self.data[..y_size.min(self.data.len())]
    }

    pub fn uv_plane(&self) -> &[u8] {
        let y_size = (self.y_stride as usize) * (self.height as usize);
        if y_size < self.data.len() {
            &self.data[y_size..]
        } else {
            &[]
        }
    }
}

#[cfg(target_os = "macos")]
pub struct SurfaceFrame {
    pub pixel_buffer: arc::R<cv::PixelBuf>,
    pub width: u32,
    pub height: u32,
    pub frame_number: u32,
    pub target_time_ns: u64,
}

#[cfg(target_os = "macos")]
unsafe impl Send for SurfaceFrame {}

#[cfg(target_os = "macos")]
unsafe impl Sync for SurfaceFrame {}

#[cfg(target_os = "macos")]
pub struct RgbaToBgraSurfaceConverter {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    texture_cache: IOSurfaceTextureCache,
    surface_ring: Vec<BgraSurfaceSlot>,
    next_surface: usize,
    pool: Option<arc::R<cv::PixelBufPool>>,
    allocation_attributes: arc::R<cf::Dictionary>,
    pool_size: (u32, u32),
    /// Bind groups keyed by source-texture identity. The session ping-pongs
    /// between two render targets, so two entries cover the steady state; a
    /// resolution change swaps both entries out within two frames, so no
    /// retired texture is kept alive past that.
    source_bind_groups: Vec<(wgpu::Texture, wgpu::BindGroup)>,
    readiness_first_output: bool,
}

#[cfg(target_os = "macos")]
unsafe impl Send for RgbaToBgraSurfaceConverter {}

#[cfg(target_os = "macos")]
const BGRA_SURFACE_RING_SIZE: usize = 8;

#[cfg(target_os = "macos")]
const BGRA_SURFACE_RING_MAX: usize = 12;

#[cfg(target_os = "macos")]
struct BgraSurfaceSlot {
    surface: arc::R<io::Surf>,
    /// Held so the IOSurface-imported texture's lifetime is explicit rather
    /// than riding on `view`'s internal parent reference.
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

#[cfg(target_os = "macos")]
impl RgbaToBgraSurfaceConverter {
    pub fn new(device: &wgpu::Device) -> Result<Self, RenderingError> {
        let phase = crate::readiness::Phase::start("bgra.converter");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RGBA to BGRA Surface Blit"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "shaders/blit_bgra_surface.wgsl"
            ))),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("RGBA to BGRA Surface Bind Group Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("RGBA to BGRA Surface Pipeline Layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("RGBA to BGRA Surface Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let texture_cache = IOSurfaceTextureCache::new()
            .ok_or_else(|| RenderingError::Surface("Metal device is unavailable".to_string()))?;

        let converter = Self {
            pipeline,
            bind_group_layout,
            texture_cache,
            surface_ring: Vec::new(),
            next_surface: 0,
            pool: None,
            allocation_attributes: surface_allocation_attributes(BGRA_SURFACE_RING_MAX)?,
            pool_size: (0, 0),
            source_bind_groups: Vec::new(),
            readiness_first_output: true,
        };
        phase.finish("returned");
        Ok(converter)
    }

    fn source_bind_group(
        &mut self,
        device: &wgpu::Device,
        source_texture: &wgpu::Texture,
    ) -> wgpu::BindGroup {
        if let Some((_, bind_group)) = self
            .source_bind_groups
            .iter()
            .find(|(texture, _)| texture == source_texture)
        {
            return bind_group.clone();
        }
        let source_view = source_texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RGBA to BGRA Surface Bind Group"),
            layout: &self.bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source_view),
            }],
        });
        if self.source_bind_groups.len() >= 2 {
            self.source_bind_groups.remove(0);
        }
        self.source_bind_groups
            .push((source_texture.clone(), bind_group.clone()));
        bind_group
    }

    fn ensure_pixel_buffer_pool(
        &mut self,
        _device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(), RenderingError> {
        if self.pool_size == (width, height) && self.pool.is_some() {
            return Ok(());
        }

        let minimum_count = cf::Number::from_usize(3);
        let width_number = cf::Number::from_usize(width as usize);
        let height_number = cf::Number::from_usize(height as usize);
        let io_surface_properties = cf::Dictionary::new();
        let pool_keys: [&cf::Type; 1] =
            [cv::pixel_buffer_pool::keys::minimum_buffer_count().as_ref()];
        let pool_values: [&cf::Type; 1] = [minimum_count.as_ref()];
        let pool_attributes = cf::Dictionary::with_keys_values(&pool_keys, &pool_values)
            .ok_or_else(|| {
                RenderingError::Surface("Failed to create pixel buffer pool attributes".to_string())
            })?;
        let pixel_buffer_keys: [&cf::Type; 5] = [
            cv::pixel_buffer::keys::pixel_format().as_ref(),
            cv::pixel_buffer::keys::width().as_ref(),
            cv::pixel_buffer::keys::height().as_ref(),
            cv::pixel_buffer::keys::io_surf_props().as_ref(),
            cv::pixel_buffer::keys::metal_compatibility().as_ref(),
        ];
        let pixel_buffer_values: [&cf::Type; 5] = [
            cv::PixelFormat::_32_BGRA.to_cf_number().as_ref(),
            width_number.as_ref(),
            height_number.as_ref(),
            io_surface_properties.as_ref(),
            cf::Boolean::value_true().as_ref(),
        ];
        let pixel_buffer_attributes =
            cf::Dictionary::with_keys_values(&pixel_buffer_keys, &pixel_buffer_values).ok_or_else(
                || RenderingError::Surface("Failed to create pixel buffer attributes".to_string()),
            )?;
        let pool = cv::PixelBufPool::new(
            Some(pool_attributes.as_ref()),
            Some(pixel_buffer_attributes.as_ref()),
        )
        .map_err(|error| RenderingError::Surface(error.to_string()))?;
        self.surface_ring.clear();
        self.pool = Some(pool);
        self.next_surface = 0;
        self.pool_size = (width, height);
        Ok(())
    }

    fn build_slot(
        &mut self,
        device: &wgpu::Device,
        pixel_buffer: &cv::PixelBuf,
        width: u32,
        height: u32,
    ) -> Result<BgraSurfaceSlot, RenderingError> {
        let metal_usage = mtl::TextureUsage::SHADER_READ | mtl::TextureUsage::RENDER_TARGET;
        let io_surface = pixel_buffer
            .io_surf()
            .ok_or_else(|| RenderingError::Surface("Pixel buffer has no IOSurface".to_string()))?;
        let metal_texture = self
            .texture_cache
            .create_bgra_texture_with_usage(io_surface, width, height, metal_usage)
            .map_err(|error| RenderingError::Surface(error.to_string()))?;
        let texture = import_metal_texture_to_wgpu_with_usage(
            device,
            &metal_texture,
            wgpu::TextureFormat::Bgra8Unorm,
            width,
            height,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
            Some("BGRA IOSurface"),
        )
        .map_err(|error| RenderingError::Surface(error.to_string()))?;
        let view = texture.create_view(&Default::default());
        Ok(BgraSurfaceSlot {
            surface: io_surface.retained(),
            _texture: texture,
            view,
        })
    }

    async fn acquire_slot(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(arc::R<cv::PixelBuf>, usize), RenderingError> {
        if self.pool.is_none() {
            return Err(RenderingError::Surface(
                "BGRA pool is unavailable".to_string(),
            ));
        }
        let pixel_buffer = acquire_surface_buffer(self, |this| {
            this.pool
                .as_ref()
                .expect("pool checked above")
                .pixel_buf_with_aux_attrs(Some(&this.allocation_attributes))
        })
        .await?;
        let surface = pixel_buffer
            .io_surf()
            .ok_or_else(|| RenderingError::Surface("Pixel buffer has no IOSurface".to_string()))?;
        let index = if let Some(index) = self
            .surface_ring
            .iter()
            .position(|slot| std::ptr::eq(slot.surface.as_ref(), surface))
        {
            index
        } else {
            let slot = self.build_slot(device, &pixel_buffer, width, height)?;
            if self.surface_ring.len() < BGRA_SURFACE_RING_SIZE {
                self.surface_ring.push(slot);
                self.surface_ring.len() - 1
            } else {
                let index = self.next_surface;
                self.surface_ring[index] = slot;
                self.next_surface = (index + 1) % BGRA_SURFACE_RING_SIZE;
                index
            }
        };
        Ok((pixel_buffer, index))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source_texture: &wgpu::Texture,
        width: u32,
        height: u32,
        frame_number: u32,
        frame_rate: u32,
    ) -> Result<PendingSurface, RenderingError> {
        self.ensure_pixel_buffer_pool(device, width, height)?;
        let bind_group = self.source_bind_group(device, source_texture);
        let (pixel_buffer, slot_index) = self.acquire_slot(device, width, height).await?;
        let slot = &self.surface_ring[slot_index];
        let dest_view = slot.view.clone();

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("RGBA to BGRA IOSurface Blit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dest_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        Ok(PendingSurface {
            pixel_buffer,
            completed: None,
            width,
            height,
            frame_number,
            frame_rate,
        })
    }
}

#[cfg(target_os = "macos")]
pub struct PendingSurface {
    pixel_buffer: arc::R<cv::PixelBuf>,
    completed: Option<oneshot::Receiver<bool>>,
    width: u32,
    height: u32,
    frame_number: u32,
    frame_rate: u32,
}

#[cfg(target_os = "macos")]
unsafe impl Send for PendingSurface {}

#[cfg(target_os = "macos")]
impl PendingSurface {
    pub fn after_submit(&mut self, queue: &wgpu::Queue) {
        self.completed = metal_completion_signal(queue);
    }

    pub async fn wait(
        self,
        device: &wgpu::Device,
        submission: wgpu::SubmissionIndex,
    ) -> Result<SurfaceFrame, RenderingError> {
        let started = Instant::now();
        let timeout = gpu_buffer_wait_timeout(false);
        if let Some(completed) = self.completed {
            if !wait_for_metal_completion(completed, started, self.frame_number, timeout).await {
                return Err(RenderingError::BufferMapWaitingFailed);
            }
            device.poll(wgpu::PollType::Poll)?;
        } else {
            let already_done = readback_waited(started, self.frame_number) <= timeout
                && matches!(
                    device.poll(wgpu::PollType::Poll),
                    Ok(wgpu::PollStatus::QueueEmpty)
                )
                && readback_waited(started, self.frame_number) <= timeout;
            if !already_done
                && !wait_for_submission(device, &submission, started, self.frame_number, timeout)
                    .await
            {
                return Err(RenderingError::BufferMapWaitingFailed);
            }
        }

        Ok(SurfaceFrame {
            pixel_buffer: self.pixel_buffer,
            width: self.width,
            height: self.height,
            frame_number: self.frame_number,
            target_time_ns: (self.frame_number as u64 * 1_000_000_000)
                / self.frame_rate.max(1) as u64,
        })
    }
}

pub struct PendingReadback {
    gl: GlContextLock,
    readiness_phase: Option<crate::readiness::Phase>,
    rx: oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
    #[cfg(target_os = "macos")]
    metal_completed: Option<oneshot::Receiver<bool>>,
    submission: wgpu::SubmissionIndex,
    mapped: bool,
    buffer: Arc<wgpu::Buffer>,
    padded_bytes_per_row: u32,
    width: u32,
    height: u32,
    frame_number: u32,
    frame_rate: u32,
    export_deadlines: bool,
    recycle_readback_frames: bool,
}

fn active_readback_byte_len(
    padded_bytes_per_row: usize,
    height: usize,
    mapped_bytes: usize,
) -> Option<usize> {
    padded_bytes_per_row
        .checked_mul(height)
        .filter(|&active_bytes| active_bytes > 0 && active_bytes <= mapped_bytes)
}

fn reserve_readback(
    data: &mut Vec<u8>,
    active_bytes: usize,
    frame_number: u32,
) -> Result<(), RenderingError> {
    let allocation_failed = || RenderingError::ReadbackAllocationFailed { frame_number };
    let capacity = active_bytes.checked_add(24).ok_or_else(allocation_failed)?;
    #[cfg(test)]
    let capacity = readback_allocation_failure::capacity(frame_number, capacity);
    data.try_reserve_exact(capacity)
        .map_err(|_| allocation_failed())
}

#[cfg(test)]
pub(crate) mod readback_allocation_failure {
    use std::cell::Cell;

    thread_local! {
        static FRAME: Cell<Option<u32>> = const { Cell::new(None) };
    }

    pub(crate) fn inject(frame_number: u32) {
        FRAME.set(Some(frame_number));
    }

    pub(super) fn capacity(frame_number: u32, capacity: usize) -> usize {
        if FRAME.get() == Some(frame_number) {
            // Fail one reservation without exhausting memory; a retry would succeed.
            FRAME.set(None);
            usize::MAX
        } else {
            capacity
        }
    }
}

impl PendingReadback {
    fn unmap(&mut self) {
        if self.mapped {
            let _guard = self.gl.lock();
            self.mapped = false;
            self.buffer.unmap();
        }
    }

    async fn wait(
        mut self,
        device: &wgpu::Device,
        recycled: &mut RecycledReadbackFrames,
    ) -> Result<RenderedFrame, RenderingError> {
        let start_time = Instant::now();
        let timeout = gpu_buffer_wait_timeout(self.export_deadlines);
        #[cfg(target_os = "macos")]
        let metal_completed = self.metal_completed.take();
        if let Err(error) = wait_for_map(
            device,
            &self.submission,
            &mut self.rx,
            #[cfg(target_os = "macos")]
            metal_completed,
            start_time,
            self.frame_number,
            timeout,
        )
        .await
        {
            if matches!(error, RenderingError::BufferMapWaitingFailed) {
                tracing::error!(
                    frame_number = self.frame_number,
                    elapsed_ms = start_time.elapsed().as_millis() as u64,
                    "GPU buffer mapping timed out or was abandoned"
                );
            }
            return Err(error);
        }

        if let Some(phase) = &self.readiness_phase {
            phase.mark("gpu_map_observed");
        }
        let Some(active_bytes) =
            usize::try_from(self.buffer.size())
                .ok()
                .and_then(|buffer_bytes| {
                    active_readback_byte_len(
                        self.padded_bytes_per_row as usize,
                        self.height as usize,
                        buffer_bytes,
                    )
                })
        else {
            self.unmap();
            return Err(RenderingError::BufferMapWaitingFailed);
        };
        let mut data_vec = if self.export_deadlines {
            recycled.take().unwrap_or_default()
        } else {
            Vec::new()
        };
        reserve_readback(&mut data_vec, active_bytes, self.frame_number)?;
        let buffer_slice = self.buffer.slice(..active_bytes as u64);
        let data = buffer_slice.get_mapped_range();
        data_vec.extend_from_slice(&data);

        drop(data);
        self.unmap();

        let target_time_ns =
            (self.frame_number as u64 * 1_000_000_000) / self.frame_rate.max(1) as u64;

        if let Some(phase) = self.readiness_phase.take() {
            phase.finish("frame_ready");
        }
        let data = Arc::new(data_vec);
        if self.export_deadlines && self.recycle_readback_frames {
            recycled.keep(&data);
        }
        Ok(RenderedFrame {
            data,
            padded_bytes_per_row: self.padded_bytes_per_row,
            width: self.width,
            height: self.height,
            frame_number: self.frame_number,
            target_time_ns,
        })
    }
}

impl Drop for PendingReadback {
    fn drop(&mut self) {
        self.unmap();
    }
}

const MAX_RECYCLED_READBACK_FRAMES: usize = 8;

/// Export readbacks are handed downstream as `Arc<Vec<u8>>`; keeping a clone
/// lets the next readback reuse a frame once every consumer has dropped it.
#[derive(Default)]
struct RecycledReadbackFrames(Vec<Arc<Vec<u8>>>);

impl RecycledReadbackFrames {
    fn take(&mut self) -> Option<Vec<u8>> {
        let index = self
            .0
            .iter()
            .position(|data| Arc::strong_count(data) == 1)?;
        let mut data = Arc::try_unwrap(self.0.swap_remove(index)).ok()?;
        data.clear();
        Some(data)
    }

    fn keep(&mut self, data: &Arc<Vec<u8>>) {
        if self.0.len() < MAX_RECYCLED_READBACK_FRAMES {
            self.0.push(Arc::clone(data));
        }
    }
}

pub struct PipelinedGpuReadback {
    gl: GlContextLock,
    buffers: Vec<Arc<wgpu::Buffer>>,
    recycled_frames: RecycledReadbackFrames,
    buffer_size: u64,
    current_index: usize,
    max_in_flight: usize,
    pending: VecDeque<PendingReadback>,
    readiness_first_output: bool,
    export_deadlines: bool,
    recycle_readback_frames: bool,
}

impl PipelinedGpuReadback {
    fn allocate_buffers(device: &wgpu::Device, size: u64, count: usize) -> Vec<Arc<wgpu::Buffer>> {
        (0..count)
            .map(|_| {
                Arc::new(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Pipelined Readback Buffer"),
                    size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }))
            })
            .collect()
    }

    pub fn new_with_depth(device: &wgpu::Device, initial_size: u64, max_in_flight: usize) -> Self {
        let gl = GlContextLock::for_device(device);
        let _guard = gl.lock();
        let max_in_flight = max_in_flight.max(1);
        let buffers = Self::allocate_buffers(device, initial_size, max_in_flight + 1);

        Self {
            gl,
            buffers,
            recycled_frames: RecycledReadbackFrames::default(),
            buffer_size: initial_size,
            current_index: 0,
            max_in_flight,
            pending: VecDeque::with_capacity(max_in_flight + 1),
            readiness_first_output: true,
            export_deadlines: false,
            recycle_readback_frames: true,
        }
    }

    pub fn set_max_in_flight(&mut self, device: &wgpu::Device, max_in_flight: usize) {
        let max_in_flight = max_in_flight.max(1);
        self.max_in_flight = max_in_flight;
        let required = max_in_flight + 1;
        if self.buffers.len() < required {
            let _guard = self.gl.lock();
            self.buffers = Self::allocate_buffers(device, self.buffer_size, required);
            self.current_index = 0;
        }
    }

    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn ensure_size(&mut self, device: &wgpu::Device, required_size: u64) {
        if self.buffer_size < required_size {
            let _guard = self.gl.lock();
            self.ensure_size_locked(device, required_size);
        }
    }

    fn ensure_size_locked(&mut self, device: &wgpu::Device, required_size: u64) {
        if self.buffer_size < required_size {
            tracing::info!(
                old_size = self.buffer_size,
                new_size = required_size,
                "Resizing GPU readback buffers"
            );
            self.buffers = Self::allocate_buffers(device, required_size, self.max_in_flight + 1);
            self.buffer_size = required_size;
            self.current_index = 0;
        }
    }

    fn next_buffer(&mut self) -> Arc<wgpu::Buffer> {
        let buffer = self.buffers[self.current_index].clone();
        self.current_index = (self.current_index + 1) % self.buffers.len();
        buffer
    }

    pub fn submit_readback(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        uniforms: &ProjectUniforms,
        mut render_encoder: wgpu::CommandEncoder,
    ) -> Result<(), RenderingError> {
        let guard = self.gl.lock();
        let phase = std::mem::take(&mut self.readiness_first_output)
            .then(|| crate::readiness::Phase::start("rgba.first_output"));
        let padded_bytes_per_row = padded_bytes_per_row(uniforms.output_size);
        let output_buffer_size =
            u64::from(padded_bytes_per_row) * u64::from(uniforms.output_size.1);

        self.ensure_size_locked(device, output_buffer_size);
        let buffer = self.next_buffer();

        let output_texture_size = wgpu::Extent3d {
            width: uniforms.output_size.0,
            height: uniforms.output_size.1,
            depth_or_array_layers: 1,
        };

        render_encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(uniforms.output_size.1),
                },
            },
            output_texture_size,
        );

        if let Some(phase) = &phase {
            phase.mark("submit_start");
        }
        let submission = queue.submit(std::iter::once(render_encoder.finish()));
        if let Some(phase) = &phase {
            phase.mark("submit_returned");
        }

        let (tx, rx) = oneshot::channel();
        buffer
            .slice(..output_buffer_size)
            .map_async(wgpu::MapMode::Read, move |result| {
                if let Err(e) = tx.send(result) {
                    tracing::error!("Failed to send map_async result: {:?}", e);
                }
            });
        #[cfg(target_os = "macos")]
        let metal_completed = metal_completion_signal(queue);

        drop(guard);
        self.pending.push_back(PendingReadback {
            gl: self.gl,
            readiness_phase: phase,
            mapped: true,
            rx,
            #[cfg(target_os = "macos")]
            metal_completed,
            submission,
            buffer,
            padded_bytes_per_row,
            width: uniforms.output_size.0,
            height: uniforms.output_size.1,
            frame_number: uniforms.frame_number,
            frame_rate: uniforms.frame_rate,
            export_deadlines: self.export_deadlines,
            recycle_readback_frames: self.recycle_readback_frames,
        });

        Ok(())
    }

    pub fn take_pending(&mut self) -> Option<PendingReadback> {
        self.pending.pop_front()
    }
}

pub struct RenderSession {
    pub(super) gl: GlContextLock,
    pub textures: (wgpu::Texture, wgpu::Texture),
    texture_views: (wgpu::TextureView, wgpu::TextureView),
    pub current_is_left: bool,
    pipelined_readback: Option<PipelinedGpuReadback>,
    texture_width: u32,
    texture_height: u32,
    max_in_flight: usize,
    export_deadlines: bool,
    recycle_readback_frames: bool,
}

/// The blurred-background cache copies its result into the current session
/// texture.
fn session_texture_usage() -> wgpu::TextureUsages {
    wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST
}

impl RenderSession {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let phase = crate::readiness::Phase::start("frame.session");
        let gl = GlContextLock::for_device(device);
        let _guard = gl.lock();
        let make_texture = || {
            device.create_texture(&wgpu::TextureDescriptor {
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: session_texture_usage(),
                label: Some("Intermediate Texture"),
                view_formats: &[],
            })
        };

        let textures = (make_texture(), make_texture());

        let session = Self {
            gl,
            current_is_left: true,
            texture_views: (
                textures.0.create_view(&Default::default()),
                textures.1.create_view(&Default::default()),
            ),
            textures,
            pipelined_readback: None,
            texture_width: width,
            texture_height: height,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            export_deadlines: false,
            recycle_readback_frames: true,
        };
        phase.finish("returned");
        session
    }

    pub fn with_max_in_flight(mut self, max_in_flight: usize) -> Self {
        self.max_in_flight = max_in_flight.max(1);
        self
    }

    pub fn set_max_in_flight(&mut self, max_in_flight: usize) {
        self.max_in_flight = max_in_flight.max(1);
    }

    pub fn has_pending_readback(&self) -> bool {
        self.pipelined_readback
            .as_ref()
            .is_some_and(|readback| readback.pending_len() > 0)
    }

    /// See `FrameRenderer::use_export_deadlines`.
    pub fn with_export_deadlines(mut self, export_deadlines: bool) -> Self {
        self.export_deadlines = export_deadlines;
        self
    }

    pub fn with_recycle_readback_frames(mut self, recycle_readback_frames: bool) -> Self {
        self.recycle_readback_frames = recycle_readback_frames;
        self
    }

    pub fn update_texture_size(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.texture_width == width && self.texture_height == height {
            return;
        }

        let _guard = self.gl.lock();
        tracing::info!(
            old_width = self.texture_width,
            old_height = self.texture_height,
            new_width = width,
            new_height = height,
            "Resizing render session textures"
        );

        let make_texture = || {
            device.create_texture(&wgpu::TextureDescriptor {
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: session_texture_usage(),
                label: Some("Intermediate Texture"),
                view_formats: &[],
            })
        };

        self.textures = (make_texture(), make_texture());
        self.texture_views = (
            self.textures.0.create_view(&Default::default()),
            self.textures.1.create_view(&Default::default()),
        );
        self.texture_width = width;
        self.texture_height = height;
    }

    pub fn current_texture(&self) -> &wgpu::Texture {
        if self.current_is_left {
            &self.textures.0
        } else {
            &self.textures.1
        }
    }

    pub fn current_texture_view(&self) -> &wgpu::TextureView {
        if self.current_is_left {
            &self.texture_views.0
        } else {
            &self.texture_views.1
        }
    }

    pub fn other_texture_view(&self) -> &wgpu::TextureView {
        if self.current_is_left {
            &self.texture_views.1
        } else {
            &self.texture_views.0
        }
    }

    pub fn swap_textures(&mut self) {
        self.current_is_left = !self.current_is_left;
    }
}

// pub struct FramePipelineState<'a> {
//     pub constants: &'a RenderVideoConstants,
//     pub uniforms: &'a ProjectUniforms,
//     pub texture: &'a wgpu::Texture,
//     pub texture_view: wgpu::TextureView,
// }

// impl<'a> FramePipelineState<'a> {
//     pub fn new(
//         constants: &'a RenderVideoConstants,
//         uniforms: &'a ProjectUniforms,
//         texture: &'a wgpu::Texture,
//     ) -> Self {
//         let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());

//         Self {
//             constants,
//             uniforms,
//             texture,
//             texture_view,
//         }
//     }
// }

// pub struct FramePipelineEncoder {
//     pub encoder: wgpu::CommandEncoder,
// }

#[derive(Clone)]
pub struct RenderedFrame {
    pub data: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub padded_bytes_per_row: u32,
    pub frame_number: u32,
    pub target_time_ns: u64,
}

// impl FramePipelineEncoder {
//     pub fn new(state: &FramePipelineState) -> Self {
//         Self {
//             encoder: state.constants.device.create_command_encoder(
//                 &(wgpu::CommandEncoderDescriptor {
//                     label: Some("Render Encoder"),
//                 }),
//             ),
//         }
//     }
// }

pub fn padded_bytes_per_row(output_size: (u32, u32)) -> u32 {
    // Calculate the aligned bytes per row
    let align = COPY_BYTES_PER_ROW_ALIGNMENT;
    let unpadded_bytes_per_row = output_size.0 * 4;
    let padding = (align - (unpadded_bytes_per_row % align)) % align;
    let padded_bytes_per_row = unpadded_bytes_per_row + padding;

    // Ensure the padded_bytes_per_row is a multiple of 4 (32 bits)
    (padded_bytes_per_row + 3) & !3
}

async fn drain_submitted_work(device: &wgpu::Device, queue: &wgpu::Queue) {
    let finished = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&finished);
    queue.on_submitted_work_done(move || {
        flag.store(true, Ordering::Release);
    });
    let start = Instant::now();
    let timeout = gpu_buffer_wait_timeout(false);
    let gl = GlContextLock::for_device(device);
    while !finished.load(Ordering::Acquire) && start.elapsed() <= timeout {
        {
            let guard = gl.try_lock();
            if (!gl.is_gl() || guard.is_some()) && device.poll(wgpu::PollType::Poll).is_err() {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

pub async fn finish_encoder(
    session: &mut RenderSession,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    uniforms: &ProjectUniforms,
    encoder: wgpu::CommandEncoder,
) -> Result<Option<RenderedFrame>, RenderingError> {
    finish_encoder_timed(session, device, queue, uniforms, encoder)
        .await
        .map(|(frame, _)| frame)
}

pub async fn finish_encoder_timed(
    session: &mut RenderSession,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    uniforms: &ProjectUniforms,
    encoder: wgpu::CommandEncoder,
) -> Result<(Option<RenderedFrame>, FinishEncoderTimings), RenderingError> {
    let mut timings = FinishEncoderTimings::default();
    let initial_buffer_size =
        u64::from(padded_bytes_per_row(uniforms.output_size)) * u64::from(uniforms.output_size.1);
    let max_in_flight = session.max_in_flight;
    let export_deadlines = session.export_deadlines;
    let recycle_readback_frames = session.recycle_readback_frames;
    let readback = session.pipelined_readback.get_or_insert_with(|| {
        PipelinedGpuReadback::new_with_depth(device, initial_buffer_size, max_in_flight)
    });
    readback.set_max_in_flight(device, max_in_flight);
    readback.export_deadlines = export_deadlines;
    readback.recycle_readback_frames = recycle_readback_frames;

    let previous = if readback.pending_len() >= readback.max_in_flight() {
        readback.take_pending()
    } else {
        None
    };

    let resize_start = Instant::now();
    readback.ensure_size(device, initial_buffer_size);
    timings.resize_duration = resize_start.elapsed();

    let texture = if session.current_is_left {
        &session.textures.0
    } else {
        &session.textures.1
    };

    let submit_start = Instant::now();
    readback.submit_readback(device, queue, texture, uniforms, encoder)?;
    timings.submit_readback_duration = submit_start.elapsed();

    let wait_start = Instant::now();
    let previous_frame = if let Some(prev) = previous {
        match prev.wait(device, &mut readback.recycled_frames).await {
            Ok(frame) => Some(frame),
            Err(error) => {
                drain_submitted_work(device, queue).await;
                return Err(error);
            }
        }
    } else {
        None
    };
    timings.wait_previous_duration = wait_start.elapsed();

    Ok((previous_frame, timings))
}

pub async fn finish_encoder_nv12_pooled(
    session: &mut RenderSession,
    nv12_converter: &mut RgbaToNv12Converter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    uniforms: &ProjectUniforms,
    mut encoder: wgpu::CommandEncoder,
    buffer_pool: Option<&mut NV12BufferPool>,
) -> Result<Option<Nv12RenderedFrame>, RenderingError> {
    let width = uniforms.output_size.0;
    let height = uniforms.output_size.1;

    let previous = if nv12_converter.pending_len() >= nv12_converter.max_in_flight() {
        nv12_converter.take_pending()
    } else {
        None
    };

    let texture = if session.current_is_left {
        &session.textures.0
    } else {
        &session.textures.1
    };

    let submitted = nv12_converter
        .submit_conversion(
            device,
            queue,
            &mut encoder,
            texture,
            width,
            height,
            uniforms.frame_number,
            uniforms.frame_rate,
        )
        .await?;

    if !submitted && previous.is_none() && nv12_converter.pending_len() == 0 {
        let rgba_frame = finish_encoder(session, device, queue, uniforms, encoder).await?;
        return Ok(rgba_frame.map(|f| Nv12RenderedFrame {
            data: SharedNv12Buffer::from_arc_vec(f.data),
            width: f.width,
            height: f.height,
            y_stride: f.padded_bytes_per_row,
            frame_number: f.frame_number,
            target_time_ns: f.target_time_ns,
            format: GpuOutputFormat::Rgba,
            #[cfg(target_os = "macos")]
            surface: None,
            #[cfg(target_os = "linux")]
            gpu: None,
        }));
    }

    let submission = queue.submit(std::iter::once(encoder.finish()));
    if submitted {
        nv12_converter.after_submit(queue, &submission);
    }

    if let Some(prev) = previous {
        match prev.wait_with_pool(device, buffer_pool).await {
            Ok(frame) => Ok(Some(frame)),
            Err(error) => {
                drain_submitted_work(device, queue).await;
                Err(error)
            }
        }
    } else {
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
pub async fn finish_encoder_bgra_surface(
    session: &mut RenderSession,
    converter: &mut RgbaToBgraSurfaceConverter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    uniforms: &ProjectUniforms,
    mut encoder: wgpu::CommandEncoder,
) -> Result<SurfaceFrame, RenderingError> {
    let phase = std::mem::take(&mut converter.readiness_first_output)
        .then(|| crate::readiness::Phase::start("bgra.first_output"));
    let texture = if session.current_is_left {
        &session.textures.0
    } else {
        &session.textures.1
    };
    let mut pending = converter
        .encode(
            device,
            &mut encoder,
            texture,
            uniforms.output_size.0,
            uniforms.output_size.1,
            uniforms.frame_number,
            uniforms.frame_rate,
        )
        .await?;
    if let Some(phase) = &phase {
        phase.mark("submit_start");
    }
    let submission = queue.submit(std::iter::once(encoder.finish()));
    pending.after_submit(queue);
    if let Some(phase) = &phase {
        phase.mark("submit_returned");
    }
    let result = pending.wait(device, submission).await;
    if let Some(phase) = phase {
        phase.finish(if result.is_ok() {
            "frame_ready"
        } else {
            "error"
        });
    }
    result
}

pub async fn flush_pending_readback(
    session: &mut RenderSession,
    device: &wgpu::Device,
) -> Option<Result<RenderedFrame, RenderingError>> {
    let readback = session.pipelined_readback.as_mut()?;
    if let Some(pending) = readback.take_pending() {
        Some(pending.wait(device, &mut readback.recycled_frames).await)
    } else {
        None
    }
}

#[cfg(test)]
pub(super) mod readback_output_tests {
    use super::*;

    #[tokio::test]
    async fn gl_map_yields_while_another_renderer_owns_the_context() {
        use std::time::Duration;

        static CONTEXT: Mutex<()> = Mutex::new(());
        let gl = GlContextLock::for_test(&CONTEXT);
        let (held, locked) = oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let renderer = std::thread::spawn(move || {
            let _guard = gl.lock();
            held.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(2))
        });
        locked.await.unwrap();
        let (tx, mut rx) = oneshot::channel();
        let mut wait = std::pin::pin!(poll_gl_map(
            gl,
            &mut rx,
            Instant::now(),
            39,
            Duration::from_secs(5),
            || panic!("a busy context must defer the poll"),
        ));
        assert!(futures::poll!(&mut wait).is_pending());
        tx.send(Ok(())).unwrap();
        assert!(matches!(wait.await, Some(Ok(()))));
        release.send(()).unwrap();
        renderer.join().unwrap().unwrap();
    }

    #[tokio::test]
    async fn stalled_gl_map_releases_the_context_and_rejects_late_success() {
        static CONTEXT: Mutex<()> = Mutex::new(());
        let gl = GlContextLock::for_test(&CONTEXT);
        let (tx, mut rx) = oneshot::channel();
        let timeout = std::time::Duration::from_secs(5);
        let mut wait = std::pin::pin!(poll_gl_map(
            gl,
            &mut rx,
            Instant::now(),
            37,
            timeout,
            || {
                assert!(matches!(
                    CONTEXT.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                Ok(wgpu::PollStatus::QueueEmpty)
            }
        ));
        assert!(futures::poll!(&mut wait).is_pending());
        assert!(CONTEXT.try_lock().is_ok());
        readback_delay::inject(37, timeout);
        tx.send(Ok(())).unwrap();
        assert!(wait.await.is_none());
        assert!(CONTEXT.try_lock().is_ok());
    }

    #[tokio::test]
    async fn gl_map_finishes_on_its_callback_while_the_queue_is_busy() {
        static CONTEXT: Mutex<()> = Mutex::new(());
        let (tx, mut rx) = oneshot::channel();
        let mut tx = Some(tx);
        let mut polls = 0;
        let result = poll_gl_map(
            GlContextLock::for_test(&CONTEXT),
            &mut rx,
            Instant::now(),
            38,
            std::time::Duration::from_secs(5),
            || {
                polls += 1;
                if polls == 2 {
                    tx.take().unwrap().send(Ok(())).unwrap();
                }
                Ok(wgpu::PollStatus::Poll)
            },
        )
        .await;
        assert!(matches!(result, Some(Ok(()))));
        assert_eq!(polls, 2);
    }

    #[tokio::test]
    async fn map_callback_run_by_another_thread_after_the_wait_still_counts() {
        let timeout = std::time::Duration::from_secs(5);
        let (tx, mut rx) = oneshot::channel();
        let late = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            tx.send(Ok(())).expect("map receiver");
        });
        assert!(matches!(
            mapped_result(&mut rx, Instant::now(), 0, timeout).await,
            Some(Ok(()))
        ));
        late.join().unwrap();

        let (tx, mut rx) = oneshot::channel::<Result<(), wgpu::BufferAsyncError>>();
        drop(tx);
        assert!(
            mapped_result(&mut rx, Instant::now(), 0, timeout)
                .await
                .is_none()
        );

        let (_tx, mut rx) = oneshot::channel::<Result<(), wgpu::BufferAsyncError>>();
        assert!(
            mapped_result(
                &mut rx,
                Instant::now(),
                0,
                std::time::Duration::from_millis(20)
            )
            .await
            .is_none()
        );
    }

    #[test]
    fn readback_allocation_reserves_frame_and_metadata_without_changing_length() {
        let mut data = Vec::new();
        reserve_readback(&mut data, 8_294_400, 7).expect("readback allocation");
        assert!(data.is_empty());
        assert!(data.capacity() >= 8_294_424);
    }

    #[test]
    fn readback_allocation_overflow_is_terminal() {
        for active_bytes in [usize::MAX, usize::MAX - 24] {
            assert!(matches!(
                reserve_readback(&mut Vec::new(), active_bytes, 7),
                Err(RenderingError::ReadbackAllocationFailed { frame_number: 7 })
            ));
        }
    }

    #[tokio::test]
    async fn readback_allocation_failure_unmaps_the_buffer() {
        let instance = crate::create_wgpu_instance_sync();
        let Ok(adapter) = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
        else {
            eprintln!("No graphics adapter available for readback cleanup test");
            return;
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("graphics device");
        let buffer = Arc::new(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback allocation cleanup"),
            size: 256,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        for fail in [true, false] {
            let submission = queue.submit([]);
            let (tx, rx) = oneshot::channel();
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    tx.send(result).expect("map receiver");
                });
            let pending = PendingReadback {
                gl: GlContextLock::for_device(&device),
                readiness_phase: None,
                rx,
                #[cfg(target_os = "macos")]
                metal_completed: None,
                submission,
                mapped: true,
                buffer: buffer.clone(),
                padded_bytes_per_row: 256,
                width: 64,
                height: 1,
                frame_number: 7,
                frame_rate: 30,
                export_deadlines: false,
                recycle_readback_frames: true,
            };
            if fail {
                readback_allocation_failure::inject(7);
                assert!(matches!(
                    pending.wait(&device, &mut Default::default()).await,
                    Err(RenderingError::ReadbackAllocationFailed { frame_number: 7 })
                ));
            } else {
                let frame = pending
                    .wait(&device, &mut Default::default())
                    .await
                    .expect("remapped readback");
                assert_eq!(frame.data.as_slice(), &[0; 256]);
                assert!(frame.data.capacity() >= 280);
            }
        }
    }

    #[test]
    fn oversized_readback_buffers_only_include_active_rows() {
        assert_eq!(
            active_readback_byte_len(2_048, 270, 3_594_240),
            Some(552_960)
        );
    }

    #[test]
    fn exact_readback_buffers_include_every_row() {
        assert_eq!(
            active_readback_byte_len(5_120, 702, 3_594_240),
            Some(3_594_240)
        );
    }

    #[test]
    fn undersized_readback_buffers_are_rejected() {
        assert_eq!(active_readback_byte_len(2_048, 270, 552_959), None);
    }

    #[test]
    fn overflowing_readback_dimensions_are_rejected() {
        assert_eq!(active_readback_byte_len(usize::MAX, 2, usize::MAX), None);
    }

    #[test]
    fn pooled_readback_buffers_preserve_grow_shrink_grow_frame_lengths() {
        let buffer_bytes = 3_594_240;
        let frame_lengths = [(5_120, 702), (2_048, 270), (5_120, 702)]
            .into_iter()
            .map(|(stride, height)| active_readback_byte_len(stride, height, buffer_bytes))
            .collect::<Vec<_>>();

        assert_eq!(
            frame_lengths,
            vec![Some(3_594_240), Some(552_960), Some(3_594_240)]
        );
    }

    #[test]
    fn empty_readback_dimensions_do_not_access_the_buffer() {
        assert_eq!(active_readback_byte_len(2_048, 0, 3_594_240), None);
        assert_eq!(active_readback_byte_len(0, 270, 3_594_240), None);
    }

    async fn test_gpu_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .ok()?;
        let required_features =
            adapter.features() & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            })
            .await
            .ok()
    }

    fn pattern_rgba_bytes(width: u32, height: u32, frame_number: u32) -> Vec<u8> {
        let mut data = vec![0u8; (width * height * 4) as usize];
        for row in 0..height as usize {
            for col in 0..width as usize {
                let i = (row * width as usize + col) * 4;
                data[i] = ((col * 7 + row * 3 + frame_number as usize * 19) % 256) as u8;
                data[i + 1] = ((row * 11 + col * 5 + frame_number as usize * 31) % 256) as u8;
                data[i + 2] = ((col * 13 + row * 17 + frame_number as usize * 43) % 256) as u8;
                data[i + 3] = 255;
            }
        }
        data
    }

    fn write_rgba_to_texture(
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        frame_number: u32,
    ) {
        let data = pattern_rgba_bytes(width, height, frame_number);
        queue.write_texture(
            texture.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    #[tokio::test]
    async fn work_done_event_wake_completes_immediately_and_respects_timeout() {
        let Some((device, queue)) = test_gpu_device().await else {
            eprintln!("No graphics adapter available for work_done test");
            return;
        };
        let timeout = std::time::Duration::from_secs(5);

        let submission = queue.submit([]);
        let (tx, mut rx) = oneshot::channel();
        tx.send(()).unwrap();
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let fut = wait_for_work_done(&device, &submission, &mut rx, Instant::now(), 101, timeout);
        let mut fut = std::pin::pin!(fut);
        assert!(
            matches!(
                std::future::Future::poll(fut.as_mut(), &mut cx),
                std::task::Poll::Ready(Ok(()))
            ),
            "pre-signaled oneshot must resolve synchronously on first poll"
        );

        let encoder = device.create_command_encoder(&Default::default());
        let submission = queue.submit([encoder.finish()]);
        let (tx, mut rx) = oneshot::channel();
        queue.on_submitted_work_done(move || {
            let _ = tx.send(());
        });
        wait_for_work_done(&device, &submission, &mut rx, Instant::now(), 102, timeout)
            .await
            .expect("on_submitted_work_done completes via event wake");

        let (tx, mut rx) = oneshot::channel();
        tx.send(()).unwrap();
        readback_delay::inject(103, timeout + std::time::Duration::from_millis(1));
        assert!(matches!(
            wait_for_work_done(&device, &submission, &mut rx, Instant::now(), 103, timeout).await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));

        let (tx, mut rx) = oneshot::channel::<()>();
        drop(tx);
        assert!(matches!(
            wait_for_work_done(&device, &submission, &mut rx, Instant::now(), 104, timeout).await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));

        let (_tx, mut rx) = oneshot::channel::<()>();
        assert!(matches!(
            wait_for_work_done(
                &device,
                &submission,
                &mut rx,
                Instant::now(),
                105,
                std::time::Duration::from_millis(15),
            )
            .await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));
    }

    #[tokio::test]
    async fn wait_for_map_fast_path_respects_timeout_and_preserves_errors() {
        let Some((device, queue)) = test_gpu_device().await else {
            eprintln!("No graphics adapter available for wait_for_map fast-path test");
            return;
        };
        let timeout = std::time::Duration::from_secs(5);
        let submission = queue.submit([]);

        let (tx, mut rx) = oneshot::channel();
        tx.send(Ok(())).unwrap();
        wait_for_map(
            &device,
            &submission,
            &mut rx,
            #[cfg(target_os = "macos")]
            None,
            Instant::now(),
            110,
            timeout,
        )
        .await
        .expect("ready map succeeds on fast path");

        let (tx, mut rx) = oneshot::channel();
        tx.send(Ok(())).unwrap();
        readback_delay::inject(111, timeout + std::time::Duration::from_millis(1));
        assert!(matches!(
            wait_for_map(
                &device,
                &submission,
                &mut rx,
                #[cfg(target_os = "macos")]
                None,
                Instant::now(),
                111,
                timeout,
            )
            .await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));

        let (tx, mut rx) = oneshot::channel();
        tx.send(Err(wgpu::BufferAsyncError)).unwrap();
        readback_delay::inject(112, timeout + std::time::Duration::from_millis(1));
        assert!(matches!(
            wait_for_map_non_gl(
                &device,
                &submission,
                &mut rx,
                #[cfg(target_os = "macos")]
                None,
                Instant::now(),
                112,
                timeout,
            )
            .await,
            Some(Err(wgpu::BufferAsyncError))
        ));

        let (tx, mut rx) = oneshot::channel::<Result<(), wgpu::BufferAsyncError>>();
        drop(tx);
        assert!(matches!(
            wait_for_map(
                &device,
                &submission,
                &mut rx,
                #[cfg(target_os = "macos")]
                None,
                Instant::now(),
                113,
                timeout,
            )
            .await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));
    }

    pub(crate) fn assert_rgba_active_pixels_eq(
        expected: &RenderedFrame,
        actual: &RenderedFrame,
        ctx: &str,
    ) {
        assert_eq!(actual.frame_number, expected.frame_number, "{ctx}");
        assert_eq!(actual.target_time_ns, expected.target_time_ns, "{ctx}");
        assert_eq!(
            (actual.width, actual.height),
            (expected.width, expected.height),
            "{ctx}"
        );
        assert_eq!(
            actual.padded_bytes_per_row, expected.padded_bytes_per_row,
            "{ctx}"
        );
        // WebGPU copy_texture_to_buffer leaves per-row alignment padding
        // unwritten; DX12 sub-allocation reuse retains prior buffer bytes there.
        let row_bytes = (expected.width * 4) as usize;
        let stride = expected.padded_bytes_per_row as usize;
        for row in 0..expected.height as usize {
            let start = row * stride;
            assert_eq!(
                &actual.data[start..start + row_bytes],
                &expected.data[start..start + row_bytes],
                "{ctx} row={row}"
            );
        }
    }

    #[tokio::test]
    async fn pipelined_rgba_readback_preserves_fifo_order_and_bit_exact_parity_across_depths() {
        let Some((device, queue)) = test_gpu_device().await else {
            eprintln!("No graphics adapter available for RGBA ring parity test");
            return;
        };
        let (width, height) = (132u32, 74u32);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rgba parity src"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        async fn run_rgba_sequence(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            texture: &wgpu::Texture,
            (width, height): (u32, u32),
            count: u32,
            depth: usize,
        ) -> Vec<RenderedFrame> {
            let padded = padded_bytes_per_row((width, height));
            let buf_size = u64::from(padded) * u64::from(height);
            let mut readback = PipelinedGpuReadback::new_with_depth(device, buf_size, depth);
            let mut out = Vec::new();
            for frame_number in 0..count {
                let prev = if readback.pending_len() >= readback.max_in_flight() {
                    readback.take_pending()
                } else {
                    None
                };
                write_rgba_to_texture(queue, texture, width, height, frame_number);
                let mut encoder = device.create_command_encoder(&Default::default());
                let buffer = readback.next_buffer();
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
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
                let submission = queue.submit([encoder.finish()]);
                let (tx, rx) = oneshot::channel();
                buffer
                    .slice(..buf_size)
                    .map_async(wgpu::MapMode::Read, move |res| {
                        let _ = tx.send(res);
                    });
                #[cfg(target_os = "macos")]
                let metal_completed = metal_completion_signal(queue);
                readback.pending.push_back(PendingReadback {
                    gl: readback.gl,
                    readiness_phase: None,
                    rx,
                    #[cfg(target_os = "macos")]
                    metal_completed,
                    submission,
                    mapped: true,
                    buffer,
                    padded_bytes_per_row: padded,
                    width,
                    height,
                    frame_number,
                    frame_rate: 60,
                    export_deadlines: true,
                    recycle_readback_frames: true,
                });
                if let Some(pending) = prev {
                    out.push(
                        pending
                            .wait(device, &mut readback.recycled_frames)
                            .await
                            .unwrap(),
                    );
                }
            }
            while let Some(pending) = readback.take_pending() {
                out.push(
                    pending
                        .wait(device, &mut readback.recycled_frames)
                        .await
                        .unwrap(),
                );
            }
            out
        }

        for count in [1u32, 2, 3, 4, 5, 30] {
            let baseline =
                run_rgba_sequence(&device, &queue, &texture, (width, height), count, 1).await;
            assert_eq!(
                baseline
                    .iter()
                    .map(|frame| frame.frame_number)
                    .collect::<Vec<_>>(),
                (0..count).collect::<Vec<_>>()
            );
            for depth in [2usize, 3] {
                let candidate =
                    run_rgba_sequence(&device, &queue, &texture, (width, height), count, depth)
                        .await;
                assert_eq!(candidate.len(), baseline.len());
                for (expected, actual) in baseline.iter().zip(&candidate) {
                    assert_rgba_active_pixels_eq(
                        expected,
                        actual,
                        &format!(
                            "RGBA mismatch count={count} depth={depth} frame={}",
                            expected.frame_number
                        ),
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn pipelined_rgba_readback_handles_mid_stream_resolution_resize() {
        let Some((device, queue)) = test_gpu_device().await else {
            eprintln!("No graphics adapter available for RGBA resize test");
            return;
        };
        let sizes = [
            (64u32, 32u32),
            (128, 64),
            (32, 16),
            (160, 90),
            (96, 48),
            (192, 108),
        ];

        async fn run_resized(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            sizes: &[(u32, u32)],
            depth: usize,
        ) -> Vec<RenderedFrame> {
            let mut readback = PipelinedGpuReadback::new_with_depth(
                device,
                u64::from(padded_bytes_per_row(sizes[0])) * u64::from(sizes[0].1),
                depth,
            );
            let mut out = Vec::new();
            for (index, &(width, height)) in sizes.iter().enumerate() {
                let frame_number = index as u32;
                let prev = if readback.pending_len() >= readback.max_in_flight() {
                    readback.take_pending()
                } else {
                    None
                };
                let padded = padded_bytes_per_row((width, height));
                let buf_size = u64::from(padded) * u64::from(height);
                readback.ensure_size(device, buf_size);
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("rgba resize src"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                write_rgba_to_texture(queue, &texture, width, height, frame_number);
                let mut encoder = device.create_command_encoder(&Default::default());
                let buffer = readback.next_buffer();
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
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
                let submission = queue.submit([encoder.finish()]);
                let (tx, rx) = oneshot::channel();
                buffer
                    .slice(..buf_size)
                    .map_async(wgpu::MapMode::Read, move |res| {
                        let _ = tx.send(res);
                    });
                #[cfg(target_os = "macos")]
                let metal_completed = metal_completion_signal(queue);
                readback.pending.push_back(PendingReadback {
                    gl: readback.gl,
                    readiness_phase: None,
                    rx,
                    #[cfg(target_os = "macos")]
                    metal_completed,
                    submission,
                    mapped: true,
                    buffer,
                    padded_bytes_per_row: padded,
                    width,
                    height,
                    frame_number,
                    frame_rate: 60,
                    export_deadlines: true,
                    recycle_readback_frames: true,
                });
                if let Some(pending) = prev {
                    out.push(
                        pending
                            .wait(device, &mut readback.recycled_frames)
                            .await
                            .unwrap(),
                    );
                }
            }
            while let Some(pending) = readback.take_pending() {
                out.push(
                    pending
                        .wait(device, &mut readback.recycled_frames)
                        .await
                        .unwrap(),
                );
            }
            out
        }

        let baseline = run_resized(&device, &queue, &sizes, 1).await;
        for depth in [2usize, 3] {
            let candidate = run_resized(&device, &queue, &sizes, depth).await;
            assert_eq!(candidate.len(), baseline.len());
            for (expected, actual) in baseline.iter().zip(&candidate) {
                assert_rgba_active_pixels_eq(
                    expected,
                    actual,
                    &format!(
                        "RGBA resize mismatch depth={depth} frame={}",
                        expected.frame_number
                    ),
                );
            }
        }
    }

    #[tokio::test]
    async fn pipelined_nv12_readback_preserves_fifo_order_resize_and_bit_exact_parity() {
        let Some((device, queue)) = test_gpu_device().await else {
            eprintln!("No graphics adapter available for NV12 ring parity test");
            return;
        };

        async fn run_nv12_sequence(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            dims: &[(u32, u32)],
            depth: usize,
        ) -> Vec<Nv12RenderedFrame> {
            let mut converter = RgbaToNv12Converter::new(device);
            converter.set_max_in_flight(depth);
            let mut pool = NV12BufferPool::new(4);
            let mut out = Vec::new();
            for (index, &(width, height)) in dims.iter().enumerate() {
                let frame_number = index as u32;
                let prev = if converter.pending_len() >= converter.max_in_flight() {
                    converter.take_pending()
                } else {
                    None
                };
                let source = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("nv12 parity src"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                write_rgba_to_texture(queue, &source, width, height, frame_number);
                let mut encoder = device.create_command_encoder(&Default::default());
                assert!(
                    converter
                        .submit_conversion(
                            device,
                            queue,
                            &mut encoder,
                            &source,
                            width,
                            height,
                            frame_number,
                            60,
                        )
                        .await
                        .unwrap()
                );
                let submission = queue.submit([encoder.finish()]);
                converter.after_submit(queue, &submission);
                if let Some(pending) = prev {
                    out.push(
                        pending
                            .wait_with_pool(device, Some(&mut pool))
                            .await
                            .unwrap(),
                    );
                }
            }
            while let Some(pending) = converter.take_pending() {
                out.push(
                    pending
                        .wait_with_pool(device, Some(&mut pool))
                        .await
                        .unwrap(),
                );
            }
            out
        }

        for count in [1usize, 2, 3, 4, 5, 30] {
            let dims = vec![(132u32, 74u32); count];
            let baseline = run_nv12_sequence(&device, &queue, &dims, 1).await;
            for depth in [2usize, 3] {
                let candidate = run_nv12_sequence(&device, &queue, &dims, depth).await;
                assert_eq!(candidate.len(), count);
                for (expected, actual) in baseline.iter().zip(&candidate) {
                    assert_eq!(actual.frame_number, expected.frame_number);
                    assert_eq!(actual.target_time_ns, expected.target_time_ns);
                    assert_eq!(actual.y_stride, expected.y_stride);
                    assert_eq!(
                        actual.data.as_ref(),
                        expected.data.as_ref(),
                        "NV12 mismatch count={count} depth={depth} frame={}",
                        expected.frame_number
                    );
                }
            }
        }

        let resized_dims = [(64u32, 32u32), (128, 64), (64, 32), (160, 90), (192, 108)];
        let baseline_resized = run_nv12_sequence(&device, &queue, &resized_dims, 1).await;
        for depth in [2usize, 3] {
            let candidate = run_nv12_sequence(&device, &queue, &resized_dims, depth).await;
            assert_eq!(candidate.len(), baseline_resized.len());
            for (expected, actual) in baseline_resized.iter().zip(&candidate) {
                assert_eq!(actual.frame_number, expected.frame_number);
                assert_eq!(
                    (actual.width, actual.height),
                    (expected.width, expected.height)
                );
                assert_eq!(actual.data.as_ref(), expected.data.as_ref());
            }
        }
    }
}

#[cfg(test)]
mod recycled_readback_tests {
    use super::*;

    #[test]
    fn readback_frames_are_reused_only_after_every_consumer_drops_them() {
        let mut recycled = RecycledReadbackFrames::default();
        let frame = Arc::new(vec![7u8; 64]);
        let address = frame.as_ptr();
        recycled.keep(&frame);
        let held = frame.clone();
        drop(frame);
        assert!(recycled.take().is_none());
        drop(held);
        let reused = recycled.take().expect("released frame is reused");
        assert!(reused.is_empty());
        assert!(reused.capacity() >= 64);
        assert_eq!(reused.as_ptr(), address);
        assert!(recycled.take().is_none());
    }

    #[test]
    fn recycled_readback_frames_are_bounded() {
        let mut recycled = RecycledReadbackFrames::default();
        let frames: Vec<_> = (0..MAX_RECYCLED_READBACK_FRAMES + 2)
            .map(|_| Arc::new(vec![0u8; 4]))
            .collect();
        for frame in &frames {
            recycled.keep(frame);
        }
        assert_eq!(recycled.0.len(), MAX_RECYCLED_READBACK_FRAMES);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod surface_output_tests {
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

    fn gradient_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
    ) -> wgpu::Texture {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("exactness source"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut data = vec![0u8; (width * height * 4) as usize];
        for row in 0..height as usize {
            for col in 0..width as usize {
                let i = (row * width as usize + col) * 4;
                data[i] = ((col * 7 + row) % 256) as u8;
                data[i + 1] = ((row * 5 + col * 3) % 256) as u8;
                data[i + 2] = ((col + row * 11) % 256) as u8;
                data[i + 3] = 255;
            }
        }
        queue.write_texture(
            texture.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        texture
    }

    async fn convert(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        converter: &mut RgbaToNv12Converter,
        source: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Nv12RenderedFrame {
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(
            converter
                .submit_conversion(device, queue, &mut encoder, source, width, height, 0, 30)
                .await
                .expect("conversion submission")
        );
        let submission = queue.submit(std::iter::once(encoder.finish()));
        converter.after_submit(queue, &submission);
        converter
            .take_pending()
            .expect("conversion pending")
            .wait_with_pool(device, None)
            .await
            .expect("conversion completes")
    }

    #[tokio::test]
    async fn surface_completion_wakes_without_device_polling() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let source = gradient_texture(&device, &queue, 64, 32);
        let mut converter = RgbaToNv12Converter::new(&device);
        converter.enable_surface_output();
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(
            converter
                .submit_conversion(&device, &queue, &mut encoder, &source, 64, 32, 0, 30)
                .await
                .expect("surface conversion")
        );
        let submission = queue.submit([encoder.finish()]);
        converter.after_submit(&queue, &submission);
        let Some(PendingNv12Output::Surface(mut pending)) = converter.take_pending() else {
            panic!("expected surface output");
        };
        let completed = pending.completed.take().expect("native completion signal");
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(5), completed)
                .await
                .expect("native completion without polling")
                .expect("completion sender")
        );
        let (tx, rx) = oneshot::channel();
        tx.send(false).expect("completion receiver");
        pending.completed = Some(rx);
        assert!(matches!(
            pending.wait(&device).await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));
    }

    fn assert_surface_matches_cpu(
        cpu_frame: &Nv12RenderedFrame,
        surface_frame: &Nv12RenderedFrame,
    ) {
        let width = surface_frame.width as usize;
        let height = surface_frame.height as usize;
        let cpu_stride = cpu_frame.y_stride as usize;
        let surface = surface_frame
            .surface
            .as_ref()
            .expect("surface output produces a CVPixelBuffer");

        let mut max_delta = 0u8;
        surface
            .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                for row in 0..height {
                    let cpu_row = &cpu_frame.data[row * cpu_stride..row * cpu_stride + width];
                    let surf_row = &y_plane[row * y_stride..row * y_stride + width];
                    for (a, b) in cpu_row.iter().zip(surf_row) {
                        max_delta = max_delta.max(a.abs_diff(*b));
                    }
                }
                let cpu_uv_base = cpu_stride * height;
                for row in 0..(height / 2) {
                    let cpu_row = &cpu_frame.data
                        [cpu_uv_base + row * cpu_stride..cpu_uv_base + row * cpu_stride + width];
                    let surf_row = &uv_plane[row * uv_stride..row * uv_stride + width];
                    for (a, b) in cpu_row.iter().zip(surf_row) {
                        max_delta = max_delta.max(a.abs_diff(*b));
                    }
                }
            })
            .expect("lock surface planes");

        assert_eq!(max_delta, 0, "surface NV12 diverges from readback NV12");
    }

    /// The IOSurface output is a GPU copy of the same compute-shader buffer
    /// the readback path maps, so every pixel must match byte-for-byte. Both
    /// strides differ (4-aligned vs 256-aligned vs the IOSurface's own), which
    /// is exactly what this guards.
    #[tokio::test]
    async fn alternating_sources_reuse_their_bind_groups() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let (width, height) = (64, 32);
        let first = gradient_texture(&device, &queue, width, height);
        let second = gradient_texture(&device, &queue, width, height);
        queue.write_texture(
            second.as_image_copy(),
            &[200u8, 40, 90, 255].repeat((width * height) as usize),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let mut expected = Vec::new();
        for source in [&first, &second] {
            let mut converter = RgbaToNv12Converter::new(&device);
            expected.push(convert(&device, &queue, &mut converter, source, width, height).await);
        }
        assert_ne!(expected[0].data.as_ref(), expected[1].data.as_ref());

        let mut converter = RgbaToNv12Converter::new(&device);
        let mut cached = Vec::new();
        for round in 0..3 {
            for (source, expected) in [&first, &second].into_iter().zip(&expected) {
                let frame = convert(&device, &queue, &mut converter, source, width, height).await;
                assert_eq!(frame.data.as_ref(), expected.data.as_ref());
            }
            if round == 0 {
                cached = converter.source_bind_groups.clone();
            }
            assert_eq!(converter.source_bind_groups.len(), 2);
            assert!(converter.source_bind_groups == cached);
        }
    }

    #[tokio::test]
    async fn the_surface_output_matches_the_readback_output() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };

        for (width, height) in [(1920u32, 1080u32), (1284, 722)] {
            let source = gradient_texture(&device, &queue, width, height);

            let mut readback_converter = RgbaToNv12Converter::new(&device);
            let cpu_frame = convert(
                &device,
                &queue,
                &mut readback_converter,
                &source,
                width,
                height,
            )
            .await;
            assert!(cpu_frame.surface.is_none());
            let mut surface_converter = RgbaToNv12Converter::new(&device);
            surface_converter.enable_surface_output();
            let surface_frame = convert(
                &device,
                &queue,
                &mut surface_converter,
                &source,
                width,
                height,
            )
            .await;
            assert!(
                surface_converter
                    .readback_buffers
                    .iter()
                    .all(|buffer| buffer.is_none())
            );
            assert_surface_matches_cpu(&cpu_frame, &surface_frame);
        }
    }

    fn device_with_adapter_formats() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
        }))
        .ok()?;
        let required_features =
            adapter.features() & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features,
            ..Default::default()
        }))
        .ok()
    }

    #[tokio::test]
    async fn plane_writes_match_the_readback_output() {
        let Some((device, queue)) = device_with_adapter_formats() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        if !Nv12PlanePipeline::supported(&device) {
            eprintln!("adapter has no r8unorm storage textures, skipping");
            return;
        }

        for (width, height) in [(1920u32, 1080u32), (1284, 722), (3840, 2160), (642, 361)] {
            let source = gradient_texture(&device, &queue, width, height);
            let mut readback_converter = RgbaToNv12Converter::new(&device);
            let cpu_frame = convert(
                &device,
                &queue,
                &mut readback_converter,
                &source,
                width,
                height,
            )
            .await;
            assert!(cpu_frame.surface.is_none());

            let mut surface_converter = RgbaToNv12Converter::new(&device);
            surface_converter.enable_surface_output();
            for _ in 0..3 {
                let surface_frame = convert(
                    &device,
                    &queue,
                    &mut surface_converter,
                    &source,
                    width,
                    height,
                )
                .await;
                assert!(surface_converter.plane_writes());
                assert!(surface_converter.nv12_buffer.is_none());
                assert_eq!(
                    surface_frame.y_stride,
                    cpu_frame.y_stride.next_multiple_of(256)
                );
                assert_surface_matches_cpu(&cpu_frame, &surface_frame);
            }
        }
    }

    #[tokio::test]
    #[ignore = "benchmark: cargo test -p cap-rendering --release nv12_surface_conversion_bench -- --ignored --nocapture"]
    async fn nv12_surface_conversion_bench() {
        let Some((device, queue)) = device_with_adapter_formats() else {
            return;
        };
        for (width, height) in [(1920u32, 1080u32), (3840, 2160)] {
            let source = gradient_texture(&device, &queue, width, height);
            for planes in [false, true] {
                let mut converter = RgbaToNv12Converter::new(&device);
                converter.enable_surface_output();
                let mut times = Vec::new();
                for round in 0..260 {
                    let started = Instant::now();
                    let mut encoder = device.create_command_encoder(&Default::default());
                    converter.ensure_buffers(&device, width, height);
                    if !planes && let Some(ring) = converter.surface_ring.as_mut() {
                        ring.plane_writes = false;
                        converter.plane_pipeline = None;
                    }
                    assert!(
                        converter
                            .submit_conversion(
                                &device,
                                &queue,
                                &mut encoder,
                                &source,
                                width,
                                height,
                                round,
                                30
                            )
                            .await
                            .unwrap()
                    );
                    let submission = queue.submit([encoder.finish()]);
                    converter.after_submit(&queue, &submission);
                    let frame = converter
                        .take_pending()
                        .unwrap()
                        .wait_with_pool(&device, None)
                        .await
                        .unwrap();
                    assert_eq!(converter.plane_writes(), planes);
                    drop(frame);
                    if round >= 20 {
                        times.push(started.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                times.sort_by(f64::total_cmp);
                println!(
                    "{width}x{height} planes={planes}: p50 {:.3} ms p90 {:.3} ms",
                    times[times.len() / 2],
                    times[times.len() * 9 / 10]
                );
            }
        }
    }

    #[tokio::test]
    async fn late_surface_enable_releases_same_stride_readbacks() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };

        let width = 256;
        let height = 4;
        let source = gradient_texture(&device, &queue, width, height);
        let mut converter = RgbaToNv12Converter::new(&device);
        let cpu_frame = convert(&device, &queue, &mut converter, &source, width, height).await;
        assert!(cpu_frame.surface.is_none());
        assert!(
            converter
                .readback_buffers
                .iter()
                .all(|buffer| buffer.is_some())
        );
        assert_eq!(converter.cached_stride, width);

        converter.enable_surface_output();
        let surface_frame = convert(&device, &queue, &mut converter, &source, width, height).await;

        assert!(surface_frame.surface.is_some());
        assert_surface_matches_cpu(&cpu_frame, &surface_frame);
        assert!(
            converter
                .readback_buffers
                .iter()
                .all(|buffer| buffer.is_none())
        );
        assert_eq!(converter.cached_stride, width);
    }

    #[tokio::test]
    async fn failed_surface_setup_falls_back_to_exact_persistent_readback() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };

        let width = 1284;
        let height = 722;
        let source = gradient_texture(&device, &queue, width, height);

        let mut readback_converter = RgbaToNv12Converter::new(&device);
        let expected = convert(
            &device,
            &queue,
            &mut readback_converter,
            &source,
            width,
            height,
        )
        .await;

        let mut fallback_converter = RgbaToNv12Converter::new(&device);
        fallback_converter.enable_surface_output();
        fallback_converter.surface_setup_should_fail = true;
        let fallback = convert(
            &device,
            &queue,
            &mut fallback_converter,
            &source,
            width,
            height,
        )
        .await;

        assert!(fallback.surface.is_none());
        assert!(!fallback_converter.surface_output);
        assert!(fallback_converter.surface_ring.is_none());
        assert!(
            fallback_converter
                .readback_buffers
                .iter()
                .all(|buffer| buffer.is_some())
        );
        assert_eq!(fallback.data.as_ref(), expected.data.as_ref());
        assert_eq!(fallback.width, expected.width);
        assert_eq!(fallback.height, expected.height);
        assert_eq!(fallback.y_stride, expected.y_stride);
        assert_eq!(fallback.frame_number, expected.frame_number);
        assert_eq!(fallback.target_time_ns, expected.target_time_ns);
        assert!(fallback.format == expected.format);

        let second = convert(
            &device,
            &queue,
            &mut fallback_converter,
            &source,
            width,
            height,
        )
        .await;
        assert!(second.surface.is_none());
        assert!(
            fallback_converter
                .readback_buffers
                .iter()
                .all(|buffer| buffer.is_some())
        );
        assert_eq!(second.data.as_ref(), expected.data.as_ref());

        let size_a = (256, 4);
        let size_b = (1284, 722);
        let source_a = gradient_texture(&device, &queue, size_a.0, size_a.1);
        let source_b = gradient_texture(&device, &queue, size_b.0, size_b.1);

        let mut resized_readback_converter = RgbaToNv12Converter::new(&device);
        let expected_resized = convert(
            &device,
            &queue,
            &mut resized_readback_converter,
            &source_b,
            size_b.0,
            size_b.1,
        )
        .await;

        let mut resized_converter = RgbaToNv12Converter::new(&device);
        resized_converter.enable_surface_output();
        let surface_a = convert(
            &device,
            &queue,
            &mut resized_converter,
            &source_a,
            size_a.0,
            size_a.1,
        )
        .await;
        assert!(surface_a.surface.is_some());
        assert!(resized_converter.surface_ring.is_some());
        assert!(!resized_converter.source_bind_groups.is_empty());
        assert!(resized_converter.nv12_buffer.is_some());
        assert!(
            resized_converter
                .readback_buffers
                .iter()
                .all(|buffer| buffer.is_none())
        );

        resized_converter.surface_setup_should_fail = true;
        let resized_fallback = convert(
            &device,
            &queue,
            &mut resized_converter,
            &source_b,
            size_b.0,
            size_b.1,
        )
        .await;
        assert!(resized_fallback.surface.is_none());
        assert!(!resized_converter.surface_output);
        assert!(resized_converter.surface_ring.is_none());
        assert!(
            resized_converter
                .readback_buffers
                .iter()
                .all(|buffer| buffer.is_some())
        );
        assert_eq!(
            resized_fallback.data.as_ref(),
            expected_resized.data.as_ref()
        );
        assert_eq!(resized_fallback.width, expected_resized.width);
        assert_eq!(resized_fallback.height, expected_resized.height);
        assert_eq!(resized_fallback.y_stride, expected_resized.y_stride);
        assert_eq!(resized_fallback.frame_number, expected_resized.frame_number);
        assert_eq!(
            resized_fallback.target_time_ns,
            expected_resized.target_time_ns
        );
        assert!(resized_fallback.format == expected_resized.format);

        let first_buffer_ids = resized_converter
            .readback_buffers
            .iter()
            .map(|buffer| {
                buffer
                    .as_ref()
                    .map(|buffer| std::sync::Arc::as_ptr(buffer) as usize)
            })
            .collect::<Vec<_>>();
        let resized_second = convert(
            &device,
            &queue,
            &mut resized_converter,
            &source_b,
            size_b.0,
            size_b.1,
        )
        .await;
        let second_buffer_ids = resized_converter
            .readback_buffers
            .iter()
            .map(|buffer| {
                buffer
                    .as_ref()
                    .map(|buffer| std::sync::Arc::as_ptr(buffer) as usize)
            })
            .collect::<Vec<_>>();
        assert_eq!(first_buffer_ids, second_buffer_ids);
        assert!(resized_second.surface.is_none());
        assert_eq!(resized_second.data.as_ref(), expected_resized.data.as_ref());
    }
    fn fill_gray(queue: &wgpu::Queue, texture: &wgpu::Texture, width: u32, height: u32, value: u8) {
        let data = [value, value, value, 255].repeat((width * height) as usize);
        queue.write_texture(
            texture.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    fn nv12_first_y(frame: &Nv12RenderedFrame) -> u8 {
        match frame.surface.as_ref() {
            Some(surface) => surface
                .with_locked_planes(|y, _, _, _| y[0])
                .expect("lock Y plane"),
            None => frame.data[0],
        }
    }

    fn bgra_first_pixel(frame: &SurfaceFrame) -> [u8; 4] {
        unsafe extern "C" {
            fn CVPixelBufferGetBaseAddress(buffer: *const std::ffi::c_void) -> *const u8;
        }
        let mut buffer = frame.pixel_buffer.clone();
        unsafe {
            buffer
                .lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY)
                .result()
                .expect("lock BGRA");
        }
        let pixel = unsafe {
            std::slice::from_raw_parts(
                CVPixelBufferGetBaseAddress((buffer.as_ref() as *const cv::PixelBuf).cast()),
                4,
            )
        };
        let result = [pixel[0], pixel[1], pixel[2], pixel[3]];
        unsafe {
            buffer.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY);
        }
        result
    }

    #[tokio::test]
    async fn retained_nv12_frames_are_not_overwritten_at_ring_wrap() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let (width, height) = (64, 32);
        let source = gradient_texture(&device, &queue, width, height);
        let mut converter = RgbaToNv12Converter::new(&device);
        converter.enable_surface_output();
        let mut held = Vec::new();
        let mut expected = Vec::new();
        for index in 0..12u8 {
            fill_gray(&queue, &source, width, height, index * 17);
            let frame = convert(&device, &queue, &mut converter, &source, width, height).await;
            expected.push(nv12_first_y(&frame));
            held.push(frame);
        }
        let actual: Vec<_> = held.iter().map(nv12_first_y).collect();
        eprintln!("NV12 held expected={expected:?} actual={actual:?}");
        assert_eq!(
            actual, expected,
            "a retained frame changed after producer ring wrap"
        );
    }

    #[tokio::test]
    async fn retained_bgra_frames_are_not_overwritten_at_ring_cap() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let (width, height) = (64, 32);
        let source = gradient_texture(&device, &queue, width, height);
        let mut converter = RgbaToBgraSurfaceConverter::new(&device).expect("BGRA converter");
        let mut held = Vec::new();
        let mut expected = Vec::new();
        for index in 0..12u8 {
            fill_gray(&queue, &source, width, height, index * 17);
            let mut encoder = device.create_command_encoder(&Default::default());
            let pending = converter
                .encode(
                    &device,
                    &mut encoder,
                    &source,
                    width,
                    height,
                    u32::from(index),
                    30,
                )
                .await
                .expect("BGRA output");
            let submission = queue.submit(std::iter::once(encoder.finish()));
            let frame = pending
                .wait(&device, submission)
                .await
                .expect("BGRA completion");
            expected.push(bgra_first_pixel(&frame));
            held.push(frame);
        }
        let actual: Vec<_> = held.iter().map(bgra_first_pixel).collect();
        eprintln!("BGRA held expected={expected:?} actual={actual:?}");
        assert_eq!(
            actual, expected,
            "a retained frame changed after producer ring cap"
        );
    }

    async fn convert_bgra(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        converter: &mut RgbaToBgraSurfaceConverter,
        source: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> SurfaceFrame {
        let mut encoder = device.create_command_encoder(&Default::default());
        let pending = converter
            .encode(device, &mut encoder, source, width, height, 0, 30)
            .await
            .expect("BGRA submission");
        let submission = queue.submit(std::iter::once(encoder.finish()));
        pending.wait(device, submission).await.expect("BGRA output")
    }

    #[tokio::test]
    async fn cvmetal_texture_leases_prevent_bgra_recycling() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let source = gradient_texture(&device, &queue, 64, 32);
        let metal_device = mtl::Device::sys_default().expect("native Metal device");
        let cache =
            cv::MetalTextureCache::create(None, &metal_device, None).expect("CVMetal cache");
        let mut converter = RgbaToBgraSurfaceConverter::new(&device).expect("BGRA converter");
        let mut held = Vec::new();
        for index in 0..12u8 {
            fill_gray(&queue, &source, 64, 32, index * 17);
            let frame = convert_bgra(&device, &queue, &mut converter, &source, 64, 32).await;
            let texture = cache
                .texture(
                    &frame.pixel_buffer,
                    None,
                    mtl::PixelFormat::Bgra8UNorm,
                    64,
                    32,
                    0,
                )
                .expect("CVMetal texture");
            held.push((
                texture,
                frame.pixel_buffer.io_surf().expect("IOSurface").retained(),
                bgra_first_pixel(&frame),
            ));
        }
        for (_, surface, expected) in &held {
            let pixel_buffer = cv::PixelBuf::with_io_surf(surface, None).expect("temporary reader");
            let frame = SurfaceFrame {
                pixel_buffer,
                width: 64,
                height: 32,
                frame_number: 0,
                target_time_ns: 0,
            };
            assert_eq!(
                bgra_first_pixel(&frame),
                *expected,
                "CVMetalTexture-only owner was overwritten"
            );
        }
        assert_eq!(converter.surface_ring.len(), BGRA_SURFACE_RING_SIZE);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(20),
                converter.encode(&device, &mut encoder, &source, 64, 32, 0, 30)
            )
            .await
            .is_err()
        );
        drop(held.remove(0));
        let resumed = convert_bgra(&device, &queue, &mut converter, &source, 64, 32).await;
        assert_eq!(bgra_first_pixel(&resumed), [187, 187, 187, 255]);
    }

    #[tokio::test]
    async fn nv12_pool_is_bounded_and_recovers_after_cancelled_wait() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let source = gradient_texture(&device, &queue, 64, 32);
        let mut converter = RgbaToNv12Converter::new(&device);
        converter.enable_surface_output();
        let mut held = Vec::new();
        for index in 0..Nv12SurfaceRing::MAX_BUFFERS {
            fill_gray(&queue, &source, 64, 32, index as u8 * 7);
            held.push(convert(&device, &queue, &mut converter, &source, 64, 32).await);
        }
        assert_eq!(
            converter.surface_ring.as_ref().unwrap().slots.len(),
            Nv12SurfaceRing::SLOTS
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(20),
                converter.submit_conversion(&device, &queue, &mut encoder, &source, 64, 32, 0, 30)
            )
            .await
            .is_err()
        );
        drop(held.remove(0));
        let resumed = convert(&device, &queue, &mut converter, &source, 64, 32).await;
        assert!(resumed.surface.is_some());
        assert!(converter.readback_buffers.iter().all(Option::is_none));
        drop(resumed);
        let old = nv12_first_y(&held[0]);
        let resized_source = gradient_texture(&device, &queue, 128, 64);
        let resized = convert(&device, &queue, &mut converter, &resized_source, 128, 64).await;
        assert_eq!((resized.width, resized.height), (128, 64));
        assert_eq!(nv12_first_y(&held[0]), old);
    }

    #[tokio::test]
    async fn surface_texture_cache_reuses_imports_after_consumers_release() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let source = gradient_texture(&device, &queue, 1920, 1080);
        let mut nv12 = RgbaToNv12Converter::new(&device);
        nv12.enable_surface_output();
        let mut bgra = RgbaToBgraSurfaceConverter::new(&device).expect("BGRA converter");
        let started = Instant::now();
        for _ in 0..120 {
            drop(convert(&device, &queue, &mut nv12, &source, 1920, 1080).await);
        }
        eprintln!(
            "NV12 120 sequential1920x1080 {:?}, imports={}",
            started.elapsed(),
            nv12.surface_ring.as_ref().unwrap().slots.len()
        );
        assert!(nv12.surface_ring.as_ref().unwrap().slots.len() <= 2);
        let started = Instant::now();
        for _ in 0..120 {
            drop(convert_bgra(&device, &queue, &mut bgra, &source, 1920, 1080).await);
        }
        eprintln!(
            "BGRA 120 sequential1920x1080 {:?}, imports={}",
            started.elapsed(),
            bgra.surface_ring.len()
        );
        assert!(bgra.surface_ring.len() <= 2);
    }

    #[tokio::test]
    async fn pipelined_nv12_surface_preserves_fifo_order_and_bit_exact_parity_across_depths() {
        let Some((device, queue)) = device_with_adapter_formats() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let (width, height) = (132u32, 74u32);

        async fn run_surface_sequence(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            width: u32,
            height: u32,
            count: u32,
            depth: usize,
            surface_output: bool,
        ) -> Vec<Nv12RenderedFrame> {
            let mut converter = RgbaToNv12Converter::new(device);
            converter.set_max_in_flight(depth);
            if surface_output {
                converter.enable_surface_output();
            }
            let mut out = Vec::new();
            for frame_number in 0..count {
                let prev = if converter.pending_len() >= converter.max_in_flight() {
                    converter.take_pending()
                } else {
                    None
                };
                let source = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("nv12 surface parity src"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let mut data = vec![0u8; (width * height * 4) as usize];
                for row in 0..height as usize {
                    for col in 0..width as usize {
                        let i = (row * width as usize + col) * 4;
                        data[i] = ((col * 5 + row * 7 + frame_number as usize * 17) % 256) as u8;
                        data[i + 1] =
                            ((row * 9 + col * 3 + frame_number as usize * 29) % 256) as u8;
                        data[i + 2] =
                            ((col * 11 + row * 13 + frame_number as usize * 37) % 256) as u8;
                        data[i + 3] = 255;
                    }
                }
                queue.write_texture(
                    source.as_image_copy(),
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                let mut encoder = device.create_command_encoder(&Default::default());
                assert!(
                    converter
                        .submit_conversion(
                            device,
                            queue,
                            &mut encoder,
                            &source,
                            width,
                            height,
                            frame_number,
                            60,
                        )
                        .await
                        .unwrap()
                );
                let submission = queue.submit([encoder.finish()]);
                converter.after_submit(queue, &submission);
                if let Some(pending) = prev {
                    out.push(pending.wait_with_pool(device, None).await.unwrap());
                }
            }
            while let Some(pending) = converter.take_pending() {
                out.push(pending.wait_with_pool(device, None).await.unwrap());
            }
            out
        }

        for count in [1u32, 2, 3, 4, 5, 30] {
            let cpu_ref =
                run_surface_sequence(&device, &queue, width, height, count, 1, false).await;
            for depth in [1usize, 2, 3] {
                let surface_frames =
                    run_surface_sequence(&device, &queue, width, height, count, depth, true).await;
                assert_eq!(surface_frames.len(), cpu_ref.len());
                for (cpu, surf) in cpu_ref.iter().zip(&surface_frames) {
                    assert_eq!(surf.frame_number, cpu.frame_number);
                    assert_eq!(surf.target_time_ns, cpu.target_time_ns);
                    assert_surface_matches_cpu(cpu, surf);
                }
            }
        }
    }

    #[tokio::test]
    async fn bgra_surface_event_driven_wait_matches_pixel_output_and_respects_timeout() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter available, skipping");
            return;
        };
        let source = gradient_texture(&device, &queue, 64, 32);
        fill_gray(&queue, &source, 64, 32, 137);
        let mut converter = RgbaToBgraSurfaceConverter::new(&device).expect("BGRA converter");
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pending = converter
            .encode(&device, &mut encoder, &source, 64, 32, 120, 60)
            .await
            .expect("BGRA encode");
        let submission = queue.submit([encoder.finish()]);
        pending.after_submit(&queue);
        let frame = pending
            .wait(&device, submission)
            .await
            .expect("BGRA event-driven wait");
        assert_eq!(bgra_first_pixel(&frame), [137, 137, 137, 255]);

        let mut encoder = device.create_command_encoder(&Default::default());
        let mut stalled = converter
            .encode(&device, &mut encoder, &source, 64, 32, 121, 60)
            .await
            .expect("BGRA stalled encode");
        let submission = queue.submit([encoder.finish()]);
        stalled.after_submit(&queue);
        readback_delay::inject(121, std::time::Duration::from_secs(120));
        assert!(matches!(
            stalled.wait(&device, submission).await,
            Err(RenderingError::BufferMapWaitingFailed)
        ));
    }
}
