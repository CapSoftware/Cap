use crate::{CameraInfo, CapturedFrame, Format, FormatInfo, StartCapturingError};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, MutexGuard, mpsc},
    thread,
    time::{Duration, Instant},
};
use v4l::{
    Device, FourCC,
    buffer::Type,
    capability::Flags as CapabilityFlags,
    format::Format as V4lFormat,
    frameinterval::{FrameInterval, FrameIntervalEnum},
    framesize::{FrameSize, FrameSizeEnum},
    io::{mmap::Stream as MmapStream, traits::CaptureStream},
    video::{Capture, capture::Parameters as CaptureParameters},
};

const PREFERRED_FOURCCS: &[([u8; 4], u32)] = &[
    (*b"YUYV", 0),
    (*b"UYVY", 1),
    (*b"NV12", 2),
    (*b"RGB3", 3),
    (*b"BGR3", 4),
    (*b"YU12", 5),
    (*b"YV12", 6),
    (*b"MJPG", 7),
    (*b"JPEG", 8),
];

const PREFERRED_STEPWISE_SIZES: &[(u32, u32)] = &[
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1280, 720),
    (1024, 768),
    (800, 600),
    (640, 480),
    (320, 240),
];

const PREFERRED_STEPWISE_FPS: &[u32] = &[60, 30, 25, 24, 15];
const CAMERA_POLL_INTERVAL_MS: i32 = 250;
const CAMERA_FRAME_TIMEOUT: Duration = Duration::from_secs(4);
const POLLIN: i16 = 0x0001;
/// How long a new capture of a camera waits for this process's previous
/// capture of it to close. Past it, the camera opens anyway.
const CAPTURE_HANDOFF_TIMEOUT: Duration = Duration::from_secs(2);

/// Captures this process has open, by device path. Two captures of one camera
/// at a time fail: a webcam reports itself busy, and v4l2loopback ends the
/// newer stream (EINVAL) when the older one frees its buffers. So reopening a
/// camera right after stopping it, as switching away and back does, waits
/// until the old capture has closed its device.
static OPEN_CAPTURES: OpenCaptures = OpenCaptures::new();

struct OpenCaptures {
    devices: Mutex<Vec<String>>,
    closed: Condvar,
}

impl OpenCaptures {
    const fn new() -> Self {
        Self {
            devices: Mutex::new(Vec::new()),
            closed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<String>> {
        self.devices
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// `false` when `device` is still open after `timeout`.
    fn wait_closed(&self, device: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut devices = self.lock();
        while devices.iter().any(|open| open == device) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            devices = self
                .closed
                .wait_timeout(devices, deadline.saturating_duration_since(now))
                .unwrap_or_else(|error| error.into_inner())
                .0;
        }
        true
    }

    fn open(&self, device: &str) -> OpenCapture<'_> {
        self.lock().push(device.to_owned());
        OpenCapture {
            captures: self,
            device: device.to_owned(),
        }
    }
}

/// Marks a device open until dropped, which must come after its file is
/// closed.
struct OpenCapture<'a> {
    captures: &'a OpenCaptures,
    device: String,
}

impl Drop for OpenCapture<'_> {
    fn drop(&mut self) {
        let mut devices = self.captures.lock();
        if let Some(index) = devices.iter().position(|open| *open == self.device) {
            devices.swap_remove(index);
        }
        drop(devices);
        self.captures.closed.notify_all();
    }
}

#[derive(Clone, Debug)]
pub struct NativeFormat {
    pub fourcc: [u8; 4],
    pub width: u32,
    pub height: u32,
    pub frame_rate: f32,
    pub interval: v4l::Fraction,
}

#[derive(Clone, Copy, Debug)]
pub struct NativeFrameFormat {
    pub fourcc: [u8; 4],
    pub width: u32,
    pub height: u32,
    pub stride: usize,
}

#[derive(Debug)]
pub struct NativeCapturedFrame<'a> {
    pub bytes: &'a [u8],
    pub format: NativeFrameFormat,
}

pub struct NativeCaptureHandle {
    stop_tx: Option<mpsc::SyncSender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl NativeCaptureHandle {
    pub fn stop_capturing(mut self) -> Result<(), String> {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }

        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "Linux camera capture thread panicked".to_string())?;
        }

        Ok(())
    }
}

impl Drop for NativeCaptureHandle {
    fn drop(&mut self) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
    }
}

pub fn list_cameras_impl() -> impl Iterator<Item = CameraInfo> {
    video_device_paths()
        .into_iter()
        .filter_map(|path| {
            let device = Device::with_path(&path).ok()?;
            let caps = device.query_caps().ok()?;
            let is_capture = caps
                .capabilities
                .contains(CapabilityFlags::VIDEO_CAPTURE | CapabilityFlags::STREAMING);

            if !is_capture {
                return None;
            }

            Some(CameraInfo {
                device_id: path.display().to_string(),
                model_id: None,
                display_name: if caps.card.is_empty() {
                    path.display().to_string()
                } else {
                    caps.card
                },
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
}

impl CameraInfo {
    pub fn formats_impl(&self) -> Option<Vec<Format>> {
        let device = open_device(self).ok()?;
        let mut formats = Vec::new();

        for desc in device.enum_formats().ok()? {
            if fourcc_rank(desc.fourcc.repr).is_none() {
                continue;
            }

            let pixel_format = fourcc_name(desc.fourcc.repr);

            for (width, height) in frame_sizes(&device, desc.fourcc) {
                for (frame_rate, interval) in frame_rates(&device, desc.fourcc, width, height) {
                    formats.push(Format {
                        info: FormatInfo {
                            width,
                            height,
                            frame_rate,
                        },
                        native: NativeFormat {
                            fourcc: desc.fourcc.repr,
                            width,
                            height,
                            frame_rate,
                            interval,
                        },
                        pixel_format: Some(pixel_format.clone()),
                    });
                }
            }
        }

        formats.sort_by(|a, b| {
            fourcc_rank(a.native.fourcc)
                .unwrap_or(u32::MAX)
                .cmp(&fourcc_rank(b.native.fourcc).unwrap_or(u32::MAX))
                .then((b.width() * b.height()).cmp(&(a.width() * a.height())))
                .then(
                    (b.frame_rate() * 100.0)
                        .round()
                        .total_cmp(&(a.frame_rate() * 100.0).round()),
                )
        });
        formats.dedup_by(|a, b| {
            a.native.fourcc == b.native.fourcc
                && a.width() == b.width()
                && a.height() == b.height()
                && (a.frame_rate() - b.frame_rate()).abs() < 0.01
        });

        Some(formats)
    }
}

pub fn start_capturing_impl(
    camera: &CameraInfo,
    format: Format,
    mut callback: Box<dyn for<'a> FnMut(CapturedFrame<'a>) + Send>,
) -> Result<NativeCaptureHandle, StartCapturingError> {
    if !OPEN_CAPTURES.wait_closed(camera.device_id(), CAPTURE_HANDOFF_TIMEOUT) {
        tracing::warn!(
            device = camera.device_id(),
            "the previous capture of this camera has not closed; opening it anyway"
        );
    }
    let device = open_device(camera)?;
    let requested = V4lFormat::new(
        format.native().width,
        format.native().height,
        FourCC::new(&format.native().fourcc),
    );
    let active_format = device
        .set_format(&requested)
        .map_err(|e| StartCapturingError::Native(e.to_string()))?;
    let _ = device.set_params(&CaptureParameters::new(format.native().interval));

    let frame_format = NativeFrameFormat {
        fourcc: active_format.fourcc.repr,
        width: active_format.width,
        height: active_format.height,
        stride: active_format.stride as usize,
    };

    let (stop_tx, stop_rx) = mpsc::sync_channel(1);
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let started = Instant::now();
    let open = OPEN_CAPTURES.open(camera.device_id());

    let thread = thread::Builder::new()
        .name("cap-linux-camera".to_string())
        .spawn(move || {
            // Dropped in reverse order: the stream, then the device, and only
            // then is the camera marked closed.
            let _open = open;
            let device = device;
            let mut stream = match MmapStream::with_buffers(&device, Type::VideoCapture, 4) {
                Ok(mut stream) => {
                    stream.set_timeout(CAMERA_FRAME_TIMEOUT);
                    if ready_tx.send(Ok(())).is_err() {
                        return;
                    }
                    stream
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };

            let can_poll_before_requeue = has_multiple_capture_buffers(&stream);
            let mut received_frame = false;
            loop {
                if !matches!(stop_rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    break;
                }

                // Poll before next() so a stalled camera stays cancellable without
                // re-queuing a buffer after v4l's internal dequeue times out.
                if received_frame && can_poll_before_requeue {
                    match stream.handle().poll(POLLIN, CAMERA_POLL_INTERVAL_MS) {
                        Ok(0) => continue,
                        Ok(_) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            tracing::warn!(%error, "Linux camera polling failed");
                            break;
                        }
                    }
                }

                match stream.next() {
                    Ok((bytes, meta)) => {
                        received_frame = true;
                        let used = meta.bytesused as usize;
                        let bytes = bytes.get(..used).unwrap_or(bytes);
                        callback(CapturedFrame {
                            native: NativeCapturedFrame {
                                bytes,
                                format: frame_format,
                            },
                            timestamp: started.elapsed(),
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Linux camera capture ended");
                        break;
                    }
                }
            }
        })
        .map_err(|error| StartCapturingError::Native(error.to_string()))?;

    match ready_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => Ok(NativeCaptureHandle {
            stop_tx: Some(stop_tx),
            thread: Some(thread),
        }),
        Ok(Err(error)) => {
            let _ = thread.join();
            Err(StartCapturingError::Native(error))
        }
        Err(error) => Err(StartCapturingError::Native(error.to_string())),
    }
}

fn has_multiple_capture_buffers(stream: &MmapStream<'_>) -> bool {
    let mut buffer = v4l::v4l_sys::v4l2_buffer {
        index: 1,
        type_: Type::VideoCapture as u32,
        memory: v4l::memory::Memory::Mmap as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // A driver may grant only one buffer; pre-polling then waits on a buffer
    // still held by next(), so that case must queue before polling.
    unsafe {
        v4l::v4l2::ioctl(
            stream.handle().fd(),
            v4l::v4l2::vidioc::VIDIOC_QUERYBUF,
            &mut buffer as *mut _ as *mut std::ffi::c_void,
        )
    }
    .is_ok()
}

fn video_device_paths() -> Vec<PathBuf> {
    let mut paths = fs::read_dir("/dev")
        .ok()
        .into_iter()
        .flat_map(|entries| entries.filter_map(Result::ok))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.strip_prefix("video")
                        .is_some_and(|suffix| suffix.chars().all(|c| c.is_ascii_digit()))
                })
        })
        .collect::<Vec<_>>();

    paths.sort_by_key(|path| video_index(path).unwrap_or(u32::MAX));
    paths
}

fn video_index(path: &Path) -> Option<u32> {
    path.file_name()?
        .to_str()?
        .strip_prefix("video")?
        .parse()
        .ok()
}

fn open_device(camera: &CameraInfo) -> Result<Device, StartCapturingError> {
    Device::with_path(camera.device_id()).map_err(|e| StartCapturingError::Native(e.to_string()))
}

fn fourcc_name(fourcc: [u8; 4]) -> String {
    String::from_utf8_lossy(&fourcc)
        .trim_end_matches(['\0', ' '])
        .to_string()
}

fn fourcc_rank(fourcc: [u8; 4]) -> Option<u32> {
    PREFERRED_FOURCCS
        .iter()
        .find_map(|(candidate, rank)| (*candidate == fourcc).then_some(*rank))
}

fn frame_sizes(device: &Device, fourcc: FourCC) -> Vec<(u32, u32)> {
    let mut sizes = device
        .enum_framesizes(fourcc)
        .unwrap_or_default()
        .into_iter()
        .flat_map(frame_size_candidates)
        .collect::<Vec<_>>();

    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

fn frame_size_candidates(size: FrameSize) -> Vec<(u32, u32)> {
    match size.size {
        FrameSizeEnum::Discrete(discrete) => vec![(discrete.width, discrete.height)],
        FrameSizeEnum::Stepwise(stepwise) => {
            let mut sizes = PREFERRED_STEPWISE_SIZES
                .iter()
                .copied()
                .filter(|(width, height)| {
                    in_stepwise_range(
                        *width,
                        stepwise.min_width,
                        stepwise.max_width,
                        stepwise.step_width,
                    ) && in_stepwise_range(
                        *height,
                        stepwise.min_height,
                        stepwise.max_height,
                        stepwise.step_height,
                    )
                })
                .collect::<Vec<_>>();

            if sizes.is_empty() {
                sizes.push((stepwise.max_width, stepwise.max_height));
            }

            sizes
        }
    }
}

fn in_stepwise_range(value: u32, min: u32, max: u32, step: u32) -> bool {
    value >= min && value <= max && (step == 0 || (value - min).is_multiple_of(step))
}

fn frame_rates(
    device: &Device,
    fourcc: FourCC,
    width: u32,
    height: u32,
) -> Vec<(f32, v4l::Fraction)> {
    let mut rates = device
        .enum_frameintervals(fourcc, width, height)
        .unwrap_or_default()
        .into_iter()
        .flat_map(frame_rate_candidates)
        .collect::<Vec<_>>();

    if rates.is_empty() {
        rates.push((30.0, v4l::Fraction::new(1, 30)));
    }

    rates.sort_by(|a, b| b.0.total_cmp(&a.0));
    rates.dedup_by(|a, b| (a.0 - b.0).abs() < 0.01);
    rates
}

fn frame_rate_candidates(interval: FrameInterval) -> Vec<(f32, v4l::Fraction)> {
    match interval.interval {
        FrameIntervalEnum::Discrete(fraction) => fps_from_fraction(fraction)
            .map(|fps| vec![(fps, fraction)])
            .unwrap_or_default(),
        FrameIntervalEnum::Stepwise(stepwise) => {
            let min = stepwise.min;
            let max = stepwise.max;
            let valid_step = stepwise.step.numerator != 0 && stepwise.step.denominator != 0;
            let continuous =
                interval.typ == v4l::v4l_sys::v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_CONTINUOUS;

            let mut rates = PREFERRED_STEPWISE_FPS
                .iter()
                .copied()
                .filter(|&fps| {
                    u64::from(min.numerator) * u64::from(fps) <= u64::from(min.denominator)
                        && u64::from(max.numerator) * u64::from(fps) >= u64::from(max.denominator)
                        && (continuous
                            || interval_on_step(
                                v4l::Fraction::new(1, fps),
                                stepwise.min,
                                stepwise.step,
                            ))
                })
                .map(|fps| (fps as f32, v4l::Fraction::new(1, fps)))
                .collect::<Vec<_>>();
            if !continuous || rates.is_empty() {
                let preferred_count = rates.len();
                let last = if continuous || !valid_step {
                    max
                } else {
                    last_supported_interval(min, max, stepwise.step).unwrap_or(max)
                };
                for interval in [min, last] {
                    if let Some(fps) = fps_from_fraction(interval)
                        && (continuous
                            || !valid_step
                            || interval_on_step(interval, stepwise.min, stepwise.step))
                        && !rates[..preferred_count]
                            .iter()
                            .any(|(preferred, _)| *preferred == fps.round())
                        && !rates[preferred_count..]
                            .iter()
                            .any(|(other, _)| *other == fps)
                    {
                        rates.push((fps, interval));
                    }
                }
            }
            rates
        }
    }
}

fn last_supported_interval(
    min: v4l::Fraction,
    max: v4l::Fraction,
    step: v4l::Fraction,
) -> Option<v4l::Fraction> {
    let (a, b, c, d, e, f) = (
        u128::from(min.numerator),
        u128::from(min.denominator),
        u128::from(max.numerator),
        u128::from(max.denominator),
        u128::from(step.numerator),
        u128::from(step.denominator),
    );
    let steps = ((c * b).checked_sub(a * d)? * f).checked_div(b * d * e)?;
    let numerator = a * f + steps * e * b;
    let denominator = b * f;
    let (mut x, mut y) = (numerator, denominator);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    Some(v4l::Fraction::new(
        (numerator / x).try_into().ok()?,
        (denominator / x).try_into().ok()?,
    ))
}

fn interval_on_step(interval: v4l::Fraction, min: v4l::Fraction, step: v4l::Fraction) -> bool {
    let Some(delta) = (u128::from(interval.numerator) * u128::from(min.denominator))
        .checked_sub(u128::from(min.numerator) * u128::from(interval.denominator))
    else {
        return false;
    };
    let denominator =
        u128::from(interval.denominator) * u128::from(min.denominator) * u128::from(step.numerator);
    denominator != 0
        && step.denominator != 0
        && (delta * u128::from(step.denominator)).is_multiple_of(denominator)
}

fn fps_from_fraction(fraction: v4l::Fraction) -> Option<f32> {
    (fraction.numerator != 0 && fraction.denominator != 0)
        .then_some(fraction.denominator as f32 / fraction.numerator as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertises_only_intervals_a_stepwise_camera_can_set() {
        let interval = FrameInterval {
            index: 0,
            fourcc: FourCC::new(b"YUYV"),
            width: 640,
            height: 480,
            typ: v4l::v4l_sys::v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_STEPWISE,
            interval: FrameIntervalEnum::Stepwise(v4l::frameinterval::Stepwise {
                min: v4l::Fraction::new(1, 50),
                max: v4l::Fraction::new(1, 10),
                step: v4l::Fraction::new(1, 50),
            }),
        };
        let rates = frame_rate_candidates(interval);
        let mut fps = rates.iter().map(|rate| rate.0).collect::<Vec<_>>();
        fps.sort_by(f32::total_cmp);
        assert_eq!(fps, [10.0, 25.0, 50.0]);
        assert!(
            rates
                .iter()
                .all(|(_, f)| (50 * f.numerator).is_multiple_of(f.denominator))
        );
    }

    #[test]
    fn stepwise_endpoints_respect_the_grid_and_prefer_exact_picker_rates() {
        let rates = |min, max, step| {
            frame_rate_candidates(FrameInterval {
                index: 0,
                fourcc: FourCC::new(b"YUYV"),
                width: 640,
                height: 480,
                typ: v4l::v4l_sys::v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_STEPWISE,
                interval: FrameIntervalEnum::Stepwise(v4l::frameinterval::Stepwise {
                    min,
                    max,
                    step,
                }),
            })
        };
        let f = v4l::Fraction::new;
        let close = rates(f(10, 303), f(10, 297), f(20, 29997));
        assert_eq!(close.len(), 2);
        assert!(close.iter().any(|(fps, _)| (*fps - 29.7).abs() < 0.001));
        let rounded = rates(f(1, 60), f(99_999_999, 3_000_000_000), f(1, 3_000_000_000));
        assert!(
            rounded
                .iter()
                .all(|(_, interval)| u64::from(interval.numerator) * 30
                    < u64::from(interval.denominator))
        );
        let endpoints = rates(f(1, 25), f(1, 20), f(0, 1));
        assert_eq!(
            endpoints.iter().map(|(fps, _)| *fps).collect::<Vec<_>>(),
            [25.0, 20.0]
        );
        let exact = rates(f(33, 1000), f(1, 10), f(1, 3000));
        let options: Vec<_> = exact
            .iter()
            .filter(|(fps, _)| fps.round() == 30.0)
            .map(|(_, interval)| (interval.numerator, interval.denominator))
            .collect();
        assert_eq!(options, [(1, 30)]);
        let slow = rates(f(10, 1000), f(96, 1000), f(20, 1000));
        assert!(
            slow.iter()
                .any(|(_, interval)| interval.numerator * 100 == interval.denominator * 9)
        );
        let uneven = rates(f(10, 1000), f(92, 1000), f(10, 1000));
        assert!(uneven.iter().any(|(fps, _)| *fps == 100.0));
        assert!(
            uneven.iter().all(
                |(_, interval)| (100 * interval.numerator).is_multiple_of(interval.denominator)
            )
        );
    }

    fn continuous_rates(min: u32, max: u32) -> Vec<f32> {
        frame_rate_candidates(FrameInterval {
            index: 0,
            fourcc: FourCC::new(b"YUYV"),
            width: 640,
            height: 480,
            typ: v4l::v4l_sys::v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_CONTINUOUS,
            interval: FrameIntervalEnum::Stepwise(v4l::frameinterval::Stepwise {
                min: v4l::Fraction::new(1, max),
                max: v4l::Fraction::new(1, min),
                step: v4l::Fraction::new(0, 1),
            }),
        })
        .into_iter()
        .map(|rate| rate.0)
        .collect()
    }

    #[test]
    fn continuous_ranges_offer_endpoints_only_without_a_preferred_rate() {
        assert_eq!(continuous_rates(1, 1_000), [60.0, 30.0, 25.0, 24.0, 15.0]);
        assert_eq!(continuous_rates(31, 35), [35.0, 31.0]);
    }

    #[test]
    fn a_camera_reopens_only_after_its_previous_capture_closes() {
        let captures: &'static OpenCaptures = Box::leak(Box::new(OpenCaptures::new()));
        assert!(captures.wait_closed("/dev/video0", Duration::ZERO));
        let open = captures.open("/dev/video0");
        assert!(captures.wait_closed("/dev/video1", Duration::ZERO));
        assert!(!captures.wait_closed("/dev/video0", Duration::from_millis(50)));
        let closer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            drop(open);
        });
        let waiting = Instant::now();
        assert!(captures.wait_closed("/dev/video0", Duration::from_secs(5)));
        let waited = waiting.elapsed();
        closer.join().unwrap();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
    }

    #[test]
    fn each_open_capture_of_a_camera_is_waited_for() {
        let captures = OpenCaptures::new();
        let first = captures.open("/dev/video0");
        let second = captures.open("/dev/video0");
        drop(first);
        assert!(!captures.wait_closed("/dev/video0", Duration::from_millis(20)));
        drop(second);
        assert!(captures.wait_closed("/dev/video0", Duration::ZERO));
    }
}
