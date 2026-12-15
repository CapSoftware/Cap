use ffmpeg::{
    Packet, Rational, codec, format,
    packet::{Mut as _, Ref as _},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};
use tracing::{info, warn};

pub const PROGRESSIVE_MARKER_VERSION: u32 = 1;
pub const DEFAULT_PROGRESSIVE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const FINISH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgressiveMarker {
    pub version: u32,
    pub complete: bool,
    pub bytes: u64,
    pub packets: u64,
    pub duration_us: i64,
    pub streams: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressiveReport {
    pub bytes: u64,
    pub packets: u64,
    pub duration_us: i64,
}

#[derive(thiserror::Error, Debug)]
pub enum ProgressiveSinkError {
    #[error("FFmpeg: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
    #[error("No streams provided")]
    NoStreams,
    #[error("Progressive sink failed: {0}")]
    Failed(String),
    #[error("Progressive sink timed out while finalizing")]
    TimedOut,
}

pub struct ProgressiveStream {
    pub source_index: usize,
    pub parameters: codec::Parameters,
    pub time_base: Rational,
    pub frame_rate: Option<Rational>,
}

impl ProgressiveStream {
    pub fn from_output(output: &format::context::Output) -> Vec<Self> {
        output
            .streams()
            .map(|stream| {
                let rate = stream.rate();
                Self {
                    source_index: stream.index(),
                    parameters: stream.parameters().clone(),
                    time_base: stream.time_base(),
                    frame_rate: (rate.numerator() > 0 && rate.denominator() > 0).then_some(rate),
                }
            })
            .collect()
    }
}

pub fn progressive_final_path(base_path: &Path) -> PathBuf {
    base_path.with_extension("mp4")
}

pub fn progressive_part_path(final_path: &Path) -> PathBuf {
    final_path.with_extension("mp4.part")
}

pub fn progressive_marker_path(final_path: &Path) -> PathBuf {
    final_path.with_extension("progressive.json")
}

pub fn read_ready_marker(final_path: &Path) -> Option<ProgressiveMarker> {
    let raw = std::fs::read(progressive_marker_path(final_path)).ok()?;
    let marker: ProgressiveMarker = serde_json::from_slice(&raw).ok()?;
    if !marker.complete
        || marker.version != PROGRESSIVE_MARKER_VERSION
        || marker.packets == 0
        || marker.duration_us <= 0
        || marker.streams == 0
    {
        return None;
    }
    let metadata = std::fs::metadata(final_path).ok()?;
    (metadata.is_file() && metadata.len() == marker.bytes).then_some(marker)
}

enum Job {
    Packet(Packet),
    Finish(mpsc::SyncSender<Result<ProgressiveReport, String>>),
    Cancel,
}

struct Shared {
    failed: AtomicBool,
    cancelled: AtomicBool,
    abandoned: AtomicBool,
    queued_bytes: AtomicUsize,
    budget_bytes: usize,
    submitted_packets: AtomicU64,
}

impl Shared {
    fn should_stop(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.abandoned.load(Ordering::Acquire)
    }
}

struct StreamMapping {
    output_index: usize,
    source_time_base: Rational,
    frame_rate: Option<Rational>,
}

struct WorkerState {
    streams: Vec<Option<StreamMapping>>,
    last_dts: Vec<Option<i64>>,
    dts_offset: Vec<i64>,
    max_end_us: i64,
}

impl WorkerState {
    fn new(streams: &[ProgressiveStream]) -> Self {
        let output_streams = streams.len();
        let source_count = streams
            .iter()
            .map(|stream| stream.source_index)
            .max()
            .map_or(0, |index| index + 1);
        let mut mapping: Vec<Option<StreamMapping>> = (0..source_count).map(|_| None).collect();
        for (output_index, stream) in streams.iter().enumerate() {
            if let Some(slot) = mapping.get_mut(stream.source_index) {
                *slot = Some(StreamMapping {
                    output_index,
                    source_time_base: stream.time_base,
                    frame_rate: stream.frame_rate,
                });
            }
        }
        Self {
            streams: mapping,
            last_dts: vec![None; output_streams],
            dts_offset: vec![0; output_streams],
            max_end_us: 0,
        }
    }

    fn write_packet(
        &mut self,
        output: &mut format::context::Output,
        mut packet: Packet,
    ) -> Result<(), ffmpeg::Error> {
        let Some(mapping) = self
            .streams
            .get(packet.stream())
            .and_then(|mapping| mapping.as_ref())
        else {
            return Ok(());
        };
        let output_index = mapping.output_index;
        let Some(output_stream) = output.stream(output_index) else {
            return Ok(());
        };
        let output_time_base = output_stream.time_base();

        packet.rescale_ts(mapping.source_time_base, output_time_base);

        if self.last_dts[output_index].is_none()
            && packet.duration() <= 0
            && let Some(rate) = mapping.frame_rate
        {
            packet.set_duration(
                ffmpeg::Rescale::rescale(&1i64, rate.invert(), output_time_base).max(1),
            );
        }

        let current_dts = packet.dts().unwrap_or(0);
        if let Some(last) = self.last_dts[output_index]
            && current_dts <= last
        {
            self.dts_offset[output_index] = last - current_dts + 1;
        }
        let adjusted_dts = current_dts + self.dts_offset[output_index];
        let adjusted_pts = packet.pts().map(|pts| pts + self.dts_offset[output_index]);
        unsafe {
            (*packet.as_mut_ptr()).dts = adjusted_dts;
            if let Some(pts) = adjusted_pts {
                (*packet.as_mut_ptr()).pts = pts;
            }
        }
        self.last_dts[output_index] = Some(adjusted_dts);

        let duration = packet.duration();
        let end = adjusted_pts.unwrap_or(adjusted_dts).max(adjusted_dts) + duration;
        let end_us = ffmpeg::Rescale::rescale(&end, output_time_base, (1, 1_000_000));
        self.max_end_us = self.max_end_us.max(end_us);

        packet.set_stream(output_index);
        packet.set_position(-1);
        packet.write_interleaved(output)?;
        Ok(())
    }
}

fn share_packet(packet: &Packet) -> Option<Packet> {
    let mut shared = Packet::empty();
    // av_packet_ref shares the encoded buffer by reference count; make_writable would copy it.
    let result = unsafe { ffmpeg::ffi::av_packet_ref(shared.as_mut_ptr(), packet.as_ptr()) };
    (result >= 0).then_some(shared)
}

fn sync_directory(directory: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(directory) {
        if let Err(error) = dir.sync_all() {
            warn!(
                path = %directory.display(),
                %error,
                "Directory fsync failed after progressive output publication"
            );
        }
    }
    #[cfg(not(unix))]
    let _ = directory;
}

fn remove_if_exists(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            warn!(path = %path.display(), %error, "Could not remove progressive sink file")
        }
    }
}

fn cleanup_part(part_path: &Path, marker_path: &Path) {
    remove_if_exists(part_path);
    remove_if_exists(marker_path);
    if let Some(parent) = part_path.parent() {
        sync_directory(parent);
    }
}

pub struct ProgressiveSink {
    sender: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    final_path: PathBuf,
    finished: bool,
}

impl ProgressiveSink {
    pub fn start(
        final_path: PathBuf,
        streams: &[ProgressiveStream],
        budget_bytes: usize,
    ) -> Result<Self, ProgressiveSinkError> {
        if streams.is_empty() {
            return Err(ProgressiveSinkError::NoStreams);
        }
        let part_path = progressive_part_path(&final_path);
        let marker_path = progressive_marker_path(&final_path);
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        remove_if_exists(&marker_path);
        remove_if_exists(&part_path);

        let mut output = format::output_as(&part_path, "mp4")?;
        for stream in streams {
            let mut output_stream = output.add_stream(None)?;
            output_stream.set_parameters(stream.parameters.clone());
            unsafe {
                (*output_stream.as_mut_ptr()).time_base = stream.time_base.into();
            }
        }
        if let Err(error) = output.write_header() {
            drop(output);
            cleanup_part(&part_path, &marker_path);
            return Err(error.into());
        }

        let (sender, receiver) = mpsc::channel();
        let shared = Arc::new(Shared {
            failed: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            abandoned: AtomicBool::new(false),
            queued_bytes: AtomicUsize::new(0),
            budget_bytes: budget_bytes.max(1),
            submitted_packets: AtomicU64::new(0),
        });
        let state = WorkerState::new(streams);
        let stream_count = streams.len();
        let worker_shared = shared.clone();
        let worker_part = part_path.clone();
        let worker_final = final_path.clone();
        let worker_marker = marker_path.clone();
        let thread = match std::thread::Builder::new()
            .name("progressive-mp4-sink".to_string())
            .spawn(move || {
                run_worker(
                    output,
                    state,
                    receiver,
                    worker_shared,
                    worker_part,
                    worker_final,
                    worker_marker,
                );
            }) {
            Ok(thread) => thread,
            Err(error) => {
                cleanup_part(&part_path, &marker_path);
                return Err(error.into());
            }
        };
        info!(
            path = %final_path.display(),
            streams = stream_count,
            budget_bytes = shared.budget_bytes,
            "Progressive MP4 sink started"
        );
        Ok(Self {
            sender: Some(sender),
            thread: Some(thread),
            shared,
            final_path,
            finished: false,
        })
    }

    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    pub fn is_degraded(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    pub fn submit(&mut self, packet: &Packet) -> bool {
        if self.finished || self.is_degraded() || self.shared.cancelled.load(Ordering::Acquire) {
            return false;
        }
        let Some(sender) = &self.sender else {
            return false;
        };
        let size = packet.size();
        if size == 0 {
            return true;
        }
        let budget = self.shared.budget_bytes;
        let reserved =
            self.shared
                .queued_bytes
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |queued| {
                    let next = queued.saturating_add(size);
                    (next <= budget).then_some(next)
                });
        if reserved.is_err() {
            warn!(
                path = %self.final_path.display(),
                queued_bytes = self.shared.queued_bytes.load(Ordering::Acquire),
                budget_bytes = budget,
                "Progressive MP4 sink fell behind its buffer; falling back to fragment remux at stop"
            );
            self.degrade();
            return false;
        }
        let Some(shared_packet) = share_packet(packet) else {
            self.shared.queued_bytes.fetch_sub(size, Ordering::AcqRel);
            self.degrade();
            return false;
        };
        if sender.send(Job::Packet(shared_packet)).is_err() {
            self.shared.queued_bytes.fetch_sub(size, Ordering::AcqRel);
            self.degrade();
            return false;
        }
        self.shared
            .submitted_packets
            .fetch_add(1, Ordering::Relaxed);
        true
    }

    pub fn finish(mut self) -> Result<ProgressiveReport, ProgressiveSinkError> {
        self.finished = true;
        let Some(sender) = self.sender.take() else {
            self.join();
            return Err(ProgressiveSinkError::Failed(
                "Progressive sink was already degraded".into(),
            ));
        };
        if self.shared.failed.load(Ordering::Acquire)
            || self.shared.cancelled.load(Ordering::Acquire)
        {
            let _ = sender.send(Job::Cancel);
            drop(sender);
            self.join();
            return Err(ProgressiveSinkError::Failed(
                "Progressive sink degraded during recording".into(),
            ));
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if sender.send(Job::Finish(reply_tx)).is_err() {
            drop(sender);
            self.join();
            return Err(ProgressiveSinkError::Failed(
                "Progressive sink worker stopped before finalizing".into(),
            ));
        }
        drop(sender);
        match reply_rx.recv_timeout(FINISH_TIMEOUT) {
            Ok(Ok(report)) => {
                self.join();
                Ok(report)
            }
            Ok(Err(error)) => {
                self.join();
                Err(ProgressiveSinkError::Failed(error))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Detach: the worker checks `abandoned` before renaming so a late
                // completion cannot publish over the stop-time fallback.
                self.shared.abandoned.store(true, Ordering::Release);
                self.shared.cancelled.store(true, Ordering::Release);
                self.thread.take();
                Err(ProgressiveSinkError::TimedOut)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.join();
                Err(ProgressiveSinkError::Failed(
                    "Progressive sink worker exited without a result".into(),
                ))
            }
        }
    }

    pub fn abort(mut self) {
        self.finished = true;
        self.shared.abandoned.store(true, Ordering::Release);
        self.shared.cancelled.store(true, Ordering::Release);
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Job::Cancel);
        }
        self.join();
    }

    fn degrade(&mut self) {
        self.shared.cancelled.store(true, Ordering::Release);
        self.shared.failed.store(true, Ordering::Release);
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Job::Cancel);
        }
    }

    fn join(&mut self) {
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("Progressive MP4 sink worker panicked");
        }
    }
}

impl Drop for ProgressiveSink {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.shared.abandoned.store(true, Ordering::Release);
        self.shared.cancelled.store(true, Ordering::Release);
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Job::Cancel);
        }
        self.join();
    }
}

fn run_worker(
    mut output: format::context::Output,
    mut state: WorkerState,
    receiver: mpsc::Receiver<Job>,
    shared: Arc<Shared>,
    part_path: PathBuf,
    final_path: PathBuf,
    marker_path: PathBuf,
) {
    loop {
        match receiver.recv() {
            Ok(Job::Packet(packet)) => {
                let size = packet.size();
                shared.queued_bytes.fetch_sub(size, Ordering::AcqRel);
                if shared.should_stop() {
                    continue;
                }
                if let Err(error) = state.write_packet(&mut output, packet) {
                    warn!(
                        path = %part_path.display(),
                        %error,
                        "Progressive MP4 sink write failed; falling back to fragment remux at stop"
                    );
                    shared.failed.store(true, Ordering::Release);
                    drop(output);
                    cleanup_part(&part_path, &marker_path);
                    return;
                }
            }
            Ok(Job::Finish(reply)) => {
                let result = finalize(
                    output,
                    &state,
                    &shared,
                    &part_path,
                    &final_path,
                    &marker_path,
                );
                if result.is_err() {
                    cleanup_part(&part_path, &marker_path);
                }
                let _ = reply.send(result);
                return;
            }
            Ok(Job::Cancel) | Err(_) => {
                drop(output);
                cleanup_part(&part_path, &marker_path);
                return;
            }
        }
    }
}

fn finalize(
    mut output: format::context::Output,
    state: &WorkerState,
    shared: &Shared,
    part_path: &Path,
    final_path: &Path,
    marker_path: &Path,
) -> Result<ProgressiveReport, String> {
    let trailer = output.write_trailer();
    let mut duration_us = output.duration();
    if duration_us <= 0 {
        duration_us = state.max_end_us;
    }
    let stream_count = state.last_dts.len();
    drop(output);
    trailer.map_err(|error| format!("writing MP4 trailer failed: {error}"))?;
    if shared.should_stop() {
        return Err("Progressive sink was abandoned before publication".into());
    }
    crate::sync_media_file(part_path).map_err(|error| format!("fsync failed: {error}"))?;
    if shared.should_stop() {
        return Err("Progressive sink was abandoned before publication".into());
    }
    #[cfg(windows)]
    remove_if_exists(final_path);
    std::fs::rename(part_path, final_path).map_err(|error| format!("rename failed: {error}"))?;
    if let Some(parent) = final_path.parent() {
        sync_directory(parent);
    }
    let bytes = std::fs::metadata(final_path)
        .map_err(|error| format!("metadata failed: {error}"))?
        .len();
    let marker = ProgressiveMarker {
        version: PROGRESSIVE_MARKER_VERSION,
        complete: true,
        bytes,
        packets: shared.submitted_packets.load(Ordering::Relaxed),
        duration_us,
        streams: stream_count,
    };
    write_marker(marker_path, &marker)?;
    Ok(ProgressiveReport {
        bytes,
        packets: marker.packets,
        duration_us,
    })
}

fn write_marker(marker_path: &Path, marker: &ProgressiveMarker) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(marker).map_err(|error| error.to_string())?;
    let temp_path = marker_path.with_file_name(format!(
        "{}.tmp",
        marker_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("progressive.json")
    ));
    let mut file = std::fs::File::create(&temp_path).map_err(|error| error.to_string())?;
    std::io::Write::write_all(&mut file, &json).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    drop(file);
    std::fs::rename(&temp_path, marker_path).map_err(|error| error.to_string())?;
    if let Some(parent) = marker_path.parent() {
        sync_directory(parent);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::h264::{H264EncoderBuilder, H264Preset};
    use cap_media_info::{Pixel, VideoInfo};
    use ffmpeg::{format::Pixel as FormatPixel, frame};
    use std::time::Duration;

    fn test_video_info() -> VideoInfo {
        VideoInfo {
            pixel_format: Pixel::NV12,
            width: 320,
            height: 240,
            time_base: Rational(1, 1_000_000),
            frame_rate: Rational(30, 1),
        }
    }

    fn frame(index: u32) -> frame::Video {
        let mut frame = frame::Video::new(FormatPixel::NV12, 320, 240);
        frame.data_mut(0).fill((index % 251) as u8);
        frame.data_mut(1).fill(128);
        frame
    }

    struct Encoded {
        packets: Vec<Packet>,
        time_base: Rational,
        parameters: codec::Parameters,
    }

    fn encode_h264(frames: u32) -> Encoded {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut output = format::output_as(&directory.path().join("probe.mp4"), "mp4").unwrap();
        let mut encoder = H264EncoderBuilder::new(test_video_info())
            .with_preset(H264Preset::Ultrafast)
            .build(&mut output)
            .unwrap();
        let mut packets = Vec::new();
        let mut sink = crate::PacketQueue::new(Rational(1, 90_000));
        for index in 0..frames {
            encoder
                .queue_frame_to(
                    frame(index),
                    Duration::from_micros(u64::from(index) * 33_333),
                    &mut sink,
                )
                .unwrap();
            for mut packet in sink.take() {
                packet.set_stream(0);
                packets.push(packet);
            }
        }
        encoder.flush_to(&mut sink).unwrap();
        for mut packet in sink.take() {
            packet.set_stream(0);
            packets.push(packet);
        }
        let parameters = output.stream(0).unwrap().parameters().clone();
        let time_base = output.stream(0).unwrap().time_base();
        drop(output);
        Encoded {
            packets,
            time_base,
            parameters,
        }
    }

    #[test]
    fn sink_writes_a_finalized_mp4_with_marker() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("display.mp4");
        let encoded = encode_h264(40);
        let streams = vec![ProgressiveStream {
            source_index: 0,
            parameters: encoded.parameters,
            time_base: encoded.time_base,
            frame_rate: Some(Rational(30, 1)),
        }];
        let mut sink =
            ProgressiveSink::start(final_path.clone(), &streams, 8 * 1024 * 1024).unwrap();
        for packet in &encoded.packets {
            assert!(sink.submit(packet));
        }
        let report = sink.finish().unwrap();
        assert!(report.packets > 0 && report.bytes > 0 && report.duration_us > 0);
        assert!(final_path.is_file());
        assert!(!progressive_part_path(&final_path).exists());
        let marker = read_ready_marker(&final_path).unwrap();
        assert_eq!(marker.bytes, report.bytes);
        assert!(probe_video_can_decode(&final_path));
        probe_video_seek_points(&final_path, 4).unwrap();
    }

    fn probe_video_can_decode(path: &Path) -> bool {
        crate::remux::probe_video_can_decode(path).unwrap_or(false)
    }

    fn probe_video_seek_points(path: &Path, count: usize) -> Result<(), String> {
        crate::remux::probe_video_seek_points(path, count)
    }

    #[test]
    fn degraded_sink_leaves_no_part_or_marker() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("display.mp4");
        let encoded = encode_h264(10);
        let streams = vec![ProgressiveStream {
            source_index: 0,
            parameters: encoded.parameters,
            time_base: encoded.time_base,
            frame_rate: Some(Rational(30, 1)),
        }];
        let mut sink = ProgressiveSink::start(final_path.clone(), &streams, 1).unwrap();
        assert!(!sink.submit(&encoded.packets[0]));
        assert!(sink.finish().is_err());
        assert!(!final_path.exists());
        assert!(!progressive_part_path(&final_path).exists());
        assert!(!progressive_marker_path(&final_path).exists());
    }

    #[test]
    fn failed_publication_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("display.mp4");
        std::fs::create_dir(&final_path).unwrap();
        let encoded = encode_h264(10);
        let streams = vec![ProgressiveStream {
            source_index: 0,
            parameters: encoded.parameters,
            time_base: encoded.time_base,
            frame_rate: Some(Rational(30, 1)),
        }];
        let mut sink = ProgressiveSink::start(final_path.clone(), &streams, 1 << 20).unwrap();
        for packet in &encoded.packets {
            sink.submit(packet);
        }
        assert!(sink.finish().is_err());
        assert!(final_path.is_dir());
        assert!(!progressive_part_path(&final_path).exists());
        assert!(!progressive_marker_path(&final_path).exists());
    }
}
