use std::{
    fmt,
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use cap_recording::{DISK_SPACE_POLL_INTERVAL, feeds::microphone::MicrophoneFeed};
use cap_utils::disk_space::{
    RECORDING_DISK_RESERVE_BYTES, RECORDING_DISK_WARN_BYTES, free_bytes_for_path,
};
use cpal::{
    SampleFormat,
    traits::{DeviceTrait, StreamTrait},
};

static VOICEOVER_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
const PACKET_CAPACITY: usize = 64;
const PCM_HEADER_BYTES: u64 = 44;
const RIFF_OVERHEAD: u64 = PCM_HEADER_BYTES - 8;
const MAX_WAV_FRAMES: u64 = (u32::MAX as u64 - RIFF_OVERHEAD) / 2;

struct VoiceoverClaim;

impl Drop for VoiceoverClaim {
    fn drop(&mut self) {
        VOICEOVER_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct Signal {
    pub ready: AtomicBool,
    pub writing: AtomicBool,
    pub stop: AtomicBool,
    pub(super) discard: AtomicBool,
    pub peak: AtomicU32,
    pub elapsed_ms: AtomicU32,
    failed: AtomicBool,
    overflow: Mutex<Option<Vec<i16>>>,
    _claim: Option<VoiceoverClaim>,
}

impl Signal {
    fn capture_packet(
        &self,
        send: &flume::Sender<Vec<i16>>,
        convert: impl FnOnce() -> Option<Vec<i16>>,
    ) {
        let Ok(mut overflow) = self.overflow.try_lock() else {
            return;
        };
        if self.stop.load(Ordering::Acquire) || self.failed.load(Ordering::Acquire) {
            return;
        }
        self.ready.store(true, Ordering::Release);
        if !self.writing.load(Ordering::Acquire) {
            return;
        }
        let Some(packet) = convert() else {
            self.failed.store(true, Ordering::Release);
            return;
        };
        if let Err(error) = send.try_send(packet) {
            *overflow = Some(error.into_inner());
            if !self.stop.load(Ordering::Acquire) {
                self.failed.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn in_use() -> bool {
        VOICEOVER_IN_FLIGHT.load(Ordering::Acquire)
    }

    pub(super) fn try_claim() -> Option<Arc<Self>> {
        VOICEOVER_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Arc::new(Self {
            _claim: Some(VoiceoverClaim),
            ..Self::default()
        }))
    }
}

#[derive(Debug)]
pub(super) struct Take {
    pub file: tempfile::NamedTempFile,
    pub duration: f64,
    pub end: TakeEnd,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TakeEnd {
    Stopped,
    Interrupted,
    Storage,
}

#[derive(Debug, Default)]
pub(super) struct StorageError {
    pub(super) recovery_path: Option<PathBuf>,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Voiceover storage failed")?;
        if let Some(path) = &self.recovery_path {
            write!(f, ", partial audio at {}", path.display())?;
        }
        Ok(())
    }
}

pub(super) fn recovery_file_exists(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|info| info.is_file() && info.len() >= PCM_HEADER_BYTES + 2)
}

pub(super) fn keep_for_recovery(file: tempfile::NamedTempFile) -> PathBuf {
    match file.keep() {
        Ok((_, path)) => path,
        Err(mut error) => {
            tracing::warn!(error = %error.error, "Could not clear temporary file attributes");
            error.file.disable_cleanup(true);
            error.file.path().to_owned()
        }
    }
}

trait TakeStorage {
    fn free_bytes(&self, path: &Path) -> io::Result<u64> {
        free_bytes_for_path(path)
    }

    fn writer<'a>(&self, file: &'a File) -> impl Write + Seek + 'a {
        file
    }

    fn sync(&self, file: &File) -> io::Result<()> {
        file.sync_data()
    }
}

struct Disk;

impl TakeStorage for Disk {}

fn check_space(storage: &impl TakeStorage, path: &Path) -> Result<u64> {
    let available = storage.free_bytes(path)?;
    ensure!(
        available > RECORDING_DISK_RESERVE_BYTES,
        "Insufficient storage for voiceover ({available} bytes free)"
    );
    Ok(available)
}

fn prepare_take(project: &Path, storage: &impl TakeStorage) -> Result<tempfile::NamedTempFile> {
    let directory = project.join("assets").join("audio");
    let available = check_space(storage, &directory).context(StorageError::default())?;
    if available <= RECORDING_DISK_WARN_BYTES {
        tracing::warn!(available, "Starting voiceover with low disk space");
    }
    std::fs::create_dir_all(&directory).context(StorageError::default())?;
    tempfile::Builder::new()
        .prefix("voiceover-")
        .suffix(".wav")
        .tempfile_in(directory)
        .context(StorageError::default())
}

fn mono<T: cpal::Sample>(samples: &[T], channels: usize) -> Vec<i16>
where
    f32: cpal::FromSample<T>,
{
    samples
        .chunks_exact(channels)
        .map(|frame| {
            let sum = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>();
            (sum / channels as f32 * 32768.) as i16
        })
        .collect()
}

fn convert(data: &cpal::Data, channels: usize) -> Option<Vec<i16>> {
    Some(match data.sample_format() {
        SampleFormat::U8 => mono(data.as_slice::<u8>()?, channels),
        SampleFormat::I16 => mono(data.as_slice::<i16>()?, channels),
        SampleFormat::I32 => mono(data.as_slice::<i32>()?, channels),
        SampleFormat::I64 => mono(data.as_slice::<i64>()?, channels),
        SampleFormat::F32 => mono(data.as_slice::<f32>()?, channels),
        SampleFormat::F64 => mono(data.as_slice::<f64>()?, channels),
        _ => return None,
    })
}

pub(super) fn record(project: &Path, mic: Option<&str>, signal: &Arc<Signal>) -> Result<Take> {
    ensure!(!signal.stop.load(Ordering::Acquire), "Capture cancelled");
    let file = prepare_take(project, &Disk)?;
    let (device, config) = match mic {
        Some(name) => {
            let settings = crate::store::RecordingDeviceSettings::for_microphone(name);
            MicrophoneFeed::device_with_settings(name, settings.as_ref())
        }
        None => MicrophoneFeed::default_device().map(|(_, device, config)| (device, config)),
    }
    .context("Microphone unavailable")?;
    let rate = config.sample_rate().0;
    let channels = usize::from(config.channels());
    ensure!(channels > 0 && rate > 0, "Invalid microphone format");
    let (send, packets) = flume::bounded(PACKET_CAPACITY);
    let capture = signal.clone();
    let error = signal.clone();
    ensure!(!signal.stop.load(Ordering::Acquire), "Capture cancelled");
    let stream = device.build_input_stream_raw(
        &config.config(),
        config.sample_format(),
        move |data, _| {
            if data.len() >= channels {
                capture.capture_packet(&send, || convert(data, channels));
            }
        },
        move |err| {
            tracing::warn!(%err, "Voiceover microphone stream failed");
            error.failed.store(true, Ordering::Release);
        },
        None,
    )?;
    ensure!(!signal.stop.load(Ordering::Acquire), "Capture cancelled");
    stream.play()?;
    write_take(file, rate, signal, &packets, &Disk)
}

fn write_take(
    mut file: tempfile::NamedTempFile,
    rate: u32,
    signal: &Signal,
    packets: &flume::Receiver<Vec<i16>>,
    storage: &impl TakeStorage,
) -> Result<Take> {
    let result = write_packets(
        storage.writer(file.as_file()),
        rate,
        signal,
        packets,
        || check_space(storage, file.path()),
    );
    let (frames, end) = match result {
        Ok(stats) => stats,
        Err(error) => {
            signal.stop.store(true, Ordering::Release);
            let recovery_path = recover_audio(file, signal);
            return Err(error.context(StorageError { recovery_path }));
        }
    };
    ensure!(frames > 0, "Microphone returned no samples");
    if let Err(error) = storage.sync(file.as_file()) {
        let recovery_path = retain_unless_discarded(file, signal);
        return Err(anyhow::Error::new(error).context(StorageError { recovery_path }));
    }
    if end == TakeEnd::Storage && !signal.discard.load(Ordering::Acquire) {
        file.disable_cleanup(true);
    }
    Ok(Take {
        file,
        duration: frames as f64 / f64::from(rate),
        end,
    })
}

fn recover_audio(file: tempfile::NamedTempFile, signal: &Signal) -> Option<PathBuf> {
    if signal.discard.load(Ordering::Acquire) {
        return None;
    }
    match file.as_file().metadata() {
        Ok(metadata) => {
            let len = metadata.len();
            if len < PCM_HEADER_BYTES + 2 {
                return None;
            }
            if let Err(error) = repair_header(file.as_file(), len) {
                tracing::warn!(%error, "Could not repair voiceover header or sync partial audio");
            }
        }
        Err(error) => tracing::warn!(%error, "Could not inspect partial voiceover"),
    }
    retain_unless_discarded(file, signal)
}

fn retain_unless_discarded(file: tempfile::NamedTempFile, signal: &Signal) -> Option<PathBuf> {
    (!signal.discard.load(Ordering::Acquire)).then(|| keep_for_recovery(file))
}

fn repair_header(mut file: &File, len: u64) -> io::Result<()> {
    // A short write can leave part of a packet on disk that hound never counted.
    let frames = ((len - PCM_HEADER_BYTES) / 2).min(MAX_WAV_FRAMES);
    let data_bytes = frames * 2;
    file.seek(SeekFrom::Start(4))?;
    file.write_all(&((data_bytes + RIFF_OVERHEAD) as u32).to_le_bytes())?;
    file.seek(SeekFrom::Start(PCM_HEADER_BYTES - 4))?;
    file.write_all(&(data_bytes as u32).to_le_bytes())?;
    if len != PCM_HEADER_BYTES + data_bytes {
        file.set_len(PCM_HEADER_BYTES + data_bytes)?;
    }
    file.sync_data()
}

fn write_packets(
    output: impl Write + Seek,
    rate: u32,
    signal: &Signal,
    packets: &flume::Receiver<Vec<i16>>,
    space: impl Fn() -> Result<u64>,
) -> Result<(u64, TakeEnd)> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(output, spec)?;
    let mut frames = 0_u64;
    let mut last_packet = Instant::now();
    let mut last_check = last_packet;
    let check_frames = u64::from(rate) * DISK_SPACE_POLL_INTERVAL.as_secs();
    let mut next_check = check_frames;
    let mut end = loop {
        if signal.failed.load(Ordering::Acquire) {
            break TakeEnd::Interrupted;
        }
        if signal.stop.load(Ordering::Acquire) {
            break TakeEnd::Stopped;
        }
        if frames >= next_check || last_check.elapsed() >= DISK_SPACE_POLL_INTERVAL {
            if let Err(error) = space() {
                tracing::warn!(%error, "Stopping voiceover to preserve the audio already recorded");
                break TakeEnd::Storage;
            }
            writer.flush()?;
            last_check = Instant::now();
            next_check = frames + check_frames;
        }
        let samples = match packets.recv_timeout(Duration::from_millis(25)) {
            Ok(packet) => packet,
            Err(flume::RecvTimeoutError::Timeout) => {
                let timeout = if frames == 0 { 12 } else { 3 };
                if last_packet.elapsed() >= Duration::from_secs(timeout) {
                    break TakeEnd::Interrupted;
                }
                continue;
            }
            Err(flume::RecvTimeoutError::Disconnected) => {
                break if signal.stop.load(Ordering::Acquire) {
                    TakeEnd::Stopped
                } else {
                    TakeEnd::Interrupted
                };
            }
        };
        last_packet = Instant::now();
        write_packet(&mut writer, signal, rate, &mut frames, &samples)?;
        if frames == MAX_WAV_FRAMES {
            break TakeEnd::Interrupted;
        }
    };

    let already_stopped = signal.stop.swap(true, Ordering::AcqRel);
    // Only the writer waits. A callback already converting when we stop can leave one last
    // packet here if the queue fills while the disk check is blocked.
    let overflow = signal
        .overflow
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    for samples in packets.drain().chain(overflow) {
        write_packet(&mut writer, signal, rate, &mut frames, &samples)?;
        if frames == MAX_WAV_FRAMES {
            end = TakeEnd::Interrupted;
            break;
        }
    }
    if end == TakeEnd::Storage {
        ensure!(
            frames > 0,
            "Storage unavailable before the first audio packet"
        );
        if already_stopped {
            end = TakeEnd::Stopped;
        }
    }
    if end == TakeEnd::Stopped && signal.failed.load(Ordering::Acquire) {
        end = TakeEnd::Interrupted;
    }
    writer.finalize()?;
    Ok((frames, end))
}

fn write_packet(
    writer: &mut hound::WavWriter<impl Write + Seek>,
    signal: &Signal,
    rate: u32,
    frames: &mut u64,
    samples: &[i16],
) -> Result<()> {
    let count = samples.len().min((MAX_WAV_FRAMES - *frames) as usize);
    let mut peak = 0;
    let mut packet = writer.get_i16_writer(count as u32);
    for sample in &samples[..count] {
        packet.write_sample(*sample);
        peak = peak.max(sample.unsigned_abs());
    }
    packet.flush()?;
    signal.peak.fetch_max(u32::from(peak), Ordering::Relaxed);
    *frames += count as u64;
    signal
        .elapsed_ms
        .store((*frames * 1000 / u64::from(rate)) as u32, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    enum Fault {
        None,
        Reserve,
        Probe,
        WriteLimit(u64),
        Finalize,
        Flush,
        Sync,
    }

    impl TakeStorage for Fault {
        fn free_bytes(&self, _: &Path) -> io::Result<u64> {
            match self {
                Self::Reserve => Ok(RECORDING_DISK_RESERVE_BYTES),
                Self::Probe => Err(io::Error::other("Volume unavailable")),
                _ => Ok(u64::MAX),
            }
        }

        fn writer<'a>(&self, file: &'a File) -> impl Write + Seek + 'a {
            FaultWriter { file, fault: *self }
        }

        fn sync(&self, file: &File) -> io::Result<()> {
            if matches!(self, Self::Sync) {
                return Err(io::Error::other("Sync failed"));
            }
            file.sync_data()
        }
    }

    struct FaultWriter<'a> {
        file: &'a File,
        fault: Fault,
    }

    impl Write for FaultWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Fault::WriteLimit(limit) = self.fault {
                let remaining = limit.saturating_sub(self.file.stream_position()?) as usize;
                if remaining == 0 {
                    return Err(io::ErrorKind::StorageFull.into());
                }
                return self.file.write(&bytes[..bytes.len().min(remaining)]);
            }
            self.file.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            if matches!(self.fault, Fault::Flush) {
                return Err(io::Error::other("Flush failed"));
            }
            self.file.flush()
        }
    }

    impl Seek for FaultWriter<'_> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            if matches!(self.fault, Fault::Finalize) && pos == SeekFrom::Start(4) {
                return Err(io::Error::other("Could not seek to RIFF length"));
            }
            self.file.seek(pos)
        }
    }

    fn write_test_take(
        project: &Path,
        rate: u32,
        signal: &Signal,
        packets: &flume::Receiver<Vec<i16>>,
    ) -> Result<Take> {
        let file = prepare_take(project, &Fault::None)?;
        write_take(file, rate, signal, packets, &Fault::None)
    }

    #[test]
    fn refuses_to_open_a_take_without_confirmed_free_space() {
        let root = tempfile::tempdir().unwrap();
        for fault in [Fault::Reserve, Fault::Probe] {
            let error = prepare_take(root.path(), &fault).unwrap_err();
            assert!(
                error
                    .downcast_ref::<StorageError>()
                    .unwrap()
                    .recovery_path
                    .is_none()
            );
        }
        assert!(!root.path().join("assets/audio").exists());
    }

    #[test]
    fn storage_stop_keeps_the_queued_tail_after_the_last_poll() {
        for fault in [Fault::Reserve, Fault::Probe] {
            let root = tempfile::tempdir().unwrap();
            let file = prepare_take(root.path(), &Fault::None).unwrap();
            let signal = Signal::default();
            let (send, packets) = flume::bounded(2);
            let rate = 48_000;
            let frames = rate * DISK_SPACE_POLL_INTERVAL.as_secs() as u32;
            send.send(vec![123; frames as usize]).unwrap();
            send.send(vec![-456; 100]).unwrap();
            let take = write_take(file, rate, &signal, &packets, &fault).unwrap();
            assert!(signal.stop.load(Ordering::Acquire));
            assert_eq!(take.end, TakeEnd::Storage);
            assert_eq!(take.duration, f64::from(frames + 100) / f64::from(rate));
            let path = take.file.path().to_owned();
            drop(take);
            let wav = hound::WavReader::open(path).unwrap();
            assert_eq!(wav.duration(), frames + 100);
            assert_eq!(wav.into_samples::<i16>().last().unwrap().unwrap(), -456);
        }
    }

    #[test]
    fn stop_before_a_poll_keeps_the_full_queue() {
        let root = tempfile::tempdir().unwrap();
        let file = prepare_take(root.path(), &Fault::None).unwrap();
        let signal = Signal::default();
        let (send, packets) = flume::bounded(PACKET_CAPACITY);
        for i in 0..PACKET_CAPACITY {
            send.send(vec![i as i16; 2048]).unwrap();
        }
        signal.stop.store(true, Ordering::Release);
        let take = write_take(file, 48_000, &signal, &packets, &Fault::Reserve).unwrap();
        assert_eq!(take.end, TakeEnd::Stopped);
        let wav = hound::WavReader::open(take.file.path()).unwrap();
        assert_eq!(wav.duration() as usize, PACKET_CAPACITY * 2048);
        assert_eq!(
            wav.into_samples::<i16>().last().unwrap().unwrap(),
            (PACKET_CAPACITY - 1) as i16
        );
    }

    #[test]
    fn a_full_live_queue_preserves_the_last_packet_and_stops_intake() {
        let root = tempfile::tempdir().unwrap();
        let signal = Signal::default();
        signal.writing.store(true, Ordering::Release);
        let (send, packets) = flume::bounded(1);
        signal.capture_packet(&send, || Some(vec![12, 34]));
        signal.capture_packet(&send, || Some(vec![56, 78]));
        assert!(signal.failed.load(Ordering::Acquire));
        signal.capture_packet(&send, || panic!("accepted input after overrun"));
        let take = write_test_take(root.path(), 48_000, &signal, &packets).unwrap();
        assert_eq!(take.end, TakeEnd::Interrupted);
        let wav = hound::WavReader::open(take.file.path()).unwrap();
        assert_eq!(
            wav.into_samples::<i16>()
                .collect::<hound::Result<Vec<_>>>()
                .unwrap(),
            [12, 34, 56, 78]
        );
    }

    struct Poll<F>(F);

    impl<F: Fn() -> io::Result<u64>> TakeStorage for Poll<F> {
        fn free_bytes(&self, _: &Path) -> io::Result<u64> {
            (self.0)()
        }
    }

    #[test]
    fn blocked_poll_keeps_the_full_queue_and_the_callback_in_progress() {
        for stop_pressed in [false, true] {
            for fault in [Fault::Reserve, Fault::Probe] {
                let root = tempfile::tempdir().unwrap();
                let file = prepare_take(root.path(), &Fault::None).unwrap();
                let signal = Signal::default();
                signal.writing.store(true, Ordering::Release);
                let (send, packets) = flume::bounded(PACKET_CAPACITY);
                let rate = 48_000;
                let frames = rate * DISK_SPACE_POLL_INTERVAL.as_secs() as u32;
                send.send(vec![123; frames as usize]).unwrap();
                let (polling, poll_started) = flume::bounded(1);
                let (converting, conversion_started) = flume::bounded(1);
                let timeout = Duration::from_secs(5);
                let storage = Poll(|| {
                    polling.send(()).unwrap();
                    conversion_started.recv_timeout(timeout).unwrap();
                    fault.free_bytes(root.path())
                });
                let take = std::thread::scope(|scope| {
                    scope.spawn(|| {
                        poll_started.recv_timeout(timeout).unwrap();
                        for i in 0..PACKET_CAPACITY {
                            signal.capture_packet(&send, || Some(vec![i as i16; 512]));
                        }
                        assert!(packets.is_full());
                        signal.capture_packet(&send, || {
                            if stop_pressed {
                                signal.stop.store(true, Ordering::Release);
                            }
                            converting.send(()).unwrap();
                            let start = Instant::now();
                            while !signal.stop.load(Ordering::Acquire) {
                                assert!(start.elapsed() < timeout);
                                std::thread::yield_now();
                            }
                            Some(vec![-456; 100])
                        });
                        signal.capture_packet(&send, || panic!("accepted input after stop"));
                    });
                    write_take(file, rate, &signal, &packets, &storage).unwrap()
                });
                let expected = if stop_pressed {
                    TakeEnd::Stopped
                } else {
                    TakeEnd::Storage
                };
                assert_eq!(take.end, expected);
                assert!(!signal.failed.load(Ordering::Acquire));
                let wav = hound::WavReader::open(take.file.path()).unwrap();
                let pcm = wav
                    .into_samples::<i16>()
                    .collect::<hound::Result<Vec<_>>>()
                    .unwrap();
                let tail = &pcm[frames as usize..];
                assert_eq!(tail.len(), PACKET_CAPACITY * 512 + 100);
                for (i, packet) in tail.chunks_exact(512).enumerate() {
                    assert!(packet.iter().all(|sample| *sample == i as i16));
                }
                assert_eq!(&tail[PACKET_CAPACITY * 512..], &[-456; 100]);
            }
        }
    }

    #[test]
    fn hard_write_or_flush_failure_retains_only_complete_frames() {
        let root = tempfile::tempdir().unwrap();
        let frames = 48_000 * DISK_SPACE_POLL_INTERVAL.as_secs();
        for fault in [
            Fault::Flush,
            Fault::WriteLimit(PCM_HEADER_BYTES + frames * 2 + 3),
        ] {
            let file = prepare_take(root.path(), &Fault::None).unwrap();
            let signal = Signal::default();
            let (send, packets) = flume::bounded(3);
            send.send(vec![123; frames as usize]).unwrap();
            send.send(vec![-456; 100]).unwrap();
            send.send(vec![789; 100]).unwrap();
            if matches!(fault, Fault::WriteLimit(_)) {
                signal.stop.store(true, Ordering::Release);
            }
            let error = write_take(file, 48_000, &signal, &packets, &fault).unwrap_err();
            let path = error
                .downcast_ref::<StorageError>()
                .unwrap()
                .recovery_path
                .as_ref()
                .unwrap();
            let wav = hound::WavReader::open(path).unwrap();
            let short_write = matches!(fault, Fault::WriteLimit(_));
            assert_eq!(u64::from(wav.duration()), frames + u64::from(short_write));
            assert_eq!(
                wav.into_samples::<i16>().last().unwrap().unwrap(),
                if short_write { -456 } else { 123 }
            );
        }
    }

    fn failed_take(project: &Path, signal: &Signal, fault: Fault) -> Option<PathBuf> {
        let file = prepare_take(project, &Fault::None).unwrap();
        let (send, packets) = flume::bounded(2);
        send.send(vec![121_i16, -123]).unwrap();
        send.send(vec![-456, 789, 321]).unwrap();
        drop(send);
        let error = write_take(file, 48_000, signal, &packets, &fault)
            .expect_err("a failed write must not be imported");
        error
            .downcast_ref::<StorageError>()
            .unwrap()
            .recovery_path
            .clone()
    }

    #[test]
    fn failed_writes_keep_only_complete_pcm_frames_from_the_partial_packet() {
        let root = tempfile::tempdir().unwrap();
        let path = failed_take(
            root.path(),
            &Signal::default(),
            Fault::WriteLimit(PCM_HEADER_BYTES + 7),
        )
        .unwrap();
        assert!(path.starts_with(root.path().join("assets/audio")));
        assert_eq!(path.metadata().unwrap().len(), PCM_HEADER_BYTES + 6);
        let wav = hound::WavReader::open(path).unwrap();
        assert_eq!(wav.duration(), 3);
        let pcm: Vec<_> = wav
            .into_samples::<i16>()
            .collect::<hound::Result<_>>()
            .unwrap();
        assert_eq!(pcm, [121, -123, -456]);
    }

    #[test]
    fn failed_finalization_and_sync_leave_recoverable_audio() {
        let root = tempfile::tempdir().unwrap();
        for fault in [Fault::Finalize, Fault::Sync] {
            let path = failed_take(root.path(), &Signal::default(), fault).unwrap();
            let wav = hound::WavReader::open(path).unwrap();
            assert_eq!(wav.duration(), 5);
            assert_eq!(wav.into_samples::<i16>().last().unwrap().unwrap(), 321);
        }
    }

    #[test]
    fn recovery_requires_a_surviving_file_with_audio_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = failed_take(root.path(), &Signal::default(), Fault::Finalize).unwrap();
        assert!(recovery_file_exists(&path));
        assert!(!recovery_file_exists(root.path()));
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(PCM_HEADER_BYTES)
            .unwrap();
        assert!(!recovery_file_exists(&path));
        std::fs::remove_file(&path).unwrap();
        assert!(!recovery_file_exists(&path));
    }

    #[test]
    fn retrying_a_take_does_not_replace_the_recovery_file() {
        let root = tempfile::tempdir().unwrap();
        let previous = failed_take(root.path(), &Signal::default(), Fault::Sync).unwrap();
        let original = std::fs::read(&previous).unwrap();
        let signal = Signal::default();
        let (send, packets) = flume::bounded(1);
        send.send(vec![321; 48_000]).unwrap();
        signal.stop.store(true, Ordering::Release);
        let retry = write_test_take(root.path(), 48_000, &signal, &packets).unwrap();
        let (_, saved) = retry.file.keep().unwrap();
        assert_ne!(previous, saved);
        assert_eq!(std::fs::read(previous).unwrap(), original);
        assert_eq!(hound::WavReader::open(saved).unwrap().duration(), 48_000);
    }

    #[test]
    fn storage_errors_do_not_retain_discarded_or_empty_takes() {
        let root = tempfile::tempdir().unwrap();
        let signal = Signal::default();
        assert!(
            failed_take(
                root.path(),
                &signal,
                Fault::WriteLimit(PCM_HEADER_BYTES + 1)
            )
            .is_none()
        );
        signal.discard.store(true, Ordering::Release);
        assert!(failed_take(root.path(), &signal, Fault::Sync).is_none());
        assert_eq!(
            std::fs::read_dir(root.path().join("assets/audio"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn capture_stays_exclusive_until_the_worker_releases_it() {
        let panel = Signal::try_claim().unwrap();
        let worker = panel.clone();
        drop(panel);
        assert!(Signal::in_use());
        assert!(Signal::try_claim().is_none());
        drop(worker);
        assert!(Signal::try_claim().is_some());
    }

    #[test]
    fn converts_and_downmixes_full_frames_only() {
        assert_eq!(mono(&[0_f32, 1., -1., -1., 0.75], 2), [16384, -32768]);
        assert_eq!(mono(&[32767_i16, -123], 1), [32767, -123]);
        assert_eq!(mono(&[0_u8, 128, 255], 1), [-32768, 0, 32512]);
    }

    #[test]
    fn saves_every_frame_until_stop_and_discards_unclaimed_takes() {
        let root = tempfile::tempdir().unwrap();
        let signal = Signal::default();
        let (send, packets) = flume::bounded(2);
        send.send(vec![132; 24_000]).unwrap();
        send.send(vec![-456; 24_000]).unwrap();
        signal.stop.store(true, Ordering::Release);
        let take = write_test_take(root.path(), 48_000, &signal, &packets).unwrap();
        let path = take.file.path().to_owned();
        assert!(path.starts_with(root.path().join("assets/audio")));
        assert_eq!(take.duration, 1.);
        assert_eq!(take.end, TakeEnd::Stopped);
        let reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.duration(), 48_000);
        assert_eq!(reader.spec().sample_rate, 48_000);
        assert_eq!(reader.into_samples::<i16>().last().unwrap().unwrap(), -456);
        drop(take);
        assert!(!path.exists());
    }

    #[test]
    fn stopping_drains_audio_queued_before_the_button_press() {
        let root = tempfile::tempdir().unwrap();
        let signal = Signal::default();
        let (send, packets) = flume::bounded(2);
        send.send(vec![140; 16_000]).unwrap();
        send.send(vec![-123; 8_000]).unwrap();
        signal.stop.store(true, Ordering::Release);
        let take = write_test_take(root.path(), 48_000, &signal, &packets).unwrap();
        assert_eq!(take.duration, 0.5);
        assert_eq!(take.end, TakeEnd::Stopped);
        assert_eq!(signal.peak.load(Ordering::Relaxed), 140);
        assert_eq!(signal.elapsed_ms.load(Ordering::Relaxed), 500);
    }

    #[test]
    fn stream_failure_preserves_all_queued_samples() {
        let root = tempfile::tempdir().unwrap();
        let signal = Signal::default();
        let (send, packets) = flume::bounded(2);
        send.send(vec![140; 11_025]).unwrap();
        send.send(vec![-123; 11_025]).unwrap();
        signal.failed.store(true, Ordering::Release);
        let take = write_test_take(root.path(), 44_100, &signal, &packets).unwrap();
        assert_eq!(take.end, TakeEnd::Interrupted);
        assert_eq!(take.duration, 0.5);
        assert_eq!(signal.elapsed_ms.load(Ordering::Relaxed), 500);
        let wav = hound::WavReader::open(take.file.path()).unwrap();
        assert_eq!(wav.duration(), 22_050);
        assert_eq!(wav.into_samples::<i16>().last().unwrap().unwrap(), -123);
    }

    #[test]
    fn interrupted_capture_keeps_the_valid_audio_for_the_editor() {
        let root = tempfile::tempdir().unwrap();
        let signal = Signal::default();
        let (send, packets) = flume::bounded(1);
        send.send(vec![0; 128]).unwrap();
        drop(send);
        let take = write_test_take(root.path(), 48_000, &signal, &packets).unwrap();
        assert_eq!(take.end, TakeEnd::Interrupted);
        assert_eq!(
            hound::WavReader::open(take.file.path()).unwrap().duration(),
            128
        );
        drop(take);
        assert!(write_test_take(root.path(), 48_000, &signal, &packets).is_err());
        assert_eq!(
            std::fs::read_dir(root.path().join("assets/audio"))
                .unwrap()
                .count(),
            0
        );
    }
}
