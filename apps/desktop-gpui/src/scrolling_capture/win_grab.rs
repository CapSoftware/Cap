use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::bail;

use crate::scroll_stitch::Frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CropBox {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl CropBox {
    pub(super) fn dimensions(self) -> (u32, u32) {
        (self.right - self.left, self.bottom - self.top)
    }
}

pub(super) fn win_crop_box(
    origin: (f64, f64),
    size: (f64, f64),
    logical_display: (f64, f64),
    physical_display: (f64, f64),
) -> anyhow::Result<CropBox> {
    if ![
        origin.0,
        origin.1,
        size.0,
        size.1,
        logical_display.0,
        logical_display.1,
        physical_display.0,
        physical_display.1,
    ]
    .iter()
    .all(|v| v.is_finite())
        || logical_display.0 <= 0.0
        || logical_display.1 <= 0.0
        || physical_display.0 <= 0.0
        || physical_display.1 <= 0.0
    {
        bail!("invalid Windows display or crop bounds");
    }

    let scale = physical_display.0 / logical_display.0;
    if !scale.is_finite() || scale <= 0.0 {
        bail!("invalid Windows display scale");
    }

    let left = (origin.0 * scale).round();
    let top = (origin.1 * scale).round();
    let right = ((origin.0 + size.0) * scale).round();
    let bottom = ((origin.1 + size.1) * scale).round();

    let max_width = physical_display.0.min(f64::from(u32::MAX));
    let max_height = physical_display.1.min(f64::from(u32::MAX));

    let clamped_left = left.clamp(0.0, max_width) as u32;
    let clamped_top = top.clamp(0.0, max_height) as u32;
    let clamped_right = right.clamp(0.0, max_width) as u32;
    let clamped_bottom = bottom.clamp(0.0, max_height) as u32;

    if clamped_right <= clamped_left || clamped_bottom <= clamped_top {
        bail!("scrolling capture area outside the display");
    }

    Ok(CropBox {
        left: clamped_left,
        top: clamped_top,
        right: clamped_right,
        bottom: clamped_bottom,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WinChannelOrder {
    Bgra,
    Rgba,
}

pub(super) fn buffer_to_opaque_rgba(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    order: WinChannelOrder,
) -> Option<Vec<u8>> {
    match order {
        WinChannelOrder::Bgra => cap_gpui_kernels::scroll::opaque_rgba(data, width, height, stride),
        WinChannelOrder::Rgba => {
            let row_bytes = width.checked_mul(4)?;
            if row_bytes == 0
                || stride < row_bytes
                || data.len()
                    < stride
                        .checked_mul(height.checked_sub(1)?)?
                        .checked_add(row_bytes)?
            {
                return None;
            }
            let mut rgba = vec![0u8; row_bytes.checked_mul(height)?];
            for (input, output) in data
                .chunks(stride)
                .take(height)
                .zip(rgba.chunks_exact_mut(row_bytes))
            {
                for (src, dst) in input[..row_bytes]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(output.as_chunks_mut::<4>().0)
                {
                    dst.copy_from_slice(&[src[0], src[1], src[2], 255]);
                }
            }
            Some(rgba)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitFirstError {
    Closed,
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SlotClosed;

struct SlotState<T> {
    pending: Option<T>,
    closed: bool,
}

pub(super) struct LatestSlot<T> {
    state: Mutex<SlotState<T>>,
    ready: Condvar,
}

impl<T> LatestSlot<T> {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(SlotState {
                pending: None,
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    pub(super) fn push(&self, item: T) {
        let replaced = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.closed {
                Some(item)
            } else {
                let old = guard.pending.replace(item);
                self.ready.notify_all();
                old
            }
        };
        drop(replaced);
    }

    pub(super) fn mark_closed(&self) {
        let dropped = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.closed = true;
            let old = guard.pending.take();
            self.ready.notify_all();
            old
        };
        drop(dropped);
    }

    pub(super) fn take_latest(&self) -> Result<Option<T>, SlotClosed> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return Err(SlotClosed);
        }
        Ok(guard.pending.take())
    }

    pub(super) fn wait_first(&self, timeout: Duration) -> Result<T, WaitFirstError> {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if guard.closed {
                return Err(WaitFirstError::Closed);
            }
            if let Some(item) = guard.pending.take() {
                return Ok(item);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(WaitFirstError::Timeout);
            }
            let (next_guard, wait_result) = self
                .ready
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next_guard;
            if wait_result.timed_out() && guard.pending.is_none() && !guard.closed {
                return Err(WaitFirstError::Timeout);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FramePumpEvent {
    Fresh,
    Cached,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PullError<E> {
    Closed,
    Timeout,
    Decode(E),
}

// WGC only emits frames when desktop pixels change. Waiting once for the first
// frame and returning the latest cached frame when idle avoids stalling 500 ms
// or triggering FAILED_GRABS_SHOWN while scroll_stitch cleanly reports Step::Still.
pub(super) fn pull_frame<T, E>(
    slot: &LatestSlot<T>,
    last_frame: &mut Option<Frame>,
    first_wait: Duration,
    mut decode: impl FnMut(T) -> Result<Frame, E>,
) -> Result<(Frame, FramePumpEvent), PullError<E>> {
    if let Some(cached) = last_frame.as_ref() {
        match slot.take_latest() {
            Ok(Some(raw)) => {
                let frame = decode(raw).map_err(PullError::Decode)?;
                *last_frame = Some(frame.clone());
                Ok((frame, FramePumpEvent::Fresh))
            }
            Ok(None) => Ok((cached.clone(), FramePumpEvent::Cached)),
            Err(SlotClosed) => Err(PullError::Closed),
        }
    } else {
        let raw = slot.wait_first(first_wait).map_err(|error| match error {
            WaitFirstError::Closed => PullError::Closed,
            WaitFirstError::Timeout => PullError::Timeout,
        })?;
        let frame = decode(raw).map_err(PullError::Decode)?;
        *last_frame = Some(frame.clone());
        Ok((frame, FramePumpEvent::Fresh))
    }
}

pub(super) struct FrameRateGate {
    min_step_100ns: i64,
    last_admitted_100ns: Option<i64>,
}

impl FrameRateGate {
    pub(super) fn new(min_interval: Duration) -> Self {
        let min_step_100ns = i64::try_from(min_interval.as_nanos() / 100).unwrap_or(i64::MAX);
        Self {
            min_step_100ns: min_step_100ns.max(1),
            last_admitted_100ns: None,
        }
    }

    pub(super) fn admit(&mut self, timestamp_100ns: i64) -> bool {
        match self.last_admitted_100ns {
            None => {
                self.last_admitted_100ns = Some(timestamp_100ns);
                true
            }
            Some(last) if timestamp_100ns < last => {
                self.last_admitted_100ns = Some(timestamp_100ns);
                true
            }
            Some(last) if timestamp_100ns.saturating_sub(last) >= self.min_step_100ns => {
                self.last_admitted_100ns = Some(timestamp_100ns);
                true
            }
            Some(_) => false,
        }
    }
}

#[cfg(target_os = "windows")]
mod os {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use anyhow::{anyhow, bail};
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;
    use scap_direct3d::{Capturer, Frame as D3dFrame, NewCapturerError, PixelFormat, Settings};
    use scap_targets::DisplayId;
    use windows::Win32::Graphics::Direct3D11::D3D11_BOX;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

    use super::{
        CropBox, FrameRateGate, LatestSlot, PullError, WinChannelOrder, buffer_to_opaque_rgba,
        pull_frame, win_crop_box,
    };
    use crate::scroll_stitch::Frame;
    use crate::scrolling_capture::persistent::InitError;
    use crate::scrolling_capture::{FIRST_GRAB_WAIT, FRAME_INTERVAL};

    const GEOMETRY_RECHECK_INTERVAL: Duration = Duration::from_millis(250);

    struct WinRtThreadGuard(bool);

    impl Drop for WinRtThreadGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: paired with a successful `RoInitialize` on this thread.
                unsafe {
                    RoUninitialize();
                }
            }
        }
    }

    thread_local! {
        static WINRT_THREAD: WinRtThreadGuard = WinRtThreadGuard(
            // SAFETY: initializes the WinRT MTA apartment for this worker thread.
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok()
        );
    }

    pub struct WinGrabber {
        capturer: Capturer,
        slot: Arc<LatestSlot<D3dFrame>>,
        display_id: DisplayId,
        display_geometry: (f64, f64, f64, f64),
        expected_size: Option<(u32, u32)>,
        last_frame: Option<Frame>,
        last_geometry_check: Instant,
    }

    impl Drop for WinGrabber {
        fn drop(&mut self) {
            let _ = self.capturer.stop();
        }
    }

    impl WinGrabber {
        pub fn new(target: &ScreenCaptureTarget) -> Result<Self, InitError> {
            WINRT_THREAD.with(|_| ());

            match scap_direct3d::is_supported() {
                Ok(true) => {}
                Ok(false) => {
                    return Err(InitError::Permanent(anyhow!(
                        "Windows Graphics Capture is not supported"
                    )));
                }
                Err(error) => {
                    return Err(InitError::Permanent(anyhow!(
                        "Windows Graphics Capture support check failed: {error:?}"
                    )));
                }
            }

            let (display_id, crop_bounds) = match target {
                ScreenCaptureTarget::Area { screen, bounds } => (screen.clone(), Some(*bounds)),
                ScreenCaptureTarget::Display { id } => (id.clone(), None),
                _ => {
                    return Err(InitError::Permanent(anyhow!(
                        "persistent Windows grabber supports display and area targets only"
                    )));
                }
            };

            let display = scap_targets::Display::from_id(&display_id)
                .ok_or_else(|| InitError::Transient(anyhow!("Windows display not found")))?;
            let physical = display.physical_size().ok_or_else(|| {
                InitError::Transient(anyhow!("Windows display physical size unavailable"))
            })?;
            let logical = display.logical_size().ok_or_else(|| {
                InitError::Transient(anyhow!("Windows display logical size unavailable"))
            })?;
            let display_geometry = (
                physical.width(),
                physical.height(),
                logical.width(),
                logical.height(),
            );

            let crop = crop_bounds
                .map(|bounds| {
                    win_crop_box(
                        (bounds.position().x(), bounds.position().y()),
                        (bounds.size().width(), bounds.size().height()),
                        (logical.width(), logical.height()),
                        (physical.width(), physical.height()),
                    )
                })
                .transpose()
                .map_err(InitError::Transient)?;
            let expected_size = crop.map(CropBox::dimensions);

            let item = display
                .raw_handle()
                .try_as_capture_item()
                .map_err(|error| {
                    InitError::Transient(anyhow!("create GraphicsCaptureItem failed: {error:?}"))
                })?;

            let mut settings = Settings {
                pixel_format: PixelFormat::B8G8R8A8Unorm,
                fps: Some(60),
                is_cursor_capture_enabled: Some(false),
                follow_item_size: true,
                crop: crop.map(|crop| D3D11_BOX {
                    left: crop.left,
                    top: crop.top,
                    front: 0,
                    right: crop.right,
                    bottom: crop.bottom,
                    back: 1,
                }),
                ..Default::default()
            };
            if matches!(Settings::can_is_border_required(), Ok(true)) {
                settings.is_border_required = Some(false);
            }
            if matches!(Settings::can_min_update_interval(), Ok(true)) {
                settings.min_update_interval = Some(FRAME_INTERVAL);
            }

            let slot = Arc::new(LatestSlot::new());
            let frame_slot = Arc::clone(&slot);
            let close_slot = Arc::clone(&slot);
            let mut rate_gate = FrameRateGate::new(FRAME_INTERVAL);

            let mut capturer = Capturer::new_with_admission(
                item,
                settings,
                move |timestamp| rate_gate.admit(timestamp.Duration),
                move |frame| {
                    frame_slot.push(frame);
                    Ok(())
                },
                move || {
                    close_slot.mark_closed();
                    Ok(())
                },
                None,
            )
            .map_err(|error| match error {
                NewCapturerError::WindowsVersionTooOld
                | NewCapturerError::GraphicsCaptureDisabled
                | NewCapturerError::NotSupported
                | NewCapturerError::BorderNotSupported
                | NewCapturerError::CursorNotSupported
                | NewCapturerError::UpdateIntervalNotSupported => {
                    InitError::Permanent(anyhow!("create WGC capturer failed: {error:?}"))
                }
                other => InitError::Transient(anyhow!("create WGC capturer failed: {other:?}")),
            })?;

            capturer.start().map_err(|error| {
                InitError::Transient(anyhow!("start WGC capturer failed: {error:?}"))
            })?;

            tracing::info!(
                ?expected_size,
                software = capturer.is_using_software_rendering(),
                "scrolling capture using persistent Windows Graphics Capture"
            );

            Ok(Self {
                capturer,
                slot,
                display_id,
                display_geometry,
                expected_size,
                last_frame: None,
                last_geometry_check: Instant::now(),
            })
        }

        fn ensure_display_unchanged(&mut self) -> anyhow::Result<()> {
            let now = Instant::now();
            if now.saturating_duration_since(self.last_geometry_check) < GEOMETRY_RECHECK_INTERVAL {
                return Ok(());
            }
            self.last_geometry_check = now;
            let current = scap_targets::Display::from_id(&self.display_id).and_then(|display| {
                let physical = display.physical_size()?;
                let logical = display.logical_size()?;
                Some((
                    physical.width(),
                    physical.height(),
                    logical.width(),
                    logical.height(),
                ))
            });
            if current != Some(self.display_geometry) {
                bail!("Windows display geometry changed during scrolling capture");
            }
            Ok(())
        }

        pub fn grab(&mut self) -> anyhow::Result<Frame> {
            // SAFETY: querying device removal status on the live D3D11 device.
            unsafe { self.capturer.d3d_device().GetDeviceRemovedReason() }
                .map_err(|error| anyhow!("D3D11 device removed or reset: {error:?}"))?;
            if self.capturer.frame_arrived_failed() {
                bail!("Windows Graphics Capture frame callback failed");
            }
            self.ensure_display_unchanged()?;

            let expected_size = self.expected_size;
            let (frame, _event) = pull_frame(
                &self.slot,
                &mut self.last_frame,
                FIRST_GRAB_WAIT,
                |d3d_frame| decode_d3d_frame(d3d_frame, expected_size),
            )
            .map_err(|error| match error {
                PullError::Closed => anyhow!("Windows Graphics Capture session closed"),
                PullError::Timeout => anyhow!("timed out waiting for initial WGC frame"),
                PullError::Decode(err) => err,
            })?;

            Ok(frame)
        }
    }

    fn decode_d3d_frame(
        d3d_frame: D3dFrame,
        expected_size: Option<(u32, u32)>,
    ) -> anyhow::Result<Frame> {
        let buffer = d3d_frame
            .as_buffer()
            .map_err(|error| anyhow!("D3D11 staging readback failed: {error:?}"))?;
        let width = buffer.width();
        let height = buffer.height();
        if expected_size.is_some_and(|expected| expected != (width, height)) {
            bail!(
                "WGC frame dimensions {width}x{height} did not match expected crop {expected_size:?}"
            );
        }
        let order = match buffer.pixel_format() {
            PixelFormat::B8G8R8A8Unorm => WinChannelOrder::Bgra,
            PixelFormat::R8G8B8A8Unorm => WinChannelOrder::Rgba,
        };
        let rgba = buffer_to_opaque_rgba(
            buffer.data(),
            width as usize,
            height as usize,
            buffer.stride() as usize,
            order,
        )
        .ok_or_else(|| anyhow!("invalid WGC frame buffer layout"))?;
        drop(buffer);
        drop(d3d_frame);
        Frame::new(width, height, rgba)
            .ok_or_else(|| anyhow!("invalid WGC frame dimensions {width}x{height}"))
    }
}

#[cfg(target_os = "windows")]
pub(super) use os::WinGrabber;

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    fn solid_frame(value: u8) -> Frame {
        Frame::new(
            2,
            1,
            vec![value, value, value, 255, value, value, value, 255],
        )
        .unwrap()
    }

    #[test]
    fn computes_dpi_scaled_windows_crop_box_and_clamps_to_physical_bounds() {
        let crop = win_crop_box(
            (100.0, 50.0),
            (400.0, 300.0),
            (1280.0, 720.0),
            (1920.0, 1080.0),
        )
        .unwrap();
        assert_eq!(
            crop,
            CropBox {
                left: 150,
                top: 75,
                right: 750,
                bottom: 525,
            }
        );
        assert_eq!(crop.dimensions(), (600, 450));

        let fractional = win_crop_box(
            (266.67, 333.33),
            (400.0, 300.0),
            (1280.0, 720.0),
            (1920.0, 1080.0),
        )
        .unwrap();
        assert_eq!(
            fractional,
            CropBox {
                left: 400,
                top: 500,
                right: 1000,
                bottom: 950,
            }
        );

        let clamped = win_crop_box(
            (-20.0, 600.0),
            (1400.0, 300.0),
            (1280.0, 720.0),
            (1920.0, 1080.0),
        )
        .unwrap();
        assert_eq!(
            clamped,
            CropBox {
                left: 0,
                top: 900,
                right: 1920,
                bottom: 1080,
            }
        );

        assert!(
            win_crop_box(
                (1300.0, 0.0),
                (100.0, 100.0),
                (1280.0, 720.0),
                (1920.0, 1080.0)
            )
            .is_err()
        );
        assert!(
            win_crop_box(
                (-50.0, 0.0),
                (10.0, 100.0),
                (1280.0, 720.0),
                (1920.0, 1080.0)
            )
            .is_err()
        );
        assert!(win_crop_box((0.0, 0.0), (100.0, 100.0), (0.0, 720.0), (1920.0, 1080.0)).is_err());
        assert!(
            win_crop_box(
                (f64::NAN, 0.0),
                (100.0, 100.0),
                (1280.0, 720.0),
                (1920.0, 1080.0)
            )
            .is_err()
        );
    }

    #[test]
    fn converts_bgra_and_rgba_with_row_padding_to_opaque_rgba() {
        let padded = [
            10, 20, 30, 0, 40, 50, 60, 128, 99, 99, 99, 99, 70, 80, 90, 1, 100, 110, 120, 254, 88,
            88, 88, 88,
        ];
        assert_eq!(
            buffer_to_opaque_rgba(&padded, 2, 2, 12, WinChannelOrder::Bgra),
            Some(vec![
                30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 120, 110, 100, 255,
            ])
        );
        assert_eq!(
            buffer_to_opaque_rgba(&padded, 2, 2, 12, WinChannelOrder::Rgba),
            Some(vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ])
        );
        assert_eq!(
            buffer_to_opaque_rgba(&padded[..10], 2, 2, 12, WinChannelOrder::Rgba),
            None
        );
    }

    #[test]
    fn latest_slot_drains_to_newest_frame_and_drops_stale_ones() {
        struct Tracked {
            id: u8,
            drops: Arc<AtomicUsize>,
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::AcqRel);
            }
        }

        let slot = LatestSlot::new();
        let drops = Arc::new(AtomicUsize::new(0));
        for id in 1..=5 {
            slot.push(Tracked {
                id,
                drops: Arc::clone(&drops),
            });
        }
        assert_eq!(drops.load(Ordering::Acquire), 4);

        let mut last = None;
        let (frame, event) = pull_frame(&slot, &mut last, Duration::from_millis(50), |item| {
            Ok::<_, ()>(solid_frame(item.id))
        })
        .unwrap();
        assert_eq!(event, FramePumpEvent::Fresh);
        assert_eq!(frame, solid_frame(5));
        assert_eq!(drops.load(Ordering::Acquire), 5);
    }

    #[test]
    fn static_screen_returns_cached_latest_frame_without_blocking() {
        let slot = LatestSlot::new();
        slot.push(10u8);

        let mut last = None;
        let (first, first_event) = pull_frame(&slot, &mut last, Duration::from_millis(50), |v| {
            Ok::<_, ()>(solid_frame(v))
        })
        .unwrap();
        assert_eq!(first_event, FramePumpEvent::Fresh);
        assert_eq!(first, solid_frame(10));

        let (cached, cached_event) = pull_frame(&slot, &mut last, Duration::from_secs(5), |v| {
            Ok::<_, ()>(solid_frame(v))
        })
        .unwrap();
        assert_eq!(cached_event, FramePumpEvent::Cached);
        assert_eq!(cached, solid_frame(10));

        slot.push(20u8);
        slot.push(30u8);
        let (updated, updated_event) = pull_frame(&slot, &mut last, Duration::from_secs(5), |v| {
            Ok::<_, ()>(solid_frame(v))
        })
        .unwrap();
        assert_eq!(updated_event, FramePumpEvent::Fresh);
        assert_eq!(updated, solid_frame(30));
    }

    #[test]
    fn wait_first_wakes_on_arrival_or_close_and_times_out_when_empty() {
        let slot = Arc::new(LatestSlot::<u8>::new());
        let mut last = None;
        let timeout = pull_frame(&slot, &mut last, Duration::from_millis(10), |v| {
            Ok::<_, ()>(solid_frame(v))
        });
        assert_eq!(timeout, Err(PullError::Timeout));

        let producer_slot = Arc::clone(&slot);
        let producer = std::thread::spawn(move || {
            producer_slot.push(42);
        });
        let (arrived, event) = pull_frame(&slot, &mut last, Duration::from_secs(1), |v| {
            Ok::<_, ()>(solid_frame(v))
        })
        .unwrap();
        producer.join().unwrap();
        assert_eq!(event, FramePumpEvent::Fresh);
        assert_eq!(arrived, solid_frame(42));

        slot.mark_closed();
        let closed = pull_frame(&slot, &mut last, Duration::from_secs(1), |v| {
            Ok::<_, ()>(solid_frame(v))
        });
        assert_eq!(closed, Err(PullError::Closed));
    }

    #[test]
    fn close_wakes_wait_first_immediately() {
        let slot = Arc::new(LatestSlot::<u8>::new());
        let closer = Arc::clone(&slot);
        let handle = std::thread::spawn(move || {
            closer.mark_closed();
        });
        let mut last = None;
        let result = pull_frame(&slot, &mut last, Duration::from_secs(5), |v| {
            Ok::<_, ()>(solid_frame(v))
        });
        handle.join().unwrap();
        assert_eq!(result, Err(PullError::Closed));
    }

    #[test]
    fn frame_rate_gate_caps_burst_and_handles_timestamp_reset() {
        let mut gate = FrameRateGate::new(Duration::from_micros(16_667));
        assert!(gate.admit(1_000_000));
        assert!(!gate.admit(1_080_000));
        assert!(!gate.admit(1_166_669));
        assert!(gate.admit(1_166_670));
        assert!(!gate.admit(1_200_000));
        assert!(gate.admit(500_000));
        assert!(!gate.admit(550_000));
        assert!(gate.admit(666_670));
    }
}
