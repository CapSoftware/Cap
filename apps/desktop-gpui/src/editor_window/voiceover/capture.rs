use std::{
    io::BufWriter,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use cap_recording::feeds::microphone::MicrophoneFeed;
use cpal::{
    SampleFormat,
    traits::{DeviceTrait, StreamTrait},
};

static VOICEOVER_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
const MAX_WAV_FRAMES: u64 = (u32::MAX as u64 - 36) / 2;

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
    pub peak: AtomicU32,
    pub elapsed_ms: AtomicU32,
    failed: AtomicBool,
    _claim: Option<VoiceoverClaim>,
}

impl Signal {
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

pub(super) struct Take {
    pub file: tempfile::NamedTempFile,
    pub duration: f64,
    pub interrupted: bool,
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
    let (send, packets) = flume::bounded(64);
    let capture = signal.clone();
    let error = signal.clone();
    ensure!(!signal.stop.load(Ordering::Acquire), "Capture cancelled");
    let stream = device.build_input_stream_raw(
        &config.config(),
        config.sample_format(),
        move |data, _| {
            if data.len() < channels
                || capture.stop.load(Ordering::Acquire)
                || capture.failed.load(Ordering::Acquire)
            {
                return;
            }
            capture.ready.store(true, Ordering::Release);
            if capture.writing.load(Ordering::Acquire)
                && convert(data, channels).is_none_or(|packet| send.try_send(packet).is_err())
            {
                capture.failed.store(true, Ordering::Release);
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
    write_take(project, rate, signal, &packets)
}

fn write_take(
    project: &Path,
    rate: u32,
    signal: &Signal,
    packets: &flume::Receiver<Vec<i16>>,
) -> Result<Take> {
    let directory = project.join("assets").join("audio");
    std::fs::create_dir_all(&directory)?;
    let mut file = tempfile::Builder::new()
        .prefix("voiceover-")
        .suffix(".wav")
        .tempfile_in(directory)?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(file.as_file_mut()), spec)?;
    let mut frames = 0_u64;
    let mut last_packet = Instant::now();
    let interrupted = loop {
        let samples = match packets.recv_timeout(Duration::from_millis(25)) {
            Ok(packet) => packet,
            Err(flume::RecvTimeoutError::Timeout) => {
                let failed = signal.failed.load(Ordering::Acquire);
                if failed || signal.stop.load(Ordering::Acquire) {
                    break failed;
                }
                let timeout = if frames == 0 { 12 } else { 3 };
                if last_packet.elapsed() >= Duration::from_secs(timeout) {
                    break true;
                }
                continue;
            }
            Err(flume::RecvTimeoutError::Disconnected) => {
                break signal.failed.load(Ordering::Acquire)
                    || !signal.stop.load(Ordering::Acquire);
            }
        };
        last_packet = Instant::now();
        let count = samples.len().min((MAX_WAV_FRAMES - frames) as usize);
        let mut peak = 0;
        for sample in &samples[..count] {
            writer.write_sample(*sample)?;
            peak = peak.max(sample.unsigned_abs());
        }
        signal.peak.fetch_max(u32::from(peak), Ordering::Relaxed);
        frames += count as u64;
        signal
            .elapsed_ms
            .store((frames * 1000 / u64::from(rate)) as u32, Ordering::Relaxed);
        if frames == MAX_WAV_FRAMES {
            break true;
        }
    };
    ensure!(frames > 0, "Microphone returned no samples");
    writer.finalize()?;
    file.as_file()
        .sync_data()
        .context("Saving voiceover failed")?;
    Ok(Take {
        file,
        duration: frames as f64 / f64::from(rate),
        interrupted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let take = write_take(root.path(), 48_000, &signal, &packets).unwrap();
        let path = take.file.path().to_owned();
        assert!(path.starts_with(root.path().join("assets/audio")));
        assert_eq!(take.duration, 1.);
        assert!(!take.interrupted);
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
        let take = write_take(root.path(), 48_000, &signal, &packets).unwrap();
        assert_eq!(take.duration, 0.5);
        assert!(!take.interrupted);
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
        let take = write_take(root.path(), 44_100, &signal, &packets).unwrap();
        assert!(take.interrupted);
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
        let take = write_take(root.path(), 48_000, &signal, &packets).unwrap();
        assert!(take.interrupted);
        assert_eq!(
            hound::WavReader::open(take.file.path()).unwrap().duration(),
            128
        );
        drop(take);
        assert!(write_take(root.path(), 48_000, &signal, &packets).is_err());
        assert_eq!(
            std::fs::read_dir(root.path().join("assets/audio"))
                .unwrap()
                .count(),
            0
        );
    }
}
