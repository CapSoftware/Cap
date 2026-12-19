//! Linux capture helpers for protected Studio recordings.
//!
//! Each helper is a copy of the app started with `--capture-helper`. It runs
//! the same X11 or PipeWire capture the recording would run in process and
//! hands every frame to the recording through a ring of slots in a memfd
//! that it passes over a Unix socket (`SCM_RIGHTS`). The recording maps the
//! ring and wraps a slot as the frame's buffer, so a frame is copied once,
//! by the helper. On Wayland the recording keeps the one ScreenCast portal
//! session and gives each helper its own PipeWire remote on it, so a
//! replacement helper never shows a dialog. [`crate::standby`] owns the
//! protocol and the failover rules.

use crate::{
    cursor::wayland::{WaylandCursorImage, WaylandCursorSample, WaylandCursorSender},
    ffmpeg::FFmpegVideoFrame,
    output_pipeline::{self, StallSendOutcome, send_with_stall_budget_futures},
    sources::screen_capture::{self, CropBounds, X11InputConfig},
    standby::{
        self, Decision, Gate, HEARTBEAT_INTERVAL, HelperMessage, PipelineMessage, RING_MAX, Ring,
        Supervisor, Watchdog, active_frozen,
    },
};
use anyhow::{Context as _, anyhow, bail};
use cap_media_info::VideoInfo;
use cap_timestamp::Timestamp;
use futures::{StreamExt, channel::mpsc};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::{CStr, CString},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// The role argument the app hands to a capture helper.
pub const HELPER_ARG: &str = "--capture-helper";
const SPEC_ENV: &str = "CAP_CAPTURE_HELPER_SPEC";
const CONTROL_FD: RawFd = 3;
const PIPEWIRE_FD: RawFd = 4;
const CURSOR_FD: RawFd = 5;

/// Slots per ring: the standby's kept frames (at most `RING_MAX`) plus frames
/// the recording holds. Slots are taken lowest first, so a take whose ring
/// is shorter never touches the pages of the rest.
const SLOTS: usize = RING_MAX + 6;
/// Past this many held slots the recording copies a frame out and releases
/// its slot at once, so the helper never runs out of slots.
const MAX_HELD: usize = SLOTS - RING_MAX - 1;
/// Frames the recording may hold copied out of the rings while the encoder is
/// behind. In all a protected recording holds no more frames than one without
/// protection (the pipeline's video source channel): the copies also wait in
/// the separate writer's own queue, and both helpers' rings hold frames, so
/// those come off. Past it a frame is dropped.
fn copy_budget_frames(ring_depth: usize) -> usize {
    crate::output_pipeline::get_video_source_channel_capacity()
        .saturating_sub(crate::output_pipeline::get_muxer_buffer_size())
        .saturating_sub(2 * slots_in_use(ring_depth))
        .max(2 * standby::RING_MIN)
}

/// Ring slots one helper can have in use at once: the standby's kept frames
/// at the take's frame rate, the slots the recording holds, and the one being
/// filled. Slots are taken lowest first, so the rest are never touched.
fn slots_in_use(ring_depth: usize) -> usize {
    ring_depth + MAX_HELD + 1
}

fn copy_budget_bytes(slot_size: u64, ring_depth: usize) -> usize {
    (slot_size as usize).saturating_mul(copy_budget_frames(ring_depth))
}
const _: () = assert!(
    SLOTS > RING_MAX + 2,
    "the ring needs slots beyond the standby's kept frames"
);
const HEADER_LEN: usize = 4096;
const MAGIC: u32 = 0x4341_5052;
const MAX_PLANES: usize = 4;
const PLANE_ALIGN: usize = 64;
/// Matches `AV_INPUT_BUFFER_PADDING_SIZE`.
const SLOT_PADDING: usize = 64;

tokio::task_local! {
    static CAPTURE_HELPERS: bool;
}

/// Runs `future` with capture helpers on or off for the screen sources it
/// configures.
pub(crate) async fn scope<F: std::future::Future>(enabled: bool, future: F) -> F::Output {
    CAPTURE_HELPERS.scope(enabled, future).await
}

/// Whether the screen source being configured should capture in helpers.
pub(crate) fn requested() -> bool {
    CAPTURE_HELPERS
        .try_with(|enabled| *enabled)
        .unwrap_or(false)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct VideoSpec {
    pixel_format: String,
    width: u32,
    height: u32,
    time_base: (i32, i32),
    frame_rate: (i32, i32),
}

impl VideoSpec {
    fn new(info: VideoInfo) -> anyhow::Result<Self> {
        Ok(Self {
            pixel_format: pixel_name(info.pixel_format)?,
            width: info.width,
            height: info.height,
            time_base: (info.time_base.numerator(), info.time_base.denominator()),
            frame_rate: (info.frame_rate.numerator(), info.frame_rate.denominator()),
        })
    }

    fn info(&self) -> anyhow::Result<VideoInfo> {
        Ok(VideoInfo {
            pixel_format: pixel_from_name(&self.pixel_format)?,
            width: self.width,
            height: self.height,
            time_base: ffmpeg::Rational(self.time_base.0, self.time_base.1),
            frame_rate: ffmpeg::Rational(self.frame_rate.0, self.frame_rate.1),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum SourceSpec {
    X11 {
        display_name: String,
        window_id: Option<u32>,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        fps: u32,
        show_cursor: bool,
    },
    Wayland {
        node_id: u32,
        fps: u32,
        crop: Option<(f64, f64, f64, f64)>,
        window: bool,
        memfd_only: bool,
        cursor: bool,
    },
}

impl SourceSpec {
    fn fps(&self) -> u32 {
        match self {
            Self::X11 { fps, .. } | Self::Wayland { fps, .. } => *fps,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HelperSpec {
    video: VideoSpec,
    source: SourceSpec,
}

fn pixel_name(pixel: ffmpeg::format::Pixel) -> anyhow::Result<String> {
    let raw: ffmpeg::ffi::AVPixelFormat = pixel.into();
    // SAFETY: av_get_pix_fmt_name returns a static string or null.
    let name = unsafe { ffmpeg::ffi::av_get_pix_fmt_name(raw) };
    anyhow::ensure!(!name.is_null(), "pixel format has no name");
    // SAFETY: checked non-null above; FFmpeg's names are NUL-terminated.
    Ok(unsafe { CStr::from_ptr(name) }.to_str()?.to_string())
}

fn pixel_from_name(name: &str) -> anyhow::Result<ffmpeg::format::Pixel> {
    let name = CString::new(name)?;
    // SAFETY: `name` is a valid NUL-terminated string.
    let raw = unsafe { ffmpeg::ffi::av_get_pix_fmt(name.as_ptr()) };
    let pixel = ffmpeg::format::Pixel::from(raw);
    anyhow::ensure!(
        pixel != ffmpeg::format::Pixel::None,
        "unknown pixel format {name:?}"
    );
    Ok(pixel)
}

pub(crate) fn mono_now_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// One `Instant` and CLOCK_MONOTONIC reading per process, taken together.
/// Converting relative to it, instead of reading both clocks per frame, keeps
/// a preemption between two reads from moving a frame time (or sending two
/// times backwards). Both read the same clock on Linux, so nothing drifts.
fn clock_base() -> (Instant, u64) {
    static BASE: std::sync::OnceLock<(Instant, u64)> = std::sync::OnceLock::new();
    *BASE.get_or_init(|| (Instant::now(), mono_now_ns()))
}

/// `Instant` on Linux reads CLOCK_MONOTONIC, which every process shares, so
/// a helper's frame times mean the same thing in the recording.
pub(crate) fn instant_to_ns(at: Instant) -> u64 {
    let (base, mono) = clock_base();
    if at >= base {
        mono + (at - base).as_nanos() as u64
    } else {
        mono.saturating_sub((base - at).as_nanos() as u64)
    }
}

fn ns_to_instant(ns: u64) -> Instant {
    let (base, mono) = clock_base();
    if ns >= mono {
        base + Duration::from_nanos(ns - mono)
    } else {
        base.checked_sub(Duration::from_nanos(mono - ns))
            .unwrap_or(base)
    }
}

struct Mapping {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the mapping is shared memory owned by this value until drop.
unsafe impl Send for Mapping {}
// SAFETY: readers and the single writer coordinate through the slot protocol.
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(fd: RawFd, len: usize) -> io::Result<Self> {
        // SAFETY: mapping a file the caller owns, shared, read and write.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            ptr: ptr.cast(),
            len,
        })
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`len` came from a successful mmap.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct RingHeader {
    magic: u32,
    generation: u32,
    slots: u32,
    planes: u32,
    width: u32,
    height: u32,
    slot_size: u64,
    linesize: [i32; MAX_PLANES],
    offset: [u64; MAX_PLANES],
    rows: [u32; MAX_PLANES],
    format: [u8; 32],
}

impl RingHeader {
    fn for_frame(frame: &ffmpeg::frame::Video, generation: u32) -> anyhow::Result<Self> {
        let planes = frame.planes();
        anyhow::ensure!(
            (1..=MAX_PLANES).contains(&planes),
            "unsupported plane count {planes}"
        );
        let mut header = Self {
            magic: MAGIC,
            generation,
            slots: SLOTS as u32,
            planes: planes as u32,
            width: frame.width(),
            height: frame.height(),
            slot_size: 0,
            linesize: [0; MAX_PLANES],
            offset: [0; MAX_PLANES],
            rows: [0; MAX_PLANES],
            format: [0; 32],
        };
        let name = pixel_name(frame.format())?;
        anyhow::ensure!(
            name.len() < header.format.len(),
            "pixel format name too long"
        );
        header.format[..name.len()].copy_from_slice(name.as_bytes());
        let mut offset = 0usize;
        for plane in 0..planes {
            let row_bytes = plane_row_bytes(frame, plane);
            let linesize = row_bytes.div_ceil(PLANE_ALIGN) * PLANE_ALIGN;
            let rows = frame.plane_height(plane) as usize;
            header.linesize[plane] = i32::try_from(linesize)?;
            header.offset[plane] = offset as u64;
            header.rows[plane] = rows as u32;
            offset += linesize * rows;
        }
        header.slot_size = ((offset + SLOT_PADDING).div_ceil(4096) * 4096) as u64;
        Ok(header)
    }

    fn fits(&self, frame: &ffmpeg::frame::Video) -> bool {
        frame.width() == self.width
            && frame.height() == self.height
            && frame.planes() == self.planes as usize
            && pixel_name(frame.format()).is_ok_and(|name| name.as_bytes() == self.name_bytes())
    }

    fn name_bytes(&self) -> &[u8] {
        let end = self
            .format
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(self.format.len());
        &self.format[..end]
    }

    fn pixel(&self) -> anyhow::Result<ffmpeg::format::Pixel> {
        pixel_from_name(std::str::from_utf8(self.name_bytes())?)
    }

    fn total_len(&self) -> usize {
        HEADER_LEN + self.slots as usize * self.slot_size as usize
    }

    /// Checks a header read from another process against the ring's size:
    /// every slot inside the file, every plane inside its slot.
    fn check(&self, file_len: u64) -> anyhow::Result<()> {
        anyhow::ensure!(self.magic == MAGIC, "capture ring has a bad header");
        anyhow::ensure!(
            self.slots as usize == SLOTS && (1..=MAX_PLANES).contains(&(self.planes as usize)),
            "capture ring layout is not supported"
        );
        anyhow::ensure!(
            self.width > 0 && self.height > 0,
            "capture ring has no picture size"
        );
        let total = u64::from(self.slots)
            .checked_mul(self.slot_size)
            .and_then(|slots| slots.checked_add(HEADER_LEN as u64))
            .filter(|total| usize::try_from(*total).is_ok())
            .ok_or_else(|| anyhow!("capture ring size overflows"))?;
        anyhow::ensure!(
            total <= file_len,
            "capture ring is smaller than its header says"
        );
        let usable = self
            .slot_size
            .checked_sub(SLOT_PADDING as u64)
            .ok_or_else(|| anyhow!("capture ring slots are too small"))?;
        for plane in 0..self.planes as usize {
            let linesize = u64::try_from(self.linesize[plane])
                .ok()
                .filter(|linesize| *linesize > 0)
                .ok_or_else(|| anyhow!("capture ring plane {plane} has no rows"))?;
            let end = linesize
                .checked_mul(u64::from(self.rows[plane]))
                .and_then(|bytes| bytes.checked_add(self.offset[plane]))
                .ok_or_else(|| anyhow!("capture ring plane {plane} overflows"))?;
            anyhow::ensure!(
                end <= usable,
                "capture ring plane {plane} does not fit its slot"
            );
        }
        self.pixel()?;
        Ok(())
    }

    fn slot_start(&self, index: usize) -> usize {
        HEADER_LEN + index * self.slot_size as usize
    }
}

/// Bytes copied per row of `plane`: the frame's stride, padding included.
fn plane_row_bytes(frame: &ffmpeg::frame::Video, plane: usize) -> usize {
    frame.stride(plane)
}

fn slot_id(generation: u32, index: usize) -> u32 {
    (generation << 8) | index as u32
}

fn split_slot(slot: u32) -> (u32, usize) {
    (slot >> 8, (slot & 0xff) as usize)
}

/// A slot's state sits in the low bits of its word and the count of times it
/// was taken above them, so a late give-back from an older use of a slot
/// never frees a newer one.
const SLOT_STATE: u32 = 3;
const SLOT_FREE: u32 = 0;
/// Taken by the helper and being filled, or kept by a standby.
const SLOT_FILLING: u32 = 1;
/// Sent to the recording, which gives it back with `Release`.
const SLOT_SENT: u32 = 2;

struct RingWriter {
    header: RingHeader,
    map: Mapping,
    fd: OwnedFd,
    states: [AtomicU32; SLOTS],
    /// What each slot holds, as the capture code tagged it (0: unknown).
    /// Taking a slot clears its tag, so a tag is only ever set by the code
    /// that wrote the slot's pixels.
    contents: [AtomicU64; SLOTS],
}

impl RingWriter {
    fn new(header: RingHeader) -> anyhow::Result<Self> {
        let name = CString::new(format!("cap-capture-ring-{}", header.generation))?;
        // SAFETY: creating an anonymous memory file.
        let raw = unsafe {
            libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING)
        };
        if raw < 0 {
            return Err(io::Error::last_os_error()).context("memfd_create");
        }
        // SAFETY: `raw` is a new descriptor we own.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let len = header.total_len();
        // SAFETY: sizing our own memfd.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } != 0 {
            return Err(io::Error::last_os_error()).context("size the capture ring");
        }
        // The recording maps it: its size never changes from here.
        // SAFETY: sealing our own memfd.
        if unsafe {
            libc::fcntl(
                fd.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error()).context("seal the capture ring");
        }
        let map = Mapping::new(fd.as_raw_fd(), len).context("map the capture ring")?;
        // SAFETY: the header fits in the first page of the new mapping.
        unsafe { std::ptr::write_unaligned(map.ptr.cast::<RingHeader>(), header) };
        Ok(Self {
            header,
            map,
            fd,
            states: std::array::from_fn(|_| AtomicU32::new(SLOT_FREE)),
            contents: std::array::from_fn(|_| AtomicU64::new(0)),
        })
    }

    /// Takes a free slot for filling: its index, the word that marks this
    /// use of it, and the tag of what it held (cleared: the slot is about to
    /// be written).
    fn acquire(&self) -> Option<(usize, u32, u64)> {
        for (index, state) in self.states.iter().enumerate() {
            let word = state.load(Ordering::Acquire);
            if word & SLOT_STATE != SLOT_FREE {
                continue;
            }
            let filling = ((word & !SLOT_STATE).wrapping_add(SLOT_STATE + 1)) | SLOT_FILLING;
            if state
                .compare_exchange(word, filling, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let held = self.contents[index].swap(0, Ordering::AcqRel);
                return Some((index, filling, held));
            }
        }
        None
    }

    /// Hands a filled slot to the recording.
    fn mark_sent(&self, index: usize) -> bool {
        let word = self.states[index].load(Ordering::Acquire);
        word & SLOT_STATE == SLOT_FILLING
            && self.states[index]
                .compare_exchange(
                    word,
                    (word & !SLOT_STATE) | SLOT_SENT,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
    }

    /// The recording gave a slot back.
    fn release(&self, index: usize) {
        let word = self.states[index].load(Ordering::Acquire);
        if word & SLOT_STATE == SLOT_SENT {
            let _ = self.states[index].compare_exchange(
                word,
                word & !SLOT_STATE,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }

    /// A slot taken with `filling` was dropped without being sent.
    fn abandon(&self, index: usize, filling: u32) {
        let _ = self.states[index].compare_exchange(
            filling,
            filling & !SLOT_STATE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn all_free(&self) -> bool {
        self.states
            .iter()
            .all(|state| state.load(Ordering::Acquire) & SLOT_STATE == SLOT_FREE)
    }

    /// The slot a frame from [`SlotFrames`] lives in, if it lives in this ring.
    fn slot_of(&self, frame: &ffmpeg::frame::Video) -> Option<usize> {
        if !self.header.fits(frame) || frame.stride(0) != self.header.linesize[0] as usize {
            return None;
        }
        let data = frame.data(0).as_ptr() as usize;
        let first = self.map.ptr as usize + HEADER_LEN + self.header.offset[0] as usize;
        let from_first = data.checked_sub(first)?;
        let slot_size = self.header.slot_size as usize;
        let index = from_first / slot_size;
        (from_first % slot_size == 0 && index < SLOTS).then_some(index)
    }

    /// Wraps a slot taken with `acquire` as a frame to fill. Dropping the
    /// frame unsent frees the slot.
    fn wrap_for_filling(
        self: &Arc<Self>,
        index: usize,
        filling: u32,
    ) -> Option<ffmpeg::frame::Video> {
        let pixel = self.header.pixel().ok()?;
        let mut frame = ffmpeg::frame::Video::empty();
        frame.set_format(pixel);
        frame.set_width(self.header.width);
        frame.set_height(self.header.height);
        let start = self.header.slot_start(index);
        // SAFETY: slot `index` lies inside the mapping.
        let base = unsafe { self.map.ptr.add(start) };
        let lease = FillLease {
            ring: self.clone(),
            index,
            filling,
        };
        let opaque = Box::into_raw(Box::new(lease)).cast::<libc::c_void>();
        // SAFETY: the buffer covers the slot; `end_fill` frees `opaque`.
        let buffer = unsafe {
            ffmpeg::ffi::av_buffer_create(
                base,
                self.header.slot_size as usize,
                Some(end_fill),
                opaque,
                0,
            )
        };
        if buffer.is_null() {
            // SAFETY: av_buffer_create failed and did not take `opaque`;
            // dropping the lease frees the slot.
            drop(unsafe { Box::from_raw(opaque.cast::<FillLease>()) });
            return None;
        }
        // SAFETY: `frame` came from av_frame_alloc; its planes point into
        // `buffer`, which keeps the ring mapped while the frame lives.
        unsafe {
            let raw = frame.as_mut_ptr();
            for plane in 0..self.header.planes as usize {
                (*raw).data[plane] = base.add(self.header.offset[plane] as usize);
                (*raw).linesize[plane] = self.header.linesize[plane];
            }
            (*raw).buf[0] = buffer;
            (*raw).extended_data = std::ptr::addr_of_mut!((*raw).data).cast();
        }
        Some(frame)
    }

    fn write(&self, index: usize, frame: &ffmpeg::frame::Video) {
        let start = self.header.slot_start(index);
        for plane in 0..self.header.planes as usize {
            let src = frame.data(plane);
            let src_stride = frame.stride(plane);
            let dst_stride = self.header.linesize[plane] as usize;
            let rows = self.header.rows[plane] as usize;
            let row = plane_row_bytes(frame, plane).min(dst_stride);
            let base = start + self.header.offset[plane] as usize;
            for y in 0..rows {
                let from = y * src_stride;
                if from + row > src.len() {
                    break;
                }
                // SAFETY: the destination row lies inside slot `index`.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src[from..].as_ptr(),
                        self.map.ptr.add(base + y * dst_stride),
                        row,
                    );
                }
            }
        }
    }
}

/// The recording's view of one ring.
struct RingView {
    header: RingHeader,
    map: Arc<Mapping>,
    pixel: ffmpeg::format::Pixel,
}

impl RingView {
    /// Everything in the ring comes from the helper process: it is checked
    /// before any of it is used, and a ring that fails a check is refused.
    fn open(fd: OwnedFd) -> anyhow::Result<Self> {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fstat on an fd we own.
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error()).context("read the ring size");
        }
        let file_len = u64::try_from(stat.st_size).unwrap_or(0);
        anyhow::ensure!(
            file_len >= HEADER_LEN as u64,
            "capture ring is smaller than its header"
        );
        // A ring that could shrink under the mapping would fault on read.
        // SAFETY: reading the seals of an fd we own.
        let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
        let needed = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
        anyhow::ensure!(
            seals >= 0 && seals & needed == needed,
            "capture ring is not sealed"
        );
        let first = Mapping::new(fd.as_raw_fd(), HEADER_LEN).context("map the ring header")?;
        // SAFETY: the header page is mapped and at least as large as RingHeader.
        let header = unsafe { std::ptr::read_unaligned(first.ptr.cast::<RingHeader>()) };
        drop(first);
        header.check(file_len)?;
        let map = Mapping::new(fd.as_raw_fd(), header.total_len()).context("map the ring")?;
        let pixel = header.pixel()?;
        Ok(Self {
            header,
            map: Arc::new(map),
            pixel,
        })
    }

    fn empty_frame(&self) -> ffmpeg::frame::Video {
        let mut frame = ffmpeg::frame::Video::empty();
        frame.set_format(self.pixel);
        frame.set_width(self.header.width);
        frame.set_height(self.header.height);
        frame
    }

    /// Wraps slot `index` as a frame; `lease` gives the slot back when the
    /// last reference to the frame goes.
    fn wrap(&self, index: usize, lease: Lease) -> anyhow::Result<ffmpeg::frame::Video> {
        let mut frame = self.empty_frame();
        let start = self.header.slot_start(index);
        // SAFETY: slot `index` lies inside the mapping (checked on open).
        let base = unsafe { self.map.ptr.add(start) };
        let opaque = Box::into_raw(Box::new(lease)).cast::<libc::c_void>();
        // SAFETY: the buffer covers the slot; `release_lease` frees `opaque`.
        let buffer = unsafe {
            ffmpeg::ffi::av_buffer_create(
                base,
                self.header.slot_size as usize,
                Some(release_lease),
                opaque,
                0,
            )
        };
        if buffer.is_null() {
            // SAFETY: av_buffer_create failed and did not take `opaque`.
            drop(unsafe { Box::from_raw(opaque.cast::<Lease>()) });
            bail!("could not wrap a capture slot");
        }
        // SAFETY: `frame` came from av_frame_alloc; its planes point into
        // `buffer`, which keeps the ring mapped while the frame lives.
        unsafe {
            let raw = frame.as_mut_ptr();
            for plane in 0..self.header.planes as usize {
                (*raw).data[plane] = base.add(self.header.offset[plane] as usize);
                (*raw).linesize[plane] = self.header.linesize[plane];
            }
            (*raw).buf[0] = buffer;
            (*raw).extended_data = std::ptr::addr_of_mut!((*raw).data).cast();
        }
        Ok(frame)
    }

    #[cfg(test)]
    fn copy(&self, index: usize) -> ffmpeg::frame::Video {
        let mut frame =
            ffmpeg::frame::Video::new(self.pixel, self.header.width, self.header.height);
        let start = self.header.slot_start(index);
        for plane in 0..self.header.planes as usize {
            let src_stride = self.header.linesize[plane] as usize;
            let dst_stride = frame.stride(plane);
            let row = src_stride.min(dst_stride);
            let rows = self.header.rows[plane] as usize;
            let base = start + self.header.offset[plane] as usize;
            let dst = frame.data_mut(plane);
            for y in 0..rows {
                if y * dst_stride + row > dst.len() {
                    break;
                }
                // SAFETY: source row inside the slot, destination row inside the frame.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.map.ptr.add(base + y * src_stride),
                        dst[y * dst_stride..].as_mut_ptr(),
                        row,
                    );
                }
            }
        }
        frame
    }
}

impl RingView {
    /// Copies slot `index` into memory of its own, counted against the copy
    /// budget until the frame is freed. `None` when the budget is spent.
    fn copy_counted(
        &self,
        index: usize,
        budget: &Arc<CopyBudget>,
        limit: usize,
    ) -> Option<ffmpeg::frame::Video> {
        let len = self.header.slot_size as usize;
        let ticket = budget.take(len, limit)?;
        let layout = std::alloc::Layout::from_size_align(len, 64).ok()?;
        // SAFETY: `len` is the non-zero slot size.
        let ptr = unsafe { std::alloc::alloc(layout) };
        if ptr.is_null() {
            return None;
        }
        let start = self.header.slot_start(index);
        // SAFETY: slot `index` lies inside the mapping and `ptr` holds `len` bytes.
        unsafe { std::ptr::copy_nonoverlapping(self.map.ptr.add(start), ptr, len) };
        let copied = CopiedSlot {
            ptr,
            layout,
            _ticket: ticket,
        };
        let opaque = Box::into_raw(Box::new(copied)).cast::<libc::c_void>();
        // SAFETY: the buffer covers the copy; `free_copied` frees `opaque`.
        let buffer =
            unsafe { ffmpeg::ffi::av_buffer_create(ptr, len, Some(free_copied), opaque, 0) };
        if buffer.is_null() {
            // SAFETY: av_buffer_create failed and did not take `opaque`.
            drop(unsafe { Box::from_raw(opaque.cast::<CopiedSlot>()) });
            return None;
        }
        let mut frame = self.empty_frame();
        // SAFETY: `frame` came from av_frame_alloc; its planes point into
        // `buffer`, which owns the copy while the frame lives.
        unsafe {
            let raw = frame.as_mut_ptr();
            for plane in 0..self.header.planes as usize {
                (*raw).data[plane] = ptr.add(self.header.offset[plane] as usize);
                (*raw).linesize[plane] = self.header.linesize[plane];
            }
            (*raw).buf[0] = buffer;
            (*raw).extended_data = std::ptr::addr_of_mut!((*raw).data).cast();
        }
        Some(frame)
    }
}

/// Bytes held in frames copied out of the rings.
#[derive(Default)]
struct CopyBudget(AtomicUsize, AtomicUsize);

impl CopyBudget {
    fn take(self: &Arc<Self>, bytes: usize, limit: usize) -> Option<CopyTicket> {
        self.0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                held.checked_add(bytes).filter(|total| *total <= limit)
            })
            .ok()?;
        self.1.fetch_add(1, Ordering::AcqRel);
        Some(CopyTicket {
            budget: self.clone(),
            bytes,
        })
    }
}

struct CopyTicket {
    budget: Arc<CopyBudget>,
    bytes: usize,
}

impl Drop for CopyTicket {
    fn drop(&mut self) {
        self.budget.0.fetch_sub(self.bytes, Ordering::AcqRel);
        self.budget.1.fetch_sub(1, Ordering::AcqRel);
    }
}

impl CopyBudget {
    /// Frames copied out of the rings and not yet freed.
    fn frames(&self) -> usize {
        self.1.load(Ordering::Acquire)
    }
}

/// A standby's pace: while the pipeline paces it, it captures only every
/// `every`th frame. The active helper is never paced.
pub(crate) struct HelperPace {
    active: Arc<AtomicBool>,
    every: AtomicU32,
    ticks: AtomicU64,
}

impl HelperPace {
    fn new(active: Arc<AtomicBool>) -> Self {
        Self {
            active,
            every: AtomicU32::new(1),
            ticks: AtomicU64::new(0),
        }
    }

    fn set(&self, every: u32) {
        self.every.store(every.max(1), Ordering::Release);
    }

    /// Whether capture skips this frame. Counts every frame it is asked
    /// about, so the first frame after a change is always kept.
    pub(crate) fn skip(&self) -> bool {
        if self.active.load(Ordering::Acquire) {
            return false;
        }
        let every = u64::from(self.every.load(Ordering::Acquire));
        let tick = self.ticks.fetch_add(1, Ordering::AcqRel);
        every > 1 && tick % every != 0
    }

    /// Like [`skip`](Self::skip), but never for a standby that holds its
    /// buffers. Holding costs the producer nothing, and a damage-driven
    /// stream (GNOME) may send a change only once, so a skipped frame could
    /// leave the old screen in the recording after a promotion.
    pub(crate) fn skip_unless_holding(&self, holding: bool) -> bool {
        !holding && self.skip()
    }
}

/// A frame copied out of a ring: its memory and its share of the budget.
struct CopiedSlot {
    ptr: *mut u8,
    layout: std::alloc::Layout,
    _ticket: CopyTicket,
}

impl Drop for CopiedSlot {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `alloc` with `layout`, freed once.
        unsafe { std::alloc::dealloc(self.ptr, self.layout) };
    }
}

unsafe extern "C" fn free_copied(opaque: *mut libc::c_void, _data: *mut u8) {
    if !opaque.is_null() {
        // SAFETY: `opaque` is the Box<CopiedSlot> from `copy_counted`, freed once.
        drop(unsafe { Box::from_raw(opaque.cast::<CopiedSlot>()) });
    }
}

/// A slot the recording holds; dropping it gives the slot back.
struct Lease {
    _map: Arc<Mapping>,
    link: Arc<Link>,
    slot: u32,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.link.release(self.slot);
    }
}

unsafe extern "C" fn release_lease(opaque: *mut libc::c_void, _data: *mut u8) {
    if !opaque.is_null() {
        // SAFETY: `opaque` is the Box<Lease> from `RingView::wrap`, freed once.
        drop(unsafe { Box::from_raw(opaque.cast::<Lease>()) });
    }
}

/// A helper's hold on a slot it is filling; frees the slot unless it was
/// sent first.
struct FillLease {
    ring: Arc<RingWriter>,
    index: usize,
    filling: u32,
}

impl Drop for FillLease {
    fn drop(&mut self) {
        self.ring.abandon(self.index, self.filling);
    }
}

unsafe extern "C" fn end_fill(opaque: *mut libc::c_void, _data: *mut u8) {
    if !opaque.is_null() {
        // SAFETY: `opaque` is the Box<FillLease> from `wrap_for_filling`, freed once.
        drop(unsafe { Box::from_raw(opaque.cast::<FillLease>()) });
    }
}

/// Frames that live in a capture helper's shared ring, so capture code can
/// write a frame where the recording reads it instead of copying it there.
#[derive(Default)]
pub(crate) struct SlotFrames {
    current: Mutex<Option<Arc<RingWriter>>>,
}

/// A free slot of a helper's ring, taken for someone else (the X server) to
/// write a frame into.
pub(crate) struct RingTarget {
    /// The slot as a frame; dropping it unsent frees the slot.
    pub(crate) frame: ffmpeg::frame::Video,
    pub(crate) generation: u32,
    /// Where the first plane starts in the ring's memfd.
    pub(crate) offset: u32,
    pub(crate) linesize: usize,
    /// The tag of what the slot held before it was taken (0: unknown).
    pub(crate) held: u64,
    index: usize,
    ring: Arc<RingWriter>,
}

impl RingTarget {
    /// The ring's memfd, to share.
    pub(crate) fn fd(&self) -> io::Result<OwnedFd> {
        self.ring.fd.try_clone()
    }

    /// Tags what the slot now holds, once its pixels are written.
    pub(crate) fn set_held(&self, tag: u64) {
        self.ring.contents[self.index].store(tag, Ordering::Release);
    }
}

impl SlotFrames {
    /// An empty frame in a free slot of the current ring, if the ring holds
    /// frames of this shape and has a free slot.
    pub(crate) fn frame(
        &self,
        pixel: ffmpeg::format::Pixel,
        width: u32,
        height: u32,
    ) -> Option<ffmpeg::frame::Video> {
        self.frame_in_ring(pixel, width, height)
            .map(|target| target.frame)
    }

    /// Like [`Self::frame`], with where the slot lies in the ring.
    pub(crate) fn frame_in_ring(
        &self,
        pixel: ffmpeg::format::Pixel,
        width: u32,
        height: u32,
    ) -> Option<RingTarget> {
        let ring = self
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let header = &ring.header;
        if header.width != width
            || header.height != height
            || pixel_name(pixel).ok()?.as_bytes() != header.name_bytes()
        {
            return None;
        }
        let offset = u32::try_from(header.offset[0] as usize).ok()?;
        let (index, filling, held) = ring.acquire()?;
        let frame = ring.wrap_for_filling(index, filling)?;
        Some(RingTarget {
            frame,
            generation: header.generation,
            offset: u32::try_from(header.slot_start(index))
                .ok()?
                .checked_add(offset)?,
            linesize: header.linesize[0] as usize,
            held,
            index,
            ring: ring.clone(),
        })
    }

    fn set_current(&self, ring: Arc<RingWriter>) {
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = Some(ring);
    }
}

/// Writes on a Unix socket, attaching `pending` to the next write.
struct FdWriter<'a> {
    socket: &'a UnixStream,
    pending: Option<RawFd>,
}

impl Write for FdWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(fd) = self.pending.take() else {
            return (&*self.socket).write(buf);
        };
        let written = send_with_fd(self.socket, buf, fd);
        if written.is_err() {
            self.pending = Some(fd);
        }
        written
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn send_with_fd(socket: &UnixStream, buf: &[u8], fd: RawFd) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: buf.as_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    // SAFETY: CMSG_SPACE is a pure size computation.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: zeroed msghdr is a valid empty header.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = space as _;
    // SAFETY: the control buffer holds one cmsg carrying one fd.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&message);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>(), fd);
    }
    loop {
        // SAFETY: `message` points at live buffers for the call.
        let sent = unsafe { libc::sendmsg(socket.as_raw_fd(), &message, libc::MSG_NOSIGNAL) };
        if sent >= 0 {
            return Ok(sent as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Reads a Unix socket and keeps any descriptors that arrive with the bytes.
struct FdReader {
    socket: UnixStream,
    fds: Vec<OwnedFd>,
}

impl Read for FdReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // SAFETY: pure size computation.
        let space = unsafe { libc::CMSG_SPACE((4 * std::mem::size_of::<RawFd>()) as u32) } as usize;
        let mut control = vec![0u8; space];
        // SAFETY: zeroed msghdr is a valid empty header.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = space as _;
        let read = loop {
            // SAFETY: `message` points at live buffers for the call.
            let read = unsafe {
                libc::recvmsg(
                    self.socket.as_raw_fd(),
                    &mut message,
                    libc::MSG_CMSG_CLOEXEC,
                )
            };
            if read >= 0 {
                break read as usize;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        };
        // SAFETY: walking the control messages recvmsg filled in.
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&message);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                    let data = libc::CMSG_DATA(cmsg).cast::<RawFd>();
                    let header = libc::CMSG_LEN(0) as usize;
                    let count = ((*cmsg).cmsg_len as usize - header) / std::mem::size_of::<RawFd>();
                    for index in 0..count {
                        let fd = std::ptr::read_unaligned(data.add(index));
                        self.fds.push(OwnedFd::from_raw_fd(fd));
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&message, cmsg);
            }
        }
        Ok(read)
    }
}

const CURSOR_HAS_POSITION: u8 = 1;
const CURSOR_HAS_IMAGE: u8 = 2;
const MAX_CURSOR_BYTES: usize = 4 * 512 * 512;

fn write_cursor_sample(out: &mut impl Write, sample: &WaylandCursorSample) -> io::Result<()> {
    let mut body = Vec::with_capacity(64);
    body.extend_from_slice(&instant_to_ns(sample.at).to_le_bytes());
    let mut flags = 0u8;
    if sample.position.is_some() {
        flags |= CURSOR_HAS_POSITION;
    }
    if sample.image.is_some() {
        flags |= CURSOR_HAS_IMAGE;
    }
    body.push(flags);
    let (x, y) = sample.position.unwrap_or_default();
    body.extend_from_slice(&x.to_le_bytes());
    body.extend_from_slice(&y.to_le_bytes());
    if let Some(image) = &sample.image {
        body.extend_from_slice(&image.width.to_le_bytes());
        body.extend_from_slice(&image.height.to_le_bytes());
        body.extend_from_slice(&image.hotspot.0.to_le_bytes());
        body.extend_from_slice(&image.hotspot.1.to_le_bytes());
        body.extend_from_slice(&image.rgba);
    }
    out.write_all(&(body.len() as u32).to_le_bytes())?;
    out.write_all(&body)
}

fn read_cursor_sample(input: &mut impl Read) -> io::Result<Option<WaylandCursorSample>> {
    let mut len = [0u8; 4];
    match input.read_exact(&mut len) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let len = u32::from_le_bytes(len) as usize;
    if !(25..=MAX_CURSOR_BYTES + 64).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad cursor sample",
        ));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    let u64_at = |at: usize| u64::from_le_bytes(body[at..at + 8].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(body[at..at + 8].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(body[at..at + 4].try_into().unwrap());
    let flags = body[8];
    let position = (flags & CURSOR_HAS_POSITION != 0).then(|| (f64_at(9), f64_at(17)));
    let image = if flags & CURSOR_HAS_IMAGE != 0 {
        if len < 49 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short cursor image",
            ));
        }
        let width = u32_at(25);
        let height = u32_at(29);
        let rgba = body[49..].to_vec();
        if rgba.len() != width as usize * height as usize * 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cursor image size",
            ));
        }
        Some(WaylandCursorImage {
            width,
            height,
            rgba,
            hotspot: (f64_at(33), f64_at(41)),
        })
    } else {
        None
    };
    Ok(Some(WaylandCursorSample {
        at: ns_to_instant(u64_at(0)),
        position,
        image,
    }))
}

// ---------------------------------------------------------------------------
// The helper process.

/// Runs the capture helper and exits when the app was started as one.
pub fn run_helper_if_requested() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(HELPER_ARG)) {
        return;
    }
    let code = match helper_main() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Cap capture helper: {error:#}");
            1
        }
    };
    std::process::exit(code);
}

/// Frames from capture waiting for the helper loop. When the loop falls
/// behind (the recording stopped reading), the oldest go, so a stuck app
/// cannot make a helper hold frames without end.
const FRAME_QUEUE_DEPTH: usize = 4;

struct FrameQueue<T> {
    frames: Mutex<std::collections::VecDeque<T>>,
    dropped: AtomicU64,
}

impl<T> FrameQueue<T> {
    fn new() -> Self {
        Self {
            frames: Mutex::new(std::collections::VecDeque::with_capacity(FRAME_QUEUE_DEPTH)),
            dropped: AtomicU64::new(0),
        }
    }

    /// Queues a frame, dropping the oldest when full. `true` when the queue
    /// was empty, so the loop needs a wake-up.
    fn push(&self, frame: T) -> bool {
        let mut frames = self.frames.lock().unwrap_or_else(|e| e.into_inner());
        let was_empty = frames.is_empty();
        if frames.len() >= FRAME_QUEUE_DEPTH {
            frames.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        frames.push_back(frame);
        was_empty
    }

    fn pop(&self) -> Option<T> {
        self.frames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }
}

/// How long a helper waits on a recording that stopped reading its socket
/// before it gives up and exits.
const HELPER_SEND_TIMEOUT: Duration = Duration::from_secs(2);

enum HelperEvent {
    /// Frames are waiting in the frame queue.
    Frames,
    /// The standby's capture holds a frame (monotonic ns) without copying it.
    Held(u64),
    Control(PipelineMessage),
    ControlClosed,
    CaptureDone(anyhow::Result<()>),
}

fn helper_main() -> anyhow::Result<()> {
    // Capture allocates a frame-sized buffer for every frame. Keep freed
    // buffers in the heap for reuse instead of mapping and zeroing fresh
    // pages each time. This process only captures, so the cap is harmless.
    // SAFETY: mallopt only changes allocator tuning.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 << 20);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 512 << 20);
    }
    let spec: HelperSpec =
        serde_json::from_str(&std::env::var(SPEC_ENV).context("missing helper spec")?)
            .context("read helper spec")?;
    // SAFETY: the recording passes the control socket as fd 3.
    let control = unsafe { UnixStream::from_raw_fd(CONTROL_FD) };
    control
        .set_write_timeout(Some(HELPER_SEND_TIMEOUT))
        .context("set the control socket's send timeout")?;
    let video = spec.video.info()?;
    let (events_tx, events) = std::sync::mpsc::channel::<HelperEvent>();
    let stop = CancellationToken::new();
    let active = Arc::new(AtomicBool::new(false));
    // Stamped by the capture side; heartbeats stop when it goes stale, so a
    // stuck capture loop goes quiet. Zero until capture starts.
    let liveness = Arc::new(AtomicU64::new(0));

    {
        let mut reader = control.try_clone()?;
        let events_tx = events_tx.clone();
        std::thread::Builder::new()
            .name("helper-control".into())
            .spawn(move || {
                loop {
                    match standby::read_message::<_, PipelineMessage>(&mut reader) {
                        Ok(Some(message)) => {
                            if events_tx.send(HelperEvent::Control(message)).is_err() {
                                return;
                            }
                        }
                        Ok(None) | Err(_) => {
                            let _ = events_tx.send(HelperEvent::ControlClosed);
                            return;
                        }
                    }
                }
            })?;
    }

    let (video_tx, mut video_rx) = mpsc::channel::<FFmpegVideoFrame>(2);
    let slot_frames = Arc::new(SlotFrames::default());
    let ring_depth = standby::ring_depth(spec.source.fps());
    let pace = Arc::new(HelperPace::new(active.clone()));
    let hold = matches!(spec.source, SourceSpec::Wayland { .. }).then(|| {
        let events_tx = std::sync::Mutex::new(events_tx.clone());
        Arc::new(screen_capture::HeldPipewireFrames::new(
            Box::new(move |timestamp_ns| {
                let _ = events_tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send(HelperEvent::Held(timestamp_ns));
            }),
            ring_depth,
        ))
    });
    let (health_tx, health_rx) = tokio::sync::mpsc::channel(64);
    std::thread::Builder::new()
        .name("helper-health".into())
        .spawn(move || {
            let mut health_rx = health_rx;
            while health_rx.blocking_recv().is_some() {}
        })?;

    let capture: Box<dyn FnOnce() -> anyhow::Result<()> + Send> = match spec.source {
        SourceSpec::X11 {
            display_name,
            window_id,
            x,
            y,
            width,
            height,
            fps,
            show_cursor,
        } => {
            let input = X11InputConfig {
                display_name,
                window_id,
                x,
                y,
                width,
                height,
                fps,
                show_cursor,
            };
            let stop = stop.clone();
            let liveness = liveness.clone();
            let slots = slot_frames.clone();
            let pace = pace.clone();
            Box::new(move || {
                screen_capture::capture_x11_for_helper(
                    video,
                    input,
                    video_tx,
                    stop,
                    health_tx,
                    screen_capture::X11HelperCapture {
                        liveness,
                        publish_slots: ring_depth + 4,
                        ring: slots,
                        pace,
                    },
                )
            })
        }
        SourceSpec::Wayland {
            node_id,
            fps,
            crop,
            window,
            memfd_only,
            cursor,
        } => {
            // SAFETY: the recording passes the PipeWire remote as fd 4.
            let fd = unsafe { OwnedFd::from_raw_fd(PIPEWIRE_FD) };
            let cursor = if cursor {
                // SAFETY: the recording passes the cursor socket as fd 5.
                let socket = unsafe { UnixStream::from_raw_fd(CURSOR_FD) };
                Some(spawn_cursor_forwarder(socket, active.clone())?)
            } else {
                None
            };
            let crop_bounds = crop.map(|(x, y, width, height)| {
                CropBounds::new(
                    scap_targets::bounds::PhysicalPosition::new(x, y),
                    scap_targets::bounds::PhysicalSize::new(width, height),
                )
            });
            let stop = stop.clone();
            let liveness = liveness.clone();
            let slots = slot_frames.clone();
            let hold = hold.clone();
            let pace = pace.clone();
            Box::new(move || {
                screen_capture::capture_pipewire_for_helper(
                    video,
                    screen_capture::HelperPipewireInput {
                        fd,
                        node_id,
                        fps,
                        crop_bounds,
                        window,
                        memfd_only,
                        cursor,
                        liveness: Some(liveness),
                        slots: Some(slots),
                        hold,
                        pace: Some(pace),
                    },
                    video_tx,
                    stop,
                    health_tx,
                )
            })
        }
    };

    {
        let events_tx = events_tx.clone();
        std::thread::Builder::new()
            .name("helper-capture".into())
            .spawn(move || {
                let result = capture();
                let _ = events_tx.send(HelperEvent::CaptureDone(result));
            })?;
    }
    let frames = Arc::new(FrameQueue::new());
    {
        let events_tx = events_tx.clone();
        let frames = frames.clone();
        std::thread::Builder::new()
            .name("helper-frames".into())
            .spawn(move || {
                futures::executor::block_on(async {
                    while let Some(frame) = video_rx.next().await {
                        if frames.push(frame) && events_tx.send(HelperEvent::Frames).is_err() {
                            return;
                        }
                    }
                })
            })?;
    }
    drop(events_tx);

    let last_sent = Arc::new(AtomicU64::new(mono_now_ns()));
    let write_lock = Arc::new(Mutex::new(()));
    spawn_heartbeats(
        control.try_clone()?,
        write_lock.clone(),
        last_sent.clone(),
        liveness,
        stop.clone(),
    )?;
    let mut helper = HelperLoop {
        socket: &control,
        rings: HashMap::new(),
        slot_frames: slot_frames.clone(),
        hold,
        pace: pace.clone(),
        frames: frames.clone(),
        current: None,
        kept: Ring::with_depth(ring_depth),
        active: false,
        active_flag: active,
        seq: 0,
        last_sent,
        write_lock,
        generation: 0,
        no_slot: 0,
        in_place: 0,
        kept_frames: 0,
        activated_at: None,
        kept_newest: None,
    };
    helper.send(&HelperMessage::Heartbeat)?;
    let result = helper.run(&events, &stop);
    stop.cancel();
    if trace_promotions() {
        eprintln!(
            "Cap capture helper {}: {} frames sent in place, {} dropped for want of a slot, {} dropped from the frame queue",
            std::process::id(),
            helper.in_place,
            helper.no_slot,
            frames.dropped.load(Ordering::Relaxed)
        );
    }
    result
}

struct HelperLoop<'a> {
    socket: &'a UnixStream,
    rings: HashMap<u32, Arc<RingWriter>>,
    /// The current ring, offered to the capture code to write frames into.
    slot_frames: Arc<SlotFrames>,
    /// A Wayland standby's frames, held in their PipeWire buffers.
    hold: Option<Arc<screen_capture::HeldPipewireFrames>>,
    /// How often the standby's capture keeps a frame.
    pace: Arc<HelperPace>,
    /// Frames from capture, waiting for this loop.
    frames: Arc<FrameQueue<FFmpegVideoFrame>>,
    current: Option<u32>,
    kept: Ring<ffmpeg::frame::Video>,
    active: bool,
    active_flag: Arc<AtomicBool>,
    seq: u64,
    /// When anything last went to the recording (monotonic ns), shared with
    /// the heartbeat thread.
    last_sent: Arc<AtomicU64>,
    /// One message at a time on the socket.
    write_lock: Arc<Mutex<()>>,
    generation: u32,
    no_slot: u64,
    /// Frames sent from the slot the capture code wrote them into.
    in_place: u64,
    kept_frames: u64,
    activated_at: Option<u64>,
    kept_newest: Option<u64>,
}

fn trace_promotions() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("CAP_TRACE_PROMOTIONS").is_some())
}

impl HelperLoop<'_> {
    fn send(&mut self, message: &HelperMessage) -> anyhow::Result<()> {
        self.send_with_fd(message, None)
    }

    fn send_with_fd(&mut self, message: &HelperMessage, fd: Option<RawFd>) -> anyhow::Result<()> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut writer = FdWriter {
            socket: self.socket,
            pending: fd,
        };
        standby::write_message(&mut writer, message).context("write to the recording")?;
        self.last_sent.store(mono_now_ns(), Ordering::Release);
        Ok(())
    }

    fn run(
        &mut self,
        events: &std::sync::mpsc::Receiver<HelperEvent>,
        stop: &CancellationToken,
    ) -> anyhow::Result<()> {
        loop {
            match events.recv_timeout(Duration::from_millis(10)) {
                Ok(HelperEvent::Frames) => {
                    while let Some(frame) = self.frames.pop() {
                        self.frame(frame)?;
                    }
                }
                Ok(HelperEvent::Held(timestamp_ns)) => self.held(timestamp_ns)?,
                Ok(HelperEvent::Control(PipelineMessage::Activate { after_ns })) => {
                    self.activate(after_ns)?
                }
                Ok(HelperEvent::Control(PipelineMessage::Release { slot })) => self.free(slot),
                Ok(HelperEvent::Control(PipelineMessage::Pace { every })) => self.pace.set(every),
                Ok(HelperEvent::Control(PipelineMessage::Stop))
                | Ok(HelperEvent::ControlClosed) => {
                    stop.cancel();
                    let _ = self.send(&HelperMessage::Ended);
                    return Ok(());
                }
                Ok(HelperEvent::CaptureDone(Ok(()))) => {
                    let _ = self.send(&HelperMessage::Ended);
                    return Ok(());
                }
                Ok(HelperEvent::CaptureDone(Err(error))) => {
                    let _ = self.send(&HelperMessage::Failed(format!("{error:#}")));
                    return Err(error);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    fn ring_for(&mut self, frame: &ffmpeg::frame::Video) -> anyhow::Result<u32> {
        if let Some(generation) = self.current
            && self.rings[&generation].header.fits(frame)
        {
            return Ok(generation);
        }
        self.generation += 1;
        let generation = self.generation;
        let ring = Arc::new(RingWriter::new(RingHeader::for_frame(frame, generation)?)?);
        let fd = ring.fd.as_raw_fd();
        self.slot_frames.set_current(ring.clone());
        self.rings.insert(generation, ring);
        let first = self.current.is_none();
        self.current = Some(generation);
        // Frames kept from an older layout stay valid in their own ring.
        self.send_with_fd(
            &HelperMessage::Hello {
                pid: std::process::id(),
                width: frame.width(),
                height: frame.height(),
            },
            Some(fd),
        )
        .context("send the capture ring")?;
        if first {
            self.send(&HelperMessage::Ready)?;
        }
        Ok(generation)
    }

    fn frame(&mut self, frame: FFmpegVideoFrame) -> anyhow::Result<()> {
        let at = match frame.timestamp {
            Timestamp::Instant(at) => at,
            _ => Instant::now(),
        };
        let timestamp_ns = instant_to_ns(at);
        // The first frame sets up the ring and says Ready.
        self.ring_for(&frame.inner)?;
        if self.active {
            if let Some(activated) = self.activated_at.take()
                && trace_promotions()
            {
                let now = mono_now_ns();
                eprintln!(
                    "Cap capture helper {}: first live frame {:.1} ms after activation, captured {:.1} ms before it",
                    std::process::id(),
                    now.saturating_sub(activated) as f64 / 1e6,
                    now.saturating_sub(timestamp_ns) as f64 / 1e6
                );
            }
            return self.send_frame(timestamp_ns, &frame.inner);
        }
        // The standby keeps its newest frames as captured and copies them
        // into shared memory only if it is promoted.
        drop(self.kept.push(timestamp_ns, frame.inner));
        self.kept_newest = Some(timestamp_ns);
        // Lets the recording see a frozen active helper. A new stream's first
        // frame is the picture the compositor sends on connect, not a screen
        // change, so on a still screen it would look like the active froze:
        // it is not reported.
        self.kept_frames += 1;
        if self.kept_frames > 1 {
            self.send(&HelperMessage::Latest { timestamp_ns })?;
        }
        Ok(())
    }

    /// The standby's capture holds a frame uncopied: report it like a kept
    /// frame.
    fn held(&mut self, timestamp_ns: u64) -> anyhow::Result<()> {
        if self.active {
            return Ok(());
        }
        self.kept_newest = Some(self.kept_newest.unwrap_or(0).max(timestamp_ns));
        self.kept_frames += 1;
        if self.kept_frames > 1 {
            self.send(&HelperMessage::Latest { timestamp_ns })?;
        }
        Ok(())
    }

    fn send_frame(
        &mut self,
        timestamp_ns: u64,
        frame: &ffmpeg::frame::Video,
    ) -> anyhow::Result<()> {
        let generation = self.ring_for(frame)?;
        let ring = &self.rings[&generation];
        // A frame the capture code wrote into a slot goes as it is.
        let index = match ring.slot_of(frame) {
            Some(index) if ring.mark_sent(index) => {
                self.in_place += 1;
                index
            }
            _ => {
                let Some((index, _, _)) = ring.acquire() else {
                    self.no_slot += 1;
                    return Ok(());
                };
                ring.write(index, frame);
                ring.mark_sent(index);
                index
            }
        };
        let seq = self.seq;
        self.seq += 1;
        self.send(&HelperMessage::Frame {
            seq,
            timestamp_ns,
            slot: slot_id(generation, index),
        })
    }

    fn activate(&mut self, after_ns: Option<u64>) -> anyhow::Result<()> {
        let received = mono_now_ns();
        self.active = true;
        self.active_flag.store(true, Ordering::Release);
        self.activated_at = Some(received);
        let mut kept = self.kept.len();
        let (mut send, _older) = self.kept.drain_after(after_ns);
        if let Some(hold) = &self.hold {
            let held = hold.activate(after_ns);
            kept += held.len();
            send.extend(held);
            send.sort_by_key(|(timestamp_ns, _)| *timestamp_ns);
        }
        let newest = self.kept_newest.filter(|_| kept > 0);
        let sent = send.len();
        for (timestamp_ns, frame) in send {
            self.send_frame(timestamp_ns, &frame)?;
        }
        if trace_promotions() {
            let ms = |ns: u64| ns as f64 / 1e6;
            eprintln!(
                "Cap capture helper {}: activated at {received}, kept {kept} sent {sent}, newest kept {} ms before, after {} ms before, flush {:.1} ms, PipeWire buffers {}",
                std::process::id(),
                newest.map_or("none".into(), |n| format!(
                    "{:.1}",
                    ms(received.saturating_sub(n))
                )),
                after_ns.map_or("none".into(), |n| format!(
                    "{:.1}",
                    ms(received.saturating_sub(n))
                )),
                ms(mono_now_ns().saturating_sub(received)),
                self.hold
                    .as_ref()
                    .map_or("none".into(), |hold| hold.buffer_count().to_string())
            );
        }
        Ok(())
    }

    fn free(&mut self, slot: u32) {
        let (generation, index) = split_slot(slot);
        if let Some(ring) = self.rings.get(&generation)
            && index < SLOTS
        {
            ring.release(index);
            if Some(generation) != self.current && ring.all_free() {
                self.rings.remove(&generation);
            }
        }
    }
}

/// Capture counts as stuck once it has not ticked for this long. A busy
/// machine can hold a working capture thread back well past `SILENT_AFTER`,
/// so heartbeats only stop for a capture that is clearly not running; a
/// frozen helper process goes silent at once either way.
const CAPTURE_STUCK_AFTER: Duration = Duration::from_millis(250);

/// Reports in every `HEARTBEAT_INTERVAL` when nothing else went out, from
/// its own thread so copying a frame never delays it, and only while the
/// capture side stamps `liveness`: a stuck capture goes quiet.
fn spawn_heartbeats(
    socket: UnixStream,
    write_lock: Arc<Mutex<()>>,
    last_sent: Arc<AtomicU64>,
    liveness: Arc<AtomicU64>,
    stop: CancellationToken,
) -> anyhow::Result<()> {
    let interval = HEARTBEAT_INTERVAL.as_nanos() as u64;
    std::thread::Builder::new()
        .name("helper-heartbeat".into())
        .spawn(move || {
            let mut socket = socket;
            while !stop.is_cancelled() {
                std::thread::sleep(HEARTBEAT_INTERVAL / 4);
                let now = mono_now_ns();
                let tick = liveness.load(Ordering::Acquire);
                let capture_alive =
                    tick == 0 || now.saturating_sub(tick) < CAPTURE_STUCK_AFTER.as_nanos() as u64;
                if !capture_alive
                    || now.saturating_sub(last_sent.load(Ordering::Acquire)) < interval
                {
                    continue;
                }
                let _guard = write_lock.lock().unwrap_or_else(|e| e.into_inner());
                if standby::write_message(&mut socket, &HelperMessage::Heartbeat).is_err() {
                    return;
                }
                last_sent.store(mono_now_ns(), Ordering::Release);
            }
        })?;
    Ok(())
}

fn spawn_cursor_forwarder(
    socket: UnixStream,
    active: Arc<AtomicBool>,
) -> anyhow::Result<WaylandCursorSender> {
    let (tx, rx) = crate::cursor::wayland::channel();
    std::thread::Builder::new()
        .name("helper-cursor".into())
        .spawn(move || {
            let mut socket = io::BufWriter::new(socket);
            let mut held_image: Option<WaylandCursorImage> = None;
            while let Ok(mut sample) = rx.recv() {
                if !active.load(Ordering::Acquire) {
                    if let Some(image) = sample.image.take() {
                        held_image = Some(image);
                    }
                    continue;
                }
                if sample.image.is_none() {
                    sample.image = held_image.take();
                } else {
                    held_image = None;
                }
                if write_cursor_sample(&mut socket, &sample)
                    .and_then(|()| socket.flush())
                    .is_err()
                {
                    return;
                }
            }
        })?;
    Ok(tx)
}

// ---------------------------------------------------------------------------
// The recording side.

/// What the recording knows about one helper process.
struct Link {
    id: u64,
    writer: Mutex<Option<UnixStream>>,
    held: AtomicUsize,
    /// Stamped by the reader thread as messages arrive, so a recording that
    /// is busy encoding never mistakes its own backlog for a silent helper.
    arrived_ns: AtomicU64,
    /// The newest frame (active) or kept frame (standby) that arrived.
    newest_ns: AtomicU64,
    /// When the last frame arrived (monotonic ns, 0 = none yet). Heartbeats
    /// do not count: an active helper whose grabs keep failing still sends
    /// those.
    last_frame_ns: AtomicU64,
    /// When the recording last activated this helper, and when its first
    /// frame after that arrived (monotonic ns, 0 = not yet).
    activated_ns: AtomicU64,
    first_frame_ns: AtomicU64,
}

impl Link {
    fn arrived(&self, message: &HelperMessage) {
        self.arrived_ns.store(mono_now_ns(), Ordering::Release);
        match message {
            HelperMessage::Frame { timestamp_ns, .. } => {
                self.last_frame_ns
                    .store(self.arrived_ns.load(Ordering::Acquire), Ordering::Release);
                self.newest_ns.fetch_max(*timestamp_ns, Ordering::AcqRel);
                if self.activated_ns.load(Ordering::Acquire) > 0 {
                    let _ = self.first_frame_ns.compare_exchange(
                        0,
                        mono_now_ns(),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
            }
            HelperMessage::Latest { timestamp_ns } => {
                self.newest_ns.fetch_max(*timestamp_ns, Ordering::AcqRel);
            }
            _ => {}
        }
    }

    fn newest(&self) -> Option<u64> {
        Some(self.newest_ns.load(Ordering::Acquire)).filter(|ns| *ns > 0)
    }
}

impl Link {
    fn send(&self, message: &PipelineMessage) -> bool {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let Some(socket) = writer.as_mut() else {
            return false;
        };
        if standby::write_message(socket, message).is_err() {
            *writer = None;
            return false;
        }
        true
    }

    fn release(&self, slot: u32) {
        self.held.fetch_sub(1, Ordering::AcqRel);
        self.send(&PipelineMessage::Release { slot });
    }

    fn close(&self) {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(socket) = writer.take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

struct Helper {
    link: Arc<Link>,
    child: Child,
    rings: HashMap<u32, RingView>,
    dog: Watchdog,
    /// Any message arrived; the watchdog counts only from then, so a slow
    /// process start is not taken for a freeze.
    spoke: bool,
    /// The newest frame a standby holds.
    ready: bool,
    spawned: Instant,
    exited_at: Option<Instant>,
    /// It sent something no well-behaved helper sends (a slot past its
    /// ring): treated as lost.
    broken: bool,
}

impl Helper {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        self.link.close();
    }
}

enum Event {
    Message(u64, HelperMessage),
    Ring(u64, OwnedFd),
    Closed(u64),
}

/// How a helper captures, kept by the recording to start replacements.
pub(crate) enum HelperSource {
    X11(X11InputConfig),
    Wayland {
        input: screen_capture::WaylandInputConfig,
        runtime: tokio::runtime::Handle,
    },
}

impl HelperSource {
    fn fps(&self) -> u32 {
        match self {
            Self::X11(input) => input.fps,
            Self::Wayland { input, .. } => input.fps,
        }
    }

    fn spec(&self, video: &VideoSpec) -> HelperSpec {
        let source = match self {
            Self::X11(input) => SourceSpec::X11 {
                display_name: input.display_name.clone(),
                window_id: input.window_id,
                x: input.x,
                y: input.y,
                width: input.width,
                height: input.height,
                fps: input.fps,
                show_cursor: input.show_cursor,
            },
            Self::Wayland { input, .. } => SourceSpec::Wayland {
                node_id: input.node_id,
                fps: input.fps,
                crop: input.crop_bounds.map(|crop| {
                    (
                        crop.position().x(),
                        crop.position().y(),
                        crop.size().width(),
                        crop.size().height(),
                    )
                }),
                window: input.window,
                memfd_only: input.memfd_only(),
                cursor: input.cursor.is_some(),
            },
        };
        HelperSpec {
            video: video.clone(),
            source,
        }
    }

    fn cursor(&self) -> Option<WaylandCursorSender> {
        match self {
            Self::X11(_) => None,
            Self::Wayland { input, .. } => input.cursor.clone(),
        }
    }
}

/// Counts the recording reports at the end.
#[derive(Default)]
struct Stats {
    started: usize,
    standby_replaced: usize,
    gaps_ms: Vec<f64>,
    forwarded: u64,
    copied: u64,
    /// Frames dropped because the copy budget was spent.
    dropped: u64,
    /// Times the standby was paced.
    paced: usize,
    late: u64,
    stall_switches: usize,
}

struct PendingSwitch {
    kind: &'static str,
    lost_at: Instant,
    last_ns: Option<u64>,
}

pub(crate) struct Protected {
    source: HelperSource,
    video: VideoSpec,
    events_tx: std::sync::mpsc::Sender<Event>,
    events: std::sync::mpsc::Receiver<Event>,
    active_id: Arc<AtomicU64>,
    next_id: u64,
    supervisor: Supervisor,
    gate: Gate,
    stats: Stats,
    copies: Arc<CopyBudget>,
    dead: Vec<Child>,
    /// A PipeWire remote opened ahead of need, so starting a standby never
    /// waits on the portal.
    spare: Arc<Mutex<Vec<OwnedFd>>>,
    refilling: Arc<AtomicBool>,
    /// When the take started: spares are opened only `SPARE_AFTER` later.
    started: Instant,
    calls: Arc<PortalCalls>,
}

/// A call to the portal for a PipeWire remote slower than this puts the
/// portal in its stalled state: no further call for `PORTAL_QUIET`.
const PORTAL_SLOW: Duration = Duration::from_secs(2);
const PORTAL_QUIET: Duration = Duration::from_secs(10);

/// The take's portal calls for PipeWire remotes: one at a time, never piled
/// onto a portal that answers slowly.
#[derive(Default)]
struct PortalCalls {
    one: tokio::sync::Mutex<()>,
    quiet_until: Mutex<Option<Instant>>,
}

impl PortalCalls {
    fn quiet(&self) -> bool {
        self.quiet_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|until| Instant::now() < until)
    }

    /// Runs `open` after any earlier call ended; `None` when it took longer
    /// than `limit`.
    async fn open(
        &self,
        open: impl std::future::Future<Output = anyhow::Result<OwnedFd>>,
        limit: Duration,
    ) -> Option<anyhow::Result<OwnedFd>> {
        let _one = self.one.lock().await;
        let start = Instant::now();
        let opened = tokio::time::timeout(limit, open).await.ok();
        if start.elapsed() > PORTAL_SLOW {
            *self.quiet_until.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Instant::now() + PORTAL_QUIET);
        }
        opened
    }
}

/// How long starting a helper may wait on the portal for a PipeWire remote.
const REMOTE_WAIT: Duration = Duration::from_secs(2);
/// How long opening a spare remote in the background may take.
const SPARE_WAIT: Duration = Duration::from_secs(10);
/// How long Stop waits for killed helpers to end. A helper stuck in the
/// kernel (uninterruptible sleep) ends on SIGKILL only once it leaves it, so
/// Stop leaves such a helper behind instead of hanging on it.
const REAP_LIMIT: Duration = Duration::from_secs(2);

/// Waits until `until` at most for `child` to end. `false`: still running.
fn wait_bounded(child: &mut Child, until: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) => {}
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Reaps killed helpers, waiting at most `REAP_LIMIT` in all.
fn reap_bounded(children: impl IntoIterator<Item = Child>) {
    reap_within(children, REAP_LIMIT);
}

/// Reaps killed helpers, waiting at most `limit` in all. A helper still there
/// is reaped on its own thread once it ends, so it does not stay a zombie for
/// the life of the app.
fn reap_within(children: impl IntoIterator<Item = Child>, limit: Duration) {
    let until = Instant::now() + limit;
    for mut child in children {
        if wait_bounded(&mut child, until) {
            continue;
        }
        let pid = child.id();
        tracing::warn!(
            pid,
            "Capture helper did not end after it was killed; leaving it behind"
        );
        let reaper = std::thread::Builder::new()
            .name("capture-helper-reap".into())
            .spawn(move || {
                let status = child.wait();
                tracing::info!(pid, ?status, "Capture helper left behind has ended");
            });
        if let Err(error) = reaper {
            tracing::warn!(pid, %error, "Capture helper reaper did not start");
        }
    }
}

/// How long after a helper process exits its closed socket may still be on
/// the way.
const EXIT_GRACE: Duration = Duration::from_millis(200);
/// The active and the standby fell quiet together: what they capture
/// stalled (an X server that stopped answering), not a helper. Capture in the
/// app waits in the same request, so both helpers are left to wait it out,
/// with no replacement spent, for up to this long; after it the usual losses
/// apply, so two helpers that really froze still get replaced.
const SHARED_STALL_LIMIT: Duration = Duration::from_secs(20);

/// Whether the helpers stalled together: one of them, either one, is past its
/// watchdog and the other has also been quiet past `SILENT_AFTER`.
fn shared_stall(active_silent_for: Option<Duration>, standby_silent_for: Option<Duration>) -> bool {
    let (Some(first), Some(second)) = (active_silent_for, standby_silent_for) else {
        return false;
    };
    first.max(second) >= standby::HEARTBEAT_TIMEOUT && first.min(second) >= standby::SILENT_AFTER
}

/// When a shared stall ends, the helper that has not spoken yet gets this
/// long to speak before it counts as frozen. Short, so a helper that really
/// froze during the stall is still caught soon.
const STALL_END_GRACE: Duration = Duration::from_millis(300);

/// The arrival time that leaves a helper `STALL_END_GRACE` before its
/// watchdog runs out.
fn stall_end_arrival(now_ns: u64) -> u64 {
    now_ns.saturating_sub((standby::HEARTBEAT_TIMEOUT - STALL_END_GRACE).as_nanos() as u64)
}

/// Gives a helper that already spoke `STALL_END_GRACE` after a shared stall
/// by raising its arrival time to `fresh`, and returns the time its watchdog
/// takes. A helper that has not spoken yet keeps its start budget.
fn stall_end_grace(spoke: bool, arrived_ns: &AtomicU64, fresh: u64) -> Option<u64> {
    spoke.then(|| arrived_ns.fetch_max(fresh, Ordering::AcqRel).max(fresh))
}

/// How long the active has been quiet, for the stall rule. An X11 helper
/// grabs at a fixed rate, so its silence counts from its last frame (it keeps
/// heartbeating while its grabs fail). A Wayland stream sends frames only when
/// the screen changes, so there it counts from its last message.
fn stall_silence(
    steady_frames: bool,
    last_frame_ns: u64,
    now_ns: u64,
    message_silence: Duration,
) -> Duration {
    if !steady_frames || last_frame_ns == 0 {
        message_silence
    } else {
        Duration::from_nanos(now_ns.saturating_sub(last_frame_ns)).max(message_silence)
    }
}

/// A draining helper that sends nothing for this long is stopped.
const DRAIN_LIMIT: Duration = Duration::from_millis(500);
/// At most one stall switch per this long.
const STALL_SWITCH_GAP: Duration = Duration::from_secs(1);
/// How long a recording may go without any capture helper before it
/// captures in the app instead, on the share's own PipeWire remote.
const COLD_GIVE_UP: Duration = Duration::from_secs(2);
/// Spare remotes kept open, and the count below which more are opened.
/// Every remote is a portal call, and xdg-desktop-portal can stall for
/// about 25 s on one (its per-call PipeWire context waits on a D-Bus reply
/// while being torn down); its shortcuts wait behind it. So the pool is one
/// remote, opened only once the take has run `SPARE_AFTER`: a quick Start
/// and Stop makes no call beyond the helpers it starts.
const SPARE_POOL: usize = 1;
const SPARE_LOW: usize = 1;
const SPARE_AFTER: Duration = Duration::from_secs(10);

/// A helper that never says anything for this long did not start.
const SPAWN_TIMEOUT: Duration = Duration::from_secs(10);

impl Protected {
    /// Opens a spare remote in the background when there is none: now when
    /// a helper needs one (`needed`), otherwise once the take has run
    /// `SPARE_AFTER`.
    fn refill(&self, needed: bool) {
        let HelperSource::Wayland { input, runtime } = &self.source else {
            return;
        };
        if (!needed && self.started.elapsed() < SPARE_AFTER) || self.calls.quiet() {
            return;
        }
        let have = self.spare.lock().unwrap_or_else(|e| e.into_inner()).len();
        if have >= SPARE_LOW || self.refilling.swap(true, Ordering::AcqRel) {
            return;
        }
        let opens = (have..SPARE_POOL)
            .map(|_| input.remote_opener())
            .collect::<Vec<_>>();
        let spare = self.spare.clone();
        let refilling = self.refilling.clone();
        let calls = self.calls.clone();
        runtime.spawn(async move {
            for open in opens {
                match calls.open(open, SPARE_WAIT).await {
                    Some(Ok(fd)) => spare.lock().unwrap_or_else(|e| e.into_inner()).push(fd),
                    Some(Err(error)) => {
                        tracing::warn!(%error, "Could not open a spare PipeWire remote");
                        break;
                    }
                    None => {
                        tracing::warn!(
                            "The screen-cast portal did not open a spare PipeWire remote in time"
                        );
                        break;
                    }
                }
            }
            refilling.store(false, Ordering::Release);
        });
    }

    /// A PipeWire remote for a new helper: a spare, or with `wait`, a new
    /// one the portal must give within `REMOTE_WAIT`.
    fn remote(&self, wait: bool) -> anyhow::Result<OwnedFd> {
        let HelperSource::Wayland { input, runtime } = &self.source else {
            bail!("not a Wayland capture");
        };
        let spare = self.spare.lock().unwrap_or_else(|e| e.into_inner()).pop();
        if let Some(fd) = spare {
            self.refill(false);
            return Ok(fd);
        }
        if !wait {
            self.refill(true);
            bail!("no PipeWire remote ready yet");
        }
        if self.calls.quiet() {
            bail!("the screen-cast portal answers slowly; not asking it now");
        }
        // The timer must be made inside the runtime.
        let open = input.remote_opener();
        let calls = self.calls.clone();
        let fd = runtime
            .block_on(async move {
                tokio::time::timeout(REMOTE_WAIT, calls.open(open, REMOTE_WAIT)).await
            })
            .ok()
            .flatten()
            .ok_or_else(|| anyhow!("the screen-cast portal did not answer in time"))??;
        self.refill(false);
        Ok(fd)
    }

    /// Starts a helper. Without `wait` it never blocks on the portal.
    fn spawn(&mut self, wait: bool) -> anyhow::Result<Helper> {
        let id = self.next_id;
        self.next_id += 1;
        let (ours, theirs) = UnixStream::pair().context("create helper socket")?;
        let wayland_fd = match &self.source {
            HelperSource::X11(_) => None,
            HelperSource::Wayland { .. } => Some(
                self.remote(wait)
                    .context("open a PipeWire remote for the capture helper")?,
            ),
        };
        let cursor = self.source.cursor();
        let cursor_pair = if cursor.is_some() {
            Some(UnixStream::pair().context("create helper cursor socket")?)
        } else {
            None
        };
        let spec = serde_json::to_string(&self.source.spec(&self.video))?;
        // The app's own image, even after a package upgrade replaced the file
        // on disk mid-take (current_exe() would then name a deleted or newer
        // binary).
        let exe = std::path::PathBuf::from("/proc/self/exe");
        let mut command = Command::new(exe);
        command
            .arg(HELPER_ARG)
            .env(SPEC_ENV, spec)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let inherit = [
            Some(theirs.as_raw_fd()),
            wayland_fd.as_ref().map(AsRawFd::as_raw_fd),
            cursor_pair.as_ref().map(|(_, theirs)| theirs.as_raw_fd()),
        ];
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                let mut high = [-1; 3];
                for (index, fd) in inherit.iter().enumerate() {
                    if let Some(fd) = fd {
                        let copy = libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, 100);
                        if copy < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        high[index] = copy;
                    }
                }
                for (index, fd) in high.iter().enumerate() {
                    if *fd >= 0 && libc::dup2(*fd, CONTROL_FD + index as RawFd) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().context("start the capture helper")?;
        drop(theirs);
        drop(wayland_fd);
        let link = Arc::new(Link {
            id,
            writer: Mutex::new(Some(ours.try_clone()?)),
            held: AtomicUsize::new(0),
            arrived_ns: AtomicU64::new(0),
            activated_ns: AtomicU64::new(0),
            first_frame_ns: AtomicU64::new(0),
            last_frame_ns: AtomicU64::new(0),
            newest_ns: AtomicU64::new(0),
        });
        {
            let events_tx = self.events_tx.clone();
            let arrivals = link.clone();
            let mut reader = FdReader {
                socket: ours,
                fds: Vec::new(),
            };
            std::thread::Builder::new()
                .name("capture-helper-reader".into())
                .spawn(move || {
                    loop {
                        match standby::read_message::<_, HelperMessage>(&mut reader) {
                            Ok(Some(message)) => {
                                arrivals.arrived(&message);
                                if matches!(message, HelperMessage::Hello { .. })
                                    && let Some(fd) = reader.fds.pop()
                                    && events_tx.send(Event::Ring(id, fd)).is_err()
                                {
                                    return;
                                }
                                reader.fds.clear();
                                if events_tx.send(Event::Message(id, message)).is_err() {
                                    return;
                                }
                            }
                            Ok(None) | Err(_) => {
                                let _ = events_tx.send(Event::Closed(id));
                                return;
                            }
                        }
                    }
                })?;
        }
        if let (Some((ours, theirs)), Some(cursor)) = (cursor_pair, cursor) {
            drop(theirs);
            let active_id = self.active_id.clone();
            std::thread::Builder::new()
                .name("capture-helper-cursor".into())
                .spawn(move || {
                    let mut reader = io::BufReader::new(ours);
                    while let Ok(Some(sample)) = read_cursor_sample(&mut reader) {
                        if active_id.load(Ordering::Acquire) == id && cursor.send(sample).is_err() {
                            return;
                        }
                    }
                })?;
        }
        self.stats.started += 1;
        let now = Instant::now();
        let helper = Helper {
            link,
            child,
            rings: HashMap::new(),
            dog: Watchdog::new(now),
            spoke: false,
            ready: false,
            spawned: now,
            exited_at: None,
            broken: false,
        };
        tracing::info!("Capture helper {} started, pid {}", id, helper.pid());
        Ok(helper)
    }

    fn activate(&self, helper: &Helper, after_ns: Option<u64>) {
        helper.link.first_frame_ns.store(0, Ordering::Release);
        let at = mono_now_ns();
        helper.link.activated_ns.store(at, Ordering::Release);
        self.active_id.store(helper.link.id, Ordering::Release);
        helper.link.send(&PipelineMessage::Activate { after_ns });
        tracing::info!(
            "Capture helper {} active, pid {}, at {at}",
            helper.link.id,
            helper.pid()
        );
    }

    fn retire(&mut self, mut helper: Helper) {
        helper.kill();
        self.dead.push(helper.child);
    }

    fn reap(&mut self) {
        self.dead
            .retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_)) | Err(_)));
    }
}

/// Captures through two helpers until `stop_token` fires. When the first
/// helper cannot start, hands the source to `fallback`, which captures in
/// the app as before.
pub(crate) fn run(
    source: HelperSource,
    info: VideoInfo,
    mut video_tx: mpsc::Sender<FFmpegVideoFrame>,
    stop_token: CancellationToken,
    health_tx: output_pipeline::HealthSender,
    fallback: impl FnOnce(HelperSource, mpsc::Sender<FFmpegVideoFrame>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let video = match VideoSpec::new(info) {
        Ok(video) => video,
        Err(error) => {
            tracing::warn!(%error, "Capture helpers cannot take this format; capturing in the app");
            return fallback(source, video_tx);
        }
    };
    let (events_tx, events) = std::sync::mpsc::channel();
    let mut protected = Protected {
        source,
        video,
        events_tx,
        events,
        active_id: Arc::new(AtomicU64::new(0)),
        next_id: 1,
        supervisor: Supervisor::default(),
        gate: Gate::default(),
        stats: Stats::default(),
        copies: Arc::new(CopyBudget::default()),
        dead: Vec::new(),
        spare: Arc::new(Mutex::new(Vec::new())),
        refilling: Arc::new(AtomicBool::new(false)),
        started: Instant::now(),
        calls: Arc::default(),
    };
    let copy_depth = standby::ring_depth(protected.source.fps());
    let steady_frames = matches!(protected.source, HelperSource::X11(_));
    if let HelperSource::Wayland { input, .. } = &protected.source {
        input.finish_close_on_timeout();
    }
    let first = match protected.spawn(true) {
        Ok(helper) => helper,
        Err(error) => {
            tracing::warn!(%error, "Capture helper could not start; capturing in the app");
            return fallback(protected.source, video_tx);
        }
    };
    protected.activate(&first, None);
    let mut active = Some(first);
    let mut standby_retry: Option<Instant> = None;
    let mut standby = match protected.spawn(false) {
        Ok(helper) => {
            tracing::info!(
                "Capture helper {} standby, pid {}",
                helper.link.id,
                helper.pid()
            );
            Some(helper)
        }
        Err(error) => {
            tracing::info!(%error, "Standby capture helper not started yet");
            standby_retry = Some(Instant::now() + Duration::from_millis(100));
            None
        }
    };
    let mut pending: Option<PendingSwitch> = None;
    // Make-before-break: after a stall switch the old active keeps feeding
    // the Gate until the new active's first frame arrives, so a switch away
    // from a helper that was only slow loses nothing.
    let mut draining: Option<Helper> = None;
    // The standby is paced while frames pile up for the encoder, so its
    // capture stops competing with it; what it was last told, per helper.
    let mut pacer = standby::PaceControl::default();
    let mut stalled_together: Option<Instant> = None;
    let mut pace_told: (u64, u32) = (0, 1);
    // Stall switches happen while the old active still runs (a busy machine
    // can delay a live helper past the rule): they are rate-limited instead
    // of spending the replacement budget.
    let mut last_stall_switch: Option<Instant> = None;
    // No active helper since: a cold restart is waiting for the portal.
    let mut cold_since: Option<Instant> = None;
    let mut cold_retry: Option<Instant> = None;
    let mut first_spoke = false;
    let result = loop {
        if stop_token.is_cancelled() {
            break Ok(());
        }
        let event = protected.events.recv_timeout(Duration::from_millis(10));
        let now = Instant::now();
        let mut lost_active: Option<&'static str> = None;
        let mut lost_standby = false;
        // The new active delivered (handover) or the old one gave out.
        let mut handover = false;
        let mut drain_over = false;
        match event {
            Ok(Event::Ring(id, fd)) => {
                let is_active = active.as_ref().is_some_and(|helper| helper.link.id == id);
                let helper = [active.as_mut(), standby.as_mut(), draining.as_mut()]
                    .into_iter()
                    .flatten()
                    .find(|helper| helper.link.id == id);
                if let Some(helper) = helper {
                    match RingView::open(fd) {
                        Ok(view) => {
                            helper.rings.insert(view.header.generation, view);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Capture helper ring is unusable");
                            if is_active {
                                lost_active = Some("bad ring");
                            } else {
                                lost_standby = true;
                            }
                        }
                    }
                }
            }
            Ok(Event::Message(id, message)) => {
                let is_active = active.as_ref().is_some_and(|helper| helper.link.id == id);
                let is_draining = draining.as_ref().is_some_and(|helper| helper.link.id == id);
                let helper = [active.as_mut(), standby.as_mut(), draining.as_mut()]
                    .into_iter()
                    .flatten()
                    .find(|helper| helper.link.id == id);
                let Some(helper) = helper else {
                    if let HelperMessage::Frame { .. } = message {
                        protected.stats.late += 1;
                    }
                    continue;
                };
                helper.dog.seen(now);
                helper.spoke = true;
                if is_active {
                    first_spoke = true;
                }
                match message {
                    HelperMessage::Hello { .. } | HelperMessage::Heartbeat => {}
                    HelperMessage::Ready => helper.ready = true,
                    HelperMessage::Latest { .. } => {}
                    HelperMessage::Frame {
                        timestamp_ns, slot, ..
                    } => {
                        helper.link.held.fetch_add(1, Ordering::AcqRel);
                        let link = helper.link.clone();
                        if !(is_active || is_draining) || !protected.gate.accept(timestamp_ns) {
                            link.release(slot);
                            continue;
                        }
                        if is_active {
                            handover = true;
                        }
                        let (generation, index) = split_slot(slot);
                        if helper
                            .rings
                            .get(&generation)
                            .is_some_and(|view| index >= view.header.slots as usize)
                        {
                            tracing::warn!(
                                "Capture helper {id} sent slot {index}, past its ring; treating it as lost"
                            );
                            link.release(slot);
                            helper.broken = true;
                            continue;
                        }
                        let Some(view) = helper.rings.get(&generation) else {
                            link.release(slot);
                            continue;
                        };
                        let frame = if link.held.load(Ordering::Acquire) > MAX_HELD {
                            let limit = copy_budget_bytes(view.header.slot_size, copy_depth);
                            let copy = view.copy_counted(index, &protected.copies, limit);
                            link.release(slot);
                            let Some(frame) = copy else {
                                protected.stats.dropped += 1;
                                continue;
                            };
                            protected.stats.copied += 1;
                            frame
                        } else {
                            let lease = Lease {
                                _map: view.map.clone(),
                                link,
                                slot,
                            };
                            match view.wrap(index, lease) {
                                Ok(frame) => frame,
                                Err(error) => {
                                    tracing::warn!(%error, "Could not wrap a capture slot");
                                    continue;
                                }
                            }
                        };
                        if is_active && let Some(switch) = pending.take() {
                            let gap_ms = switch
                                .last_ns
                                .map(|last| timestamp_ns.saturating_sub(last) as f64 / 1e6);
                            if let Some(gap_ms) = gap_ms {
                                protected.stats.gaps_ms.push(gap_ms);
                            }
                            let activated = helper.link.activated_ns.load(Ordering::Acquire);
                            let arrived = helper.link.first_frame_ns.load(Ordering::Acquire);
                            let arrived_ms = (activated > 0 && arrived >= activated)
                                .then(|| (arrived - activated) as f64 / 1e6);
                            tracing::info!(
                                "Capture helper switch ({}): frame gap {} ms, first frame {:.1} ms after the loss, arrived {} ms after activation",
                                switch.kind,
                                gap_ms.map_or("unknown".to_string(), |gap| format!("{gap:.1}")),
                                switch.lost_at.elapsed().as_secs_f64() * 1e3,
                                arrived_ms.map_or("unknown".to_string(), |ms| format!("{ms:.1}"))
                            );
                        }
                        protected.stats.forwarded += 1;
                        match send_with_stall_budget_futures(
                            &mut video_tx,
                            FFmpegVideoFrame {
                                inner: frame,
                                timestamp: Timestamp::Instant(ns_to_instant(timestamp_ns)),
                            },
                            "linux-screen-video",
                            &health_tx,
                        ) {
                            StallSendOutcome::Sent | StallSendOutcome::StalledAndDropped { .. } => {
                            }
                            StallSendOutcome::Disconnected => break Ok(()),
                        }
                    }
                    HelperMessage::Failed(_) | HelperMessage::Ended if is_draining => {
                        drain_over = true;
                    }
                    HelperMessage::Failed(error) => {
                        if is_active {
                            // The source failed (window closed, sharing ended,
                            // permission gone): end the capture as in process.
                            tracing::warn!(%error, "Capture helper reported a capture failure");
                            break Err(anyhow!(error));
                        }
                        tracing::warn!(%error, "Standby capture helper failed");
                        lost_standby = true;
                    }
                    HelperMessage::Ended => {
                        if is_active {
                            lost_active = Some("ended");
                        } else {
                            lost_standby = true;
                        }
                    }
                }
            }
            Ok(Event::Closed(id)) => {
                if draining.as_ref().is_some_and(|helper| helper.link.id == id) {
                    if let Some(old) = draining.take() {
                        protected.retire(old);
                    }
                } else if active.as_ref().is_some_and(|helper| helper.link.id == id) {
                    lost_active = Some("exited");
                } else if standby.as_ref().is_some_and(|helper| helper.link.id == id) {
                    lost_standby = true;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
        }

        // Silence counts from when messages arrived, not from when this
        // loop got to them.
        for helper in [active.as_mut(), standby.as_mut(), draining.as_mut()]
            .into_iter()
            .flatten()
        {
            let arrived = helper.link.arrived_ns.load(Ordering::Acquire);
            if arrived > 0 {
                helper.dog.seen(ns_to_instant(arrived));
                helper.spoke = true;
            }
        }
        // Frames waiting for the encoder: slots the recording holds plus
        // frames copied out of the rings.
        let backlog = active
            .as_ref()
            .map_or(0, |helper| helper.link.held.load(Ordering::Acquire))
            + protected.copies.frames();
        if let Some(every) = pacer.update(backlog) {
            tracing::info!(every, backlog, "Capture helper standby pace");
            protected.stats.paced += usize::from(every > 1);
        }
        if let Some(helper) = standby.as_ref() {
            let want = pacer.current();
            let told = if pace_told.0 == helper.link.id {
                pace_told.1
            } else {
                1
            };
            if want != told {
                helper.link.send(&PipelineMessage::Pace { every: want });
            }
            pace_told = (helper.link.id, want);
        }
        if (handover
            || drain_over
            || draining
                .as_ref()
                .is_some_and(|old| old.dog.silent_for(now) >= DRAIN_LIMIT))
            && let Some(old) = draining.take()
        {
            if handover {
                tracing::info!("Capture helper {} handed over", old.link.id);
            }
            protected.retire(old);
        }
        let unhealthy = |helper: &mut Helper| -> Option<&'static str> {
            // A helper that exits says why first; its socket closing (Closed)
            // comes after that message. The process exit alone counts only
            // once its last messages had time to arrive.
            if matches!(helper.child.try_wait(), Ok(Some(_))) {
                helper.exited_at.get_or_insert(now);
            }
            if helper.broken {
                Some("broken")
            } else if helper
                .exited_at
                .is_some_and(|at| now.duration_since(at) >= EXIT_GRACE)
            {
                Some("exited")
            } else if helper.spoke && helper.dog.expired(now) {
                Some("frozen")
            } else if !helper.spoke && now.duration_since(helper.spawned) > SPAWN_TIMEOUT {
                Some("silent")
            } else {
                None
            }
        };
        let quiet_together = shared_stall(
            active
                .as_ref()
                .filter(|helper| helper.spoke)
                .map(|helper| helper.dog.silent_for(now)),
            standby
                .as_ref()
                .filter(|helper| helper.spoke)
                .map(|helper| helper.dog.silent_for(now)),
        );
        match (quiet_together, stalled_together) {
            (true, None) => {
                tracing::warn!("Capture helpers stalled together; waiting for the screen source");
                stalled_together = Some(now);
            }
            (false, Some(since)) => {
                tracing::info!(
                    "Capture helpers came back after a shared stall of {} ms",
                    now.duration_since(since).as_millis()
                );
                stalled_together = None;
                // Both waited on the same source. The one that has not spoken
                // yet gets `STALL_END_GRACE` to speak instead of being lost
                // now, and neither counts as stalled behind the other just
                // yet. The window goes into the arrival time, which every
                // tick copies into the watchdog.
                let fresh = stall_end_arrival(mono_now_ns());
                for helper in active.iter_mut().chain(standby.iter_mut()) {
                    if let Some(arrived) =
                        stall_end_grace(helper.spoke, &helper.link.arrived_ns, fresh)
                    {
                        helper.dog.seen(ns_to_instant(arrived));
                    }
                }
                last_stall_switch = Some(now);
            }
            _ => {}
        }
        let waiting_out =
            stalled_together.is_some_and(|since| now.duration_since(since) < SHARED_STALL_LIMIT);
        let lost_unless_waiting =
            |kind: Option<&'static str>| kind.filter(|kind| !(waiting_out && *kind == "frozen"));
        if lost_active.is_none()
            && let Some(helper) = active.as_mut()
        {
            lost_active = lost_unless_waiting(unhealthy(helper));
        }
        if !lost_standby && let Some(helper) = standby.as_mut() {
            lost_standby = lost_unless_waiting(unhealthy(helper)).is_some();
        }
        // The standby sees screen changes the active has not delivered: the
        // active is frozen, so promote now instead of waiting for the watchdog.
        if lost_active.is_none()
            && active.is_some()
            && let Some(helper) = standby.as_ref()
            && !lost_standby
            && helper.ready
            && last_stall_switch.is_none_or(|at| now.duration_since(at) >= STALL_SWITCH_GAP)
            && active.as_ref().is_some_and(|active| {
                active_frozen(
                    protected.gate.last().max(active.link.newest()),
                    helper.link.newest(),
                    stall_silence(
                        steady_frames,
                        active.link.last_frame_ns.load(Ordering::Acquire),
                        mono_now_ns(),
                        active.dog.silent_for(now),
                    ),
                )
            })
        {
            let mono = mono_now_ns();
            let age = |ns: Option<u64>| ns.map(|ns| mono.saturating_sub(ns) as f64 / 1e6);
            tracing::warn!(
                "Capture helper stall: active newest frame {:?} ms old, standby newest {:?} ms old, active silent {:?} ms, active held {}",
                age(protected
                    .gate
                    .last()
                    .max(active.as_ref().and_then(|a| a.link.newest()))),
                age(helper.link.newest()),
                active
                    .as_ref()
                    .map(|a| a.dog.silent_for(now).as_secs_f64() * 1e3),
                active
                    .as_ref()
                    .map_or(0, |a| a.link.held.load(Ordering::Acquire)),
            );
            lost_active = Some("stalled");
        }

        if let Some(kind) = lost_active {
            let lost = active.take().expect("active helper");
            if !first_spoke && protected.stats.started <= 2 {
                // The first helper never said anything: helpers cannot run
                // here, so capture in the app as before.
                tracing::warn!("Capture helper did not start ({kind}); capturing in the app");
                protected.retire(lost);
                if let Some(helper) = standby.take() {
                    protected.retire(helper);
                }
                reap_bounded(protected.dead.drain(..));
                return fallback(protected.source, video_tx);
            }
            tracing::warn!(
                "Capture helper {} lost ({kind}), pid {}",
                lost.link.id,
                lost.pid()
            );
            // A standby found lost in this same tick is not promoted.
            let standby_ready =
                !lost_standby && standby.as_ref().is_some_and(|helper| helper.ready);
            if kind == "stalled" && standby_ready {
                if let Some(old) = draining.replace(lost) {
                    protected.retire(old);
                }
            } else {
                protected.retire(lost);
            }
            let decision = if kind == "stalled" && standby_ready {
                last_stall_switch = Some(now);
                protected.stats.stall_switches += 1;
                Decision::Promote
            } else {
                protected.supervisor.active_lost(standby_ready, now)
            };
            match decision {
                Decision::Promote => {
                    let helper = standby.take().expect("ready standby");
                    protected.activate(&helper, protected.gate.last());
                    active = Some(helper);
                    pending = Some(PendingSwitch {
                        kind: "promote",
                        lost_at: now,
                        last_ns: protected.gate.last(),
                    });
                    standby_retry = Some(now);
                }
                Decision::ColdRestart => {
                    match protected.spawn(true) {
                        Ok(helper) => {
                            protected.activate(&helper, protected.gate.last());
                            active = Some(helper);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Capture helper restart waits");
                            cold_since = Some(now);
                            cold_retry = Some(now + Duration::from_millis(250));
                        }
                    }
                    pending = Some(PendingSwitch {
                        kind: "cold restart",
                        lost_at: now,
                        last_ns: protected.gate.last(),
                    });
                    if standby.is_none() {
                        standby_retry = Some(now);
                    }
                }
                Decision::GiveUp => {
                    break Err(anyhow!(
                        "Screen capture stopped: its helper processes kept failing"
                    ));
                }
            }
        }
        if lost_standby && let Some(helper) = standby.take() {
            tracing::warn!(
                "Standby capture helper {} lost, pid {}",
                helper.link.id,
                helper.pid()
            );
            protected.retire(helper);
            if protected.supervisor.standby_lost(now) {
                standby_retry = Some(now);
                protected.stats.standby_replaced += 1;
            } else {
                tracing::warn!("Standby capture helper not replaced: too many replacements");
            }
        }
        if active.is_none()
            && let Some(at) = cold_retry
            && now >= at
        {
            cold_retry = None;
            let ready = standby.as_ref().is_some_and(|helper| helper.ready);
            let restarted = if ready {
                Ok(standby.take().expect("ready standby"))
            } else {
                protected.spawn(false).or_else(|_| protected.spawn(true))
            };
            match restarted {
                Ok(helper) => {
                    protected.activate(&helper, protected.gate.last());
                    active = Some(helper);
                    cold_since = None;
                    standby_retry.get_or_insert(now);
                }
                Err(error) => {
                    if cold_since.is_some_and(|since| now.duration_since(since) > COLD_GIVE_UP) {
                        // The portal gives no PipeWire remote (it can stop
                        // answering under load): the share's own remote still
                        // works, so the recording goes on as without helpers.
                        tracing::warn!(%error, "Capture helpers could not restart; capturing in the app");
                        for helper in [standby.take(), draining.take()].into_iter().flatten() {
                            protected.retire(helper);
                        }
                        reap_bounded(protected.dead.drain(..));
                        return fallback(protected.source, video_tx);
                    }
                    cold_retry = Some(now + Duration::from_millis(250));
                }
            }
        }
        if standby.is_none()
            && let Some(at) = standby_retry
            && now >= at
        {
            standby_retry = None;
            match protected.spawn(false) {
                Ok(helper) => {
                    tracing::info!(
                        "Capture helper {} standby, pid {}",
                        helper.link.id,
                        helper.pid()
                    );
                    standby = Some(helper);
                }
                Err(error) => {
                    tracing::debug!(%error, "Standby capture helper not started yet");
                    standby_retry = Some(now + Duration::from_millis(250));
                }
            }
        }
        protected.refill(false);
        protected.reap();
    };

    // Nothing after the stop point: the frame sender goes first.
    drop(video_tx);
    for helper in [active.as_ref(), standby.as_ref()].into_iter().flatten() {
        helper.link.send(&PipelineMessage::Stop);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    for helper in [active.as_mut(), standby.as_mut()].into_iter().flatten() {
        while Instant::now() < deadline {
            if matches!(helper.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    for helper in [active.take(), standby.take(), draining.take()]
        .into_iter()
        .flatten()
    {
        protected.retire(helper);
    }
    reap_bounded(protected.dead.drain(..));
    let stats = &protected.stats;
    let gaps = stats
        .gaps_ms
        .iter()
        .map(|gap| format!("{gap:.1}"))
        .collect::<Vec<_>>()
        .join(" ");
    tracing::info!(
        "Capture helpers stopped: helpers {}, promotions {}, cold restarts {}, standby replacements {}, frames {}, copied {}, dropped {}, paced {}, late {}, switch gaps ms [{}], stall switches {}",
        stats.started,
        protected.supervisor.promotions(),
        protected.supervisor.cold_restarts(),
        stats.standby_replaced,
        stats.forwarded,
        stats.copied,
        stats.dropped,
        stats.paced,
        stats.late,
        gaps,
        stats.stall_switches
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_frame(format: ffmpeg::format::Pixel, width: u32, height: u32) -> ffmpeg::frame::Video {
        let mut frame = ffmpeg::frame::Video::new(format, width, height);
        for plane in 0..frame.planes() {
            let stride = frame.stride(plane);
            let data = frame.data_mut(plane);
            for (index, byte) in data.iter_mut().enumerate() {
                *byte = ((index / stride) * 7 + (index % stride) + plane) as u8;
            }
        }
        frame
    }

    fn rows_match(a: &ffmpeg::frame::Video, b: &ffmpeg::frame::Video) {
        for plane in 0..a.planes() {
            let row = match a.format() {
                ffmpeg::format::Pixel::NV12 => a.width() as usize,
                _ => a.width() as usize * 4,
            };
            for y in 0..a.plane_height(plane) as usize {
                assert_eq!(
                    &a.data(plane)[y * a.stride(plane)..][..row],
                    &b.data(plane)[y * b.stride(plane)..][..row],
                    "plane {plane} row {y}"
                );
            }
        }
    }

    #[test]
    fn a_slot_round_trips_packed_and_planar_frames() {
        ffmpeg::init().ok();
        for format in [ffmpeg::format::Pixel::BGRZ, ffmpeg::format::Pixel::NV12] {
            let frame = test_frame(format, 98, 54);
            let header = RingHeader::for_frame(&frame, 1).unwrap();
            let writer = RingWriter::new(header).unwrap();
            writer.write(2, &frame);
            let fd = writer.fd.try_clone().unwrap();
            let view = RingView::open(fd).unwrap();
            assert_eq!(view.pixel, format);
            rows_match(&frame, &view.copy(2));
            let link = Arc::new(Link {
                id: 1,
                writer: Mutex::new(None),
                held: AtomicUsize::new(1),
                arrived_ns: AtomicU64::new(0),
                activated_ns: AtomicU64::new(0),
                first_frame_ns: AtomicU64::new(0),
                last_frame_ns: AtomicU64::new(0),
                newest_ns: AtomicU64::new(0),
            });
            let wrapped = view
                .wrap(
                    2,
                    Lease {
                        _map: view.map.clone(),
                        link: link.clone(),
                        slot: slot_id(1, 2),
                    },
                )
                .unwrap();
            rows_match(&frame, &wrapped);
            drop(wrapped);
            assert_eq!(link.held.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn taking_a_slot_clears_what_it_held() {
        ffmpeg::init().ok();
        let format = ffmpeg::format::Pixel::BGRZ;
        let source = test_frame(format, 98, 54);
        let ring = Arc::new(RingWriter::new(RingHeader::for_frame(&source, 1).unwrap()).unwrap());
        let slots = SlotFrames::default();
        slots.set_current(ring.clone());

        let target = slots.frame_in_ring(format, 98, 54).unwrap();
        assert_eq!(target.held, 0, "a new ring holds nothing known");
        target.set_held(7);
        let index = ring.slot_of(&target.frame).unwrap();
        drop(target);

        // The slot comes back with its tag, and taking it clears the tag.
        let again = slots.frame_in_ring(format, 98, 54).unwrap();
        assert_eq!(ring.slot_of(&again.frame), Some(index));
        assert_eq!(again.held, 7);
        drop(again);
        let other = slots.frame(format, 98, 54).unwrap();
        assert_eq!(ring.slot_of(&other), Some(index));
        drop(other);
        let last = slots.frame_in_ring(format, 98, 54).unwrap();
        assert_eq!(
            last.held, 0,
            "a slot taken by other code holds nothing known"
        );
    }

    #[test]
    fn helpers_quiet_together_are_one_shared_stall() {
        let expired = Some(standby::HEARTBEAT_TIMEOUT);
        let quiet = Some(standby::SILENT_AFTER);
        let talking = Some(Duration::from_millis(10));
        assert!(shared_stall(expired, quiet));
        assert!(
            shared_stall(quiet, expired),
            "the standby can run out first"
        );
        assert!(!shared_stall(expired, talking), "standby still talking");
        assert!(!shared_stall(talking, expired), "active still talking");
        assert!(!shared_stall(expired, None), "no standby to compare with");
        assert!(!shared_stall(quiet, quiet), "neither past its watchdog");
    }

    #[test]
    fn a_shared_stall_end_leaves_a_short_grace() {
        let now = Instant::now();
        let mut dog = Watchdog::new(now);
        dog.seen(ns_to_instant(stall_end_arrival(instant_to_ns(now))));
        assert!(!dog.expired(now + (STALL_END_GRACE - Duration::from_millis(5))));
        assert!(dog.expired(now + STALL_END_GRACE + Duration::from_millis(5)));
    }

    #[test]
    fn a_standby_holding_its_buffers_is_never_paced() {
        let pace = HelperPace::new(Arc::new(AtomicBool::new(false)));
        pace.set(3);
        assert!((0..6).all(|_| !pace.skip_unless_holding(true)));
        let skipped = (0..6).filter(|_| pace.skip_unless_holding(false)).count();
        assert_eq!(skipped, 4);
    }

    #[test]
    fn a_helper_left_behind_is_reaped_when_it_ends() {
        let child = Command::new("sleep").arg("0.3").spawn().unwrap();
        let pid = child.id();
        let started = Instant::now();
        reap_within([child], Duration::from_millis(20));
        assert!(started.elapsed() < Duration::from_millis(250));
        let gone = || !std::path::Path::new(&format!("/proc/{pid}")).exists();
        let until = Instant::now() + Duration::from_secs(5);
        while !gone() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(gone(), "the helper was reaped, not left a zombie");
    }

    #[test]
    fn a_helper_that_has_not_spoken_keeps_its_start_budget_after_a_shared_stall() {
        let fresh = 5_000_000_000;
        let unspoken = AtomicU64::new(0);
        assert_eq!(stall_end_grace(false, &unspoken, fresh), None);
        assert_eq!(unspoken.load(Ordering::Acquire), 0, "no arrival is made up");
        let spoke = AtomicU64::new(1_000);
        assert_eq!(stall_end_grace(true, &spoke, fresh), Some(fresh));
        let newer = AtomicU64::new(fresh + 7);
        assert_eq!(stall_end_grace(true, &newer, fresh), Some(fresh + 7));
    }

    #[test]
    fn an_active_that_only_heartbeats_counts_as_silent_for_the_stall_rule() {
        let ms = |ms: u64| ms * 1_000_000;
        // Heartbeats every 20 ms, last frame 300 ms ago.
        let silent = stall_silence(true, ms(1_000), ms(1_300), Duration::from_millis(20));
        assert_eq!(silent, Duration::from_millis(300));
        assert!(active_frozen(Some(ms(1_000)), Some(ms(1_250)), silent));
        // A frame just now: not silent.
        let fresh = stall_silence(true, ms(1_290), ms(1_300), Duration::from_millis(5));
        assert!(!active_frozen(Some(ms(1_290)), Some(ms(1_250)), fresh));
        // Both failing (a resize): the standby is not newer, so no switch.
        assert!(!active_frozen(Some(ms(1_000)), Some(ms(1_000)), silent));
        // No frame yet: the message silence counts.
        assert_eq!(
            stall_silence(true, 0, ms(1_300), Duration::from_millis(15)),
            Duration::from_millis(15)
        );
        // Wayland: frames come only on changes, so the message silence counts.
        assert_eq!(
            stall_silence(false, ms(1_000), ms(1_300), Duration::from_millis(20)),
            Duration::from_millis(20)
        );
    }

    #[test]
    fn reaping_a_helper_that_will_not_end_is_bounded() {
        let mut child = Command::new("sleep").arg("5").spawn().unwrap();
        let started = Instant::now();
        assert!(!wait_bounded(
            &mut child,
            Instant::now() + Duration::from_millis(100)
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
        child.kill().unwrap();
        assert!(wait_bounded(
            &mut child,
            Instant::now() + Duration::from_secs(5)
        ));
    }

    fn sealed_ring_with(header: &RingHeader, len: usize, seal: bool) -> OwnedFd {
        let name = CString::new("cap-test-ring").unwrap();
        // SAFETY: test memfd.
        let fd = unsafe {
            OwnedFd::from_raw_fd(libc::memfd_create(
                name.as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            ))
        };
        // SAFETY: sizing and filling the test memfd.
        unsafe {
            assert_eq!(libc::ftruncate(fd.as_raw_fd(), len as libc::off_t), 0);
            if len >= HEADER_LEN {
                let map = Mapping::new(fd.as_raw_fd(), HEADER_LEN).unwrap();
                std::ptr::write_unaligned(map.ptr.cast::<RingHeader>(), *header);
            }
            if seal {
                assert_eq!(
                    libc::fcntl(
                        fd.as_raw_fd(),
                        libc::F_ADD_SEALS,
                        libc::F_SEAL_SHRINK | libc::F_SEAL_GROW
                    ),
                    0
                );
            }
        }
        fd
    }

    #[test]
    fn a_ring_from_the_helper_is_checked_before_use() {
        ffmpeg::init().ok();
        let frame = test_frame(ffmpeg::format::Pixel::BGRZ, 64, 32);
        let good = RingHeader::for_frame(&frame, 1).unwrap();
        let len = good.total_len();
        assert!(RingView::open(sealed_ring_with(&good, len, true)).is_ok());
        assert!(
            RingView::open(sealed_ring_with(&good, len, false)).is_err(),
            "unsealed"
        );
        assert!(
            RingView::open(sealed_ring_with(&good, 0, true)).is_err(),
            "empty file"
        );
        assert!(
            RingView::open(sealed_ring_with(&good, len - 1, true)).is_err(),
            "too short"
        );
        let mut bad = good;
        bad.slots = 200;
        assert!(
            RingView::open(sealed_ring_with(&bad, len, true)).is_err(),
            "slot count"
        );
        let mut bad = good;
        bad.slot_size = u64::MAX / 4;
        assert!(
            RingView::open(sealed_ring_with(&bad, len, true)).is_err(),
            "size overflow"
        );
        let mut bad = good;
        bad.rows[0] *= 4;
        assert!(
            RingView::open(sealed_ring_with(&bad, len, true)).is_err(),
            "plane past its slot"
        );
        let mut bad = good;
        bad.linesize[0] = -64;
        assert!(
            RingView::open(sealed_ring_with(&bad, len, true)).is_err(),
            "negative rows"
        );
        // The writer seals its rings.
        let writer = RingWriter::new(good).unwrap();
        assert!(RingView::open(writer.fd.try_clone().unwrap()).is_ok());
    }

    #[test]
    fn the_frame_queue_drops_its_oldest_frames() {
        let queue = FrameQueue::<i32>::new();
        assert!(queue.push(0));
        for n in 1..10 {
            assert!(!queue.push(n));
        }
        assert_eq!(
            queue.dropped.load(Ordering::Relaxed),
            10 - FRAME_QUEUE_DEPTH as u64
        );
        let kept: Vec<_> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(
            kept,
            (10 - FRAME_QUEUE_DEPTH as i32..10).collect::<Vec<_>>()
        );
        assert!(queue.push(99), "empty again");
    }

    #[test]
    fn frame_times_never_go_backwards() {
        let start = Instant::now();
        let mut last = 0;
        for step in 0..1000u64 {
            let at = start + Duration::from_micros(step * 17);
            let ns = instant_to_ns(at);
            assert!(ns >= last);
            last = ns;
            assert_eq!(ns_to_instant(ns), at);
        }
    }

    #[test]
    fn capture_code_fills_slots_in_place() {
        ffmpeg::init().ok();
        let format = ffmpeg::format::Pixel::BGRZ;
        let source = test_frame(format, 98, 54);
        let ring = Arc::new(RingWriter::new(RingHeader::for_frame(&source, 1).unwrap()).unwrap());
        let slots = SlotFrames::default();
        assert!(slots.frame(format, 98, 54).is_none(), "no ring yet");
        slots.set_current(ring.clone());
        assert!(slots.frame(format, 96, 54).is_none(), "other shape");
        assert!(slots.frame(ffmpeg::format::Pixel::NV12, 98, 54).is_none());

        // Filled in place, sent, then given back by the recording.
        let mut frame = slots.frame(format, 98, 54).unwrap();
        for y in 0..54 {
            let row = 98 * 4;
            let stride = frame.stride(0);
            frame.data_mut(0)[y * stride..y * stride + row]
                .copy_from_slice(&source.data(0)[y * source.stride(0)..][..row]);
        }
        let index = ring.slot_of(&frame).unwrap();
        assert!(ring.mark_sent(index));
        drop(frame);
        assert!(
            !ring.all_free(),
            "a sent slot stays taken after the frame drops"
        );
        let view = RingView::open(ring.fd.try_clone().unwrap()).unwrap();
        rows_match(&source, &view.copy(index));
        ring.release(index);
        assert!(ring.all_free());

        // Dropped unsent: the slot is free again.
        let kept: Vec<_> = (0..SLOTS)
            .map(|_| slots.frame(format, 98, 54).unwrap())
            .collect();
        assert!(slots.frame(format, 98, 54).is_none(), "ring full");
        assert!(
            ring.slot_of(&source).is_none(),
            "a heap frame is not in the ring"
        );
        drop(kept);
        assert!(ring.all_free());

        // A late give-back of an older use never frees a newer one.
        let first = slots.frame(format, 98, 54).unwrap();
        let index = ring.slot_of(&first).unwrap();
        let filling = ring.states[index].load(Ordering::Acquire);
        drop(first);
        let second = slots.frame(format, 98, 54).unwrap();
        assert_eq!(ring.slot_of(&second), Some(index));
        ring.abandon(index, filling);
        assert!(!ring.all_free());
        drop(second);
        assert!(ring.all_free());
    }

    #[test]
    fn copies_out_of_the_ring_stay_inside_their_budget() {
        ffmpeg::init().ok();
        let source = test_frame(ffmpeg::format::Pixel::BGRZ, 640, 360);
        let header = RingHeader::for_frame(&source, 1).unwrap();
        let writer = RingWriter::new(header).unwrap();
        writer.write(0, &source);
        let view = RingView::open(writer.fd.try_clone().unwrap()).unwrap();
        let budget = Arc::new(CopyBudget::default());
        let per_copy = header.slot_size as usize;
        let mut copies = Vec::new();
        let limit = 4 * per_copy;
        while let Some(copy) = view.copy_counted(0, &budget, limit) {
            copies.push(copy);
        }
        assert_eq!(copies.len(), 4);
        rows_match(&source, &copies[0]);
        drop(copies.pop());
        assert!(
            view.copy_counted(0, &budget, limit).is_some(),
            "a freed copy gives its bytes back"
        );
        let capacity = crate::output_pipeline::get_video_source_channel_capacity();
        let muxer = crate::output_pipeline::get_muxer_buffer_size();
        let depth = standby::ring_depth(60);
        assert_eq!(
            copy_budget_bytes(header.slot_size, depth),
            per_copy * copy_budget_frames(depth)
        );
        for depth in standby::RING_MIN..=RING_MAX {
            assert!(
                copy_budget_frames(depth) + muxer + 2 * slots_in_use(depth)
                    <= capacity.max(copy_budget_frames(depth))
            );
        }
        assert!(
            copy_budget_frames(depth) > capacity.saturating_sub(muxer + 2 * SLOTS),
            "only the slots a take can use come off"
        );
        drop(copies);
        assert!(budget.0.load(Ordering::Acquire) <= per_copy);
    }

    #[test]
    fn a_ring_fd_crosses_the_socket_with_its_message() {
        let (a, b) = UnixStream::pair().unwrap();
        let frame = test_frame(ffmpeg::format::Pixel::BGRZ, 32, 16);
        let writer = RingWriter::new(RingHeader::for_frame(&frame, 3).unwrap()).unwrap();
        let mut out = FdWriter {
            socket: &a,
            pending: Some(writer.fd.as_raw_fd()),
        };
        standby::write_message(
            &mut out,
            &HelperMessage::Hello {
                pid: 1,
                width: 32,
                height: 16,
            },
        )
        .unwrap();
        standby::write_message(&mut out, &HelperMessage::Ready).unwrap();
        let mut reader = FdReader {
            socket: b,
            fds: Vec::new(),
        };
        let hello = standby::read_message::<_, HelperMessage>(&mut reader).unwrap();
        assert!(matches!(
            hello,
            Some(HelperMessage::Hello { width: 32, .. })
        ));
        let fd = reader.fds.pop().expect("ring fd");
        assert_eq!(RingView::open(fd).unwrap().header.generation, 3);
        assert_eq!(
            standby::read_message::<_, HelperMessage>(&mut reader).unwrap(),
            Some(HelperMessage::Ready)
        );
    }

    #[test]
    fn cursor_samples_round_trip() {
        let at = Instant::now();
        let sample = WaylandCursorSample {
            at,
            position: Some((0.25, 0.75)),
            image: Some(WaylandCursorImage {
                width: 2,
                height: 1,
                rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
                hotspot: (1.0, 0.5),
            }),
        };
        let mut bytes = Vec::new();
        write_cursor_sample(&mut bytes, &sample).unwrap();
        write_cursor_sample(
            &mut bytes,
            &WaylandCursorSample {
                at,
                position: None,
                image: None,
            },
        )
        .unwrap();
        let mut input = bytes.as_slice();
        let first = read_cursor_sample(&mut input).unwrap().unwrap();
        assert_eq!(first.position, sample.position);
        assert_eq!(first.image, sample.image);
        assert!(first.at.max(at) - first.at.min(at) < Duration::from_millis(1));
        let second = read_cursor_sample(&mut input).unwrap().unwrap();
        assert_eq!(second.position, None);
        assert_eq!(second.image, None);
        assert!(read_cursor_sample(&mut input).unwrap().is_none());
    }

    #[test]
    fn instants_survive_the_monotonic_round_trip() {
        let at = Instant::now()
            .checked_sub(Duration::from_millis(40))
            .unwrap_or_else(Instant::now);
        let back = ns_to_instant(instant_to_ns(at));
        assert!(back.max(at).duration_since(back.min(at)) < Duration::from_micros(200));
    }

    #[test]
    fn pixel_names_round_trip() {
        for pixel in [
            ffmpeg::format::Pixel::BGRZ,
            ffmpeg::format::Pixel::RGBZ,
            ffmpeg::format::Pixel::NV12,
            ffmpeg::format::Pixel::YUV420P,
        ] {
            assert_eq!(pixel_from_name(&pixel_name(pixel).unwrap()).unwrap(), pixel);
        }
    }
}
