use super::fragment_metadata::read_fragment_metadata;
use crate::audio::aac::{AACEncoder, AACEncoderError};
use crate::mux::segmented_stream::{
    SegmentCompletedEvent, SegmentMediaType, SegmentSender, notify_segment,
};
use crate::mux::write_behind::{AUDIO_BUDGET_BYTES, MuxSink, MuxTarget};
use cap_media_info::AudioInfo;
use ffmpeg::{format, frame};
use serde::Serialize;
use std::{
    ffi::CString,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const INIT_SEGMENT_NAME: &str = "init.mp4";
const MANIFEST_VERSION: u32 = 2;

/// Recovery probes completed .m4s files on disk, so hot flushes need not rewrite the whole manifest per segment.
const IN_PROGRESS_MANIFEST_MIN_INTERVAL: Duration = Duration::from_secs(10);

type ManifestSignature = (usize, u32, Duration, u64, usize);

fn atomic_write_json<T: Serialize>(path: &Path, data: &T) -> std::io::Result<()> {
    atomic_write_json_synced(path, data).map(|_| ())
}

fn atomic_write_json_synced<T: Serialize>(path: &Path, data: &T) -> std::io::Result<bool> {
    let temp_path = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let mut file = std::fs::File::create(&temp_path)?;
    file.write_all(json.as_bytes())?;
    file.sync_all()?;

    std::fs::rename(&temp_path, path)?;

    let synced = match path.parent() {
        Some(parent) => match std::fs::File::open(parent) {
            Ok(dir) => match dir.sync_all() {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        "Directory fsync failed after rename for {}: {e}",
                        parent.display()
                    );
                    false
                }
            },
            Err(_) => false,
        },
        None => true,
    };

    Ok(synced)
}

fn sync_file(path: &Path) {
    if let Err(e) = crate::sync_media_file(path) {
        tracing::warn!("File fsync failed for {}: {e}", path.display());
    }
}

fn sync_dir(path: &Path) {
    if let Ok(dir) = std::fs::File::open(path)
        && let Err(e) = dir.sync_all()
    {
        tracing::warn!("Directory fsync failed for {}: {e}", path.display());
    }
}

pub struct DashAudioSegmentEncoder {
    base_path: PathBuf,
    encoder: AACEncoder,
    mux: MuxSink<AudioSegmentMux>,
    segment_tx: SegmentSender,
}

struct AudioSegmentMux {
    base_path: PathBuf,
    output: format::context::Output,
    initial_padding: Duration,

    current_index: u32,

    completed_segments: Vec<AudioSegmentInfo>,
    completed_duration_total: Duration,
    completed_file_size_total: u64,
    completed_file_size_some_count: usize,

    frames_since_segment_scan: u32,

    segment_tx: SegmentSender,
    init_notified: bool,
    last_in_progress_manifest_attempt: Mutex<Option<(Instant, ManifestSignature)>>,
    last_successful_manifest_signature: Mutex<Option<ManifestSignature>>,
}

impl MuxTarget for AudioSegmentMux {
    fn output(&self) -> &format::context::Output {
        &self.output
    }

    fn output_mut(&mut self) -> &mut format::context::Output {
        &mut self.output
    }

    fn packet_written(&mut self) {
        self.try_notify_init_segment();

        self.frames_since_segment_scan += 1;
        if self.frames_since_segment_scan >= 10 {
            self.frames_since_segment_scan = 0;
            self.flush_pending_segments();
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioSegmentInfo {
    pub path: PathBuf,
    pub index: u32,
    pub duration: Duration,
    pub file_size: Option<u64>,
}

pub struct DashAudioSegmentEncoderConfig {
    pub segment_duration: Duration,
}

impl Default for DashAudioSegmentEncoderConfig {
    fn default() -> Self {
        Self {
            segment_duration: Duration::from_secs(3),
        }
    }
}

#[derive(Serialize)]
struct SegmentEntry {
    path: String,
    index: u32,
    duration: f64,
    is_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_size: Option<u64>,
}

#[derive(Serialize)]
struct Manifest {
    version: u32,
    #[serde(rename = "type")]
    manifest_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    init_segment: Option<String>,
    segments: Vec<SegmentEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_duration: Option<f64>,
    is_complete: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Encoder: {0}")]
    Encoder(#[from] AACEncoderError),
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(thiserror::Error, Debug)]
pub enum QueueFrameError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Init: {0}")]
    Init(#[from] InitError),
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
    #[error(
        "Instant audio is incomplete ({0} AAC packets lost). Saved fragments were kept for recovery."
    )]
    PacketsLost(u64),
}

impl DashAudioSegmentEncoder {
    pub fn init(
        base_path: PathBuf,
        audio_config: AudioInfo,
        config: DashAudioSegmentEncoderConfig,
    ) -> Result<Self, InitError> {
        std::fs::create_dir_all(&base_path)?;

        let manifest_path = base_path.join("dash_manifest.mpd");

        #[cfg(target_os = "windows")]
        let manifest_path_str = manifest_path.to_string_lossy().replace('\\', "/");
        #[cfg(not(target_os = "windows"))]
        let manifest_path_str = manifest_path.to_string_lossy().to_string();

        let mut output = super::dash_output::create(&manifest_path_str)?;

        let init_seg_str = INIT_SEGMENT_NAME;
        let media_seg_str = "segment_$Number%03d$.m4s";

        unsafe {
            let opts = output.as_mut_ptr();

            let set_opt = |key: &str, value: &str| {
                let k = CString::new(key).unwrap();
                let v = CString::new(value).unwrap();
                ffmpeg::ffi::av_opt_set((*opts).priv_data, k.as_ptr(), v.as_ptr(), 0);
            };

            set_opt("init_seg_name", init_seg_str);
            set_opt("media_seg_name", media_seg_str);
            set_opt(
                "seg_duration",
                &config.segment_duration.as_secs_f64().to_string(),
            );
            set_opt("use_timeline", "1");
            set_opt("use_template", "1");
            set_opt("single_file", "0");
        }

        let encoder = AACEncoder::init(audio_config, &mut output)?;
        let parameters = output
            .stream(0)
            .ok_or(ffmpeg::Error::StreamNotFound)?
            .parameters();
        let initial_padding = unsafe {
            let parameters = &*parameters.as_ptr();
            if parameters.initial_padding > 0 && parameters.sample_rate > 0 {
                Duration::from_secs_f64(
                    f64::from(parameters.initial_padding) / f64::from(parameters.sample_rate),
                )
            } else {
                Duration::ZERO
            }
        };

        output.write_header()?;

        let init_path = base_path.join(INIT_SEGMENT_NAME);
        let init_exists = init_path.exists();

        tracing::info!(
            path = %base_path.display(),
            segment_duration_secs = config.segment_duration.as_secs(),
            init_exists = init_exists,
            "Initialized DASH audio segment encoder (init.mp4 + m4s segments)"
        );

        let mux = AudioSegmentMux {
            base_path: base_path.clone(),
            output,
            initial_padding,
            current_index: 1,
            completed_segments: Vec::new(),
            completed_duration_total: Duration::ZERO,
            completed_file_size_total: 0,
            completed_file_size_some_count: 0,
            frames_since_segment_scan: 0,
            segment_tx: SegmentSender::default(),
            init_notified: false,
            last_in_progress_manifest_attempt: Mutex::new(None),
            last_successful_manifest_signature: Mutex::new(None),
        };
        let segment_tx = mux.segment_tx.clone();

        mux.write_in_progress_manifest();

        Ok(Self {
            base_path,
            encoder,
            mux: MuxSink::Direct(mux),
            segment_tx,
        })
    }

    /// Moves muxing, segment publication and manifest writes onto a
    /// dedicated writer thread so a stalled output volume no longer blocks
    /// the caller. Bytes on disk and their order are unchanged.
    pub fn enable_write_behind(&mut self) -> std::io::Result<()> {
        self.mux
            .enable_write_behind("audio-segments", AUDIO_BUDGET_BYTES)
    }

    pub fn is_write_behind(&self) -> bool {
        self.mux.is_write_behind()
    }

    pub fn set_segment_callback(&mut self, tx: std::sync::mpsc::Sender<SegmentCompletedEvent>) {
        *self
            .segment_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(tx);
        if !self.mux.is_write_behind() {
            self.mux
                .with_target(AudioSegmentMux::try_notify_init_segment);
        }
    }

    pub fn queue_frame(
        &mut self,
        frame: frame::Audio,
        timestamp: Duration,
    ) -> Result<(), QueueFrameError> {
        self.encoder
            .send_frame_to(frame, timestamp, &mut self.mux)?;

        self.mux.frame_queued();

        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), FinishError> {
        self.finish_tracking(None)
    }

    pub fn on_packet_loss(&self, report: impl FnOnce() + Send + 'static) {
        self.mux.on_packet_loss(report);
    }

    pub fn finish_instant(&mut self) -> Result<(), FinishError> {
        self.finish_tracking(self.mux.lost_packets_counter())
    }

    fn finish_tracking(&mut self, lost: Option<Arc<AtomicU64>>) -> Result<(), FinishError> {
        let encoder = &mut self.encoder;
        self.mux
            .finish(
                |mux| encoder.flush_to(mux),
                move |mux: &mut AudioSegmentMux, flush_result| {
                    let flush_result = flush_result.inspect_err(|error| {
                        tracing::warn!(%error, "Audio encoder flush failed");
                    });
                    // The writer can discard queued packets while draining, after AAC flush.
                    let packets_lost = lost.map_or(0, |count| count.load(Ordering::Relaxed));
                    mux.finish(flush_result, packets_lost)
                },
            )
            .map_err(std::io::Error::from)?
    }

    pub fn finish_with_timestamp(&mut self, _timestamp: Duration) -> Result<(), FinishError> {
        self.finish()
    }

    pub fn completed_segments(&self) -> Vec<AudioSegmentInfo> {
        self.mux
            .with_target_ref(|mux| mux.completed_segments.clone())
    }

    pub fn base_path(&self) -> &Path {
        &self.base_path
    }

    pub fn init_segment_path(&self) -> PathBuf {
        self.base_path.join(INIT_SEGMENT_NAME)
    }
}

fn manifest_write_due(
    signature: ManifestSignature,
    last_success: Option<ManifestSignature>,
    last_attempt: Option<(Instant, ManifestSignature)>,
    now: Instant,
) -> bool {
    if last_success == Some(signature) {
        return false;
    }
    let Some((attempted_at, attempt_signature)) = last_attempt else {
        return true;
    };
    let elapsed = now.saturating_duration_since(attempted_at) >= IN_PROGRESS_MANIFEST_MIN_INTERVAL;
    if last_success.is_none() {
        return signature != attempt_signature || elapsed;
    }
    // The first segment's listed duration excludes AAC priming only this encoder knows, so list it promptly.
    let first_completion = last_success.map_or(0, |last_signature| last_signature.0) == 0
        && signature.0 >= 1
        && signature != attempt_signature;
    first_completion || elapsed
}

impl AudioSegmentMux {
    fn try_notify_init_segment(&mut self) {
        if self.init_notified {
            return;
        }
        let init_path = self.base_path.join(INIT_SEGMENT_NAME);
        if let Ok(meta) = std::fs::metadata(&init_path)
            && meta.len() > 0
        {
            self.init_notified = true;
            self.notify_segment(SegmentCompletedEvent {
                path: init_path,
                index: 0,
                duration: 0.0,
                file_size: meta.len(),
                is_init: true,
                media_type: SegmentMediaType::Audio,
            });
        }
    }

    fn notify_segment(&self, event: SegmentCompletedEvent) {
        notify_segment(&self.segment_tx, event);
    }

    fn record_completed_segment(&mut self, segment: AudioSegmentInfo) {
        self.completed_duration_total += segment.duration;
        if let Some(file_size) = segment.file_size {
            self.completed_file_size_total += file_size;
            self.completed_file_size_some_count += 1;
        }
        self.completed_segments.push(segment);
    }

    fn flush_pending_segments(&mut self) {
        let mut collected = 0;
        loop {
            let index = self.current_index;
            let segment_path = self.base_path.join(format!("segment_{index:03}.m4s"));
            let metadata = match read_fragment_metadata(&segment_path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        tracing::debug!(index, %error, "Waiting for finalized segment media");
                    }
                    break;
                }
            };
            sync_file(&segment_path);
            let duration = self.presentation_duration(index, metadata.duration);

            self.record_completed_segment(AudioSegmentInfo {
                path: segment_path.clone(),
                index,
                duration,
                file_size: Some(metadata.file_size),
            });
            collected += 1;
            self.notify_segment(SegmentCompletedEvent {
                path: segment_path,
                index,
                duration: duration.as_secs_f64(),
                file_size: metadata.file_size,
                is_init: false,
                media_type: SegmentMediaType::Audio,
            });
            self.current_index += 1;
        }

        let wrote = self.write_in_progress_manifest_throttled();
        if !wrote && collected > 0 {
            sync_dir(&self.base_path);
        }
    }

    fn presentation_duration(&self, index: u32, duration: Duration) -> Duration {
        if index == 1 {
            // The first AAC fragment includes encoder priming that DASH excludes from its timeline.
            duration.saturating_sub(self.initial_padding)
        } else {
            duration
        }
    }

    fn current_segment_path(&self) -> PathBuf {
        self.base_path
            .join(format!("segment_{:03}.m4s", self.current_index))
    }

    fn write_in_progress_manifest(&self) -> bool {
        *self
            .last_in_progress_manifest_attempt
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((Instant::now(), self.manifest_signature()));
        let mut segments: Vec<SegmentEntry> = self
            .completed_segments
            .iter()
            .map(|s| SegmentEntry {
                path: s
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                index: s.index,
                duration: s.duration.as_secs_f64(),
                is_complete: true,
                file_size: s.file_size,
            })
            .collect();

        segments.push(SegmentEntry {
            path: self
                .current_segment_path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            index: self.current_index,
            duration: 0.0,
            is_complete: false,
            file_size: None,
        });

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            manifest_type: "m4s_audio_segments",
            init_segment: Some(INIT_SEGMENT_NAME.to_string()),
            segments,
            total_duration: None,
            is_complete: false,
        };

        let manifest_path = self.base_path.join("manifest.json");
        match atomic_write_json_synced(&manifest_path, &manifest) {
            Ok(true) => {
                *self
                    .last_successful_manifest_signature
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(self.manifest_signature());
                true
            }
            Ok(false) => false,
            Err(e) => {
                tracing::warn!(
                    "Failed to write audio in-progress manifest to {}: {e}",
                    manifest_path.display()
                );
                false
            }
        }
    }

    fn manifest_signature(&self) -> ManifestSignature {
        (
            self.completed_segments.len(),
            self.current_index,
            self.completed_duration_total,
            self.completed_file_size_total,
            self.completed_file_size_some_count,
        )
    }

    fn write_in_progress_manifest_throttled(&self) -> bool {
        let signature = self.manifest_signature();
        let last_success = *self
            .last_successful_manifest_signature
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let last_attempt = *self
            .last_in_progress_manifest_attempt
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manifest_write_due(signature, last_success, last_attempt, Instant::now())
            && self.write_in_progress_manifest()
    }

    fn finish(
        &mut self,
        flush_result: Result<(), ffmpeg::Error>,
        packets_lost: u64,
    ) -> Result<(), FinishError> {
        let trailer_result = self.output.write_trailer().inspect_err(|error| {
            tracing::warn!(%error, "Audio trailer publication failed");
        });

        self.try_notify_init_segment();
        self.finalize_pending_tmp_files();
        self.flush_pending_segments();

        self.collect_orphaned_segments();

        if let Err(error) = flush_result.and(trailer_result) {
            self.write_in_progress_manifest();
            return Err(error.into());
        }
        if let Err(error) = super::dash_output::verify_final_manifest(&self.base_path) {
            self.write_in_progress_manifest();
            return Err(error.into());
        }
        self.finalize_manifest(packets_lost == 0).inspect_err(|_| {
            self.write_in_progress_manifest();
        })?;
        if packets_lost != 0 {
            return Err(FinishError::PacketsLost(packets_lost));
        }

        Ok(())
    }

    fn finalize_pending_tmp_files(&self) {
        let Ok(entries) = std::fs::read_dir(&self.base_path) else {
            return;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.starts_with("segment_")
                && name.ends_with(".m4s.tmp")
                && let Ok(metadata) = read_fragment_metadata(&path)
            {
                let final_name = name.trim_end_matches(".tmp");
                let final_path = self.base_path.join(final_name);
                let file_size = metadata.file_size;

                match std::fs::rename(&path, &final_path) {
                    Ok(()) => {
                        tracing::debug!(
                            "Finalized pending audio segment: {} ({} bytes)",
                            final_path.display(),
                            file_size
                        );
                        sync_file(&final_path);
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to rename tmp audio segment {} to {}: {}",
                            path.display(),
                            final_path.display(),
                            e
                        );
                    }
                }
            }
        }
    }

    fn collect_orphaned_segments(&mut self) {
        let completed_indices: std::collections::HashSet<u32> =
            self.completed_segments.iter().map(|s| s.index).collect();

        let Ok(entries) = std::fs::read_dir(&self.base_path) else {
            return;
        };

        let mut orphaned: Vec<(u32, PathBuf)> = Vec::new();

        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.starts_with("segment_")
                && name.ends_with(".m4s")
                && !name.contains(".tmp")
                && let Some(index_str) = name
                    .strip_prefix("segment_")
                    .and_then(|s| s.strip_suffix(".m4s"))
                && let Ok(index) = index_str.parse::<u32>()
                && !completed_indices.contains(&index)
            {
                orphaned.push((index, path));
            }
        }

        orphaned.sort_by_key(|(idx, _)| *idx);

        let collected_before = self.completed_segments.len();
        for (index, segment_path) in orphaned {
            let metadata = match read_fragment_metadata(&segment_path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    tracing::warn!(index, %error, "Cannot finalize invalid segment media");
                    continue;
                }
            };
            let duration = self.presentation_duration(index, metadata.duration);
            sync_file(&segment_path);
            self.record_completed_segment(AudioSegmentInfo {
                path: segment_path.clone(),
                index,
                duration,
                file_size: Some(metadata.file_size),
            });
            self.notify_segment(SegmentCompletedEvent {
                path: segment_path,
                index,
                duration: duration.as_secs_f64(),
                file_size: metadata.file_size,
                is_init: false,
                media_type: SegmentMediaType::Audio,
            });
        }

        if self.completed_segments.len() != collected_before {
            sync_dir(&self.base_path);
        }
        self.completed_segments.sort_by_key(|s| s.index);
    }

    fn finalize_manifest(&self, is_complete: bool) -> std::io::Result<()> {
        let total_duration: Duration = self.completed_segments.iter().map(|s| s.duration).sum();

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            manifest_type: "m4s_audio_segments",
            init_segment: Some(INIT_SEGMENT_NAME.to_string()),
            segments: self
                .completed_segments
                .iter()
                .map(|s| SegmentEntry {
                    path: s
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    index: s.index,
                    duration: s.duration.as_secs_f64(),
                    is_complete: true,
                    file_size: s.file_size,
                })
                .collect(),
            total_duration: is_complete.then_some(total_duration.as_secs_f64()),
            is_complete,
        };

        let manifest_path = self.base_path.join("manifest.json");
        atomic_write_json(&manifest_path, &manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_media_info::AudioInfo;
    use std::sync::mpsc;

    fn test_audio_info() -> AudioInfo {
        AudioInfo {
            sample_format: ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            sample_rate: 48000,
            channels: 1,
            time_base: ffmpeg::Rational(1, 48000),
            buffer_size: 1024,
            is_wireless_transport: false,
        }
    }

    fn create_test_audio_frame(samples: usize, sample_num: u64) -> frame::Audio {
        let mut frame = frame::Audio::new(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            samples,
            ffmpeg::ChannelLayout::MONO,
        );
        frame.set_rate(48000);
        frame.set_pts(Some(sample_num as i64));
        let data = frame.data_mut(0);
        for (i, chunk) in data.chunks_exact_mut(4).enumerate() {
            let val: f32 = (i as f32 * 0.01).sin() * 0.5;
            chunk.copy_from_slice(&val.to_ne_bytes());
        }
        frame
    }

    fn queue_audio_segments(
        base_path: &Path,
        write_behind: bool,
    ) -> (
        DashAudioSegmentEncoder,
        mpsc::Receiver<SegmentCompletedEvent>,
    ) {
        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.to_path_buf(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig::default(),
        )
        .unwrap();
        if write_behind {
            encoder.enable_write_behind().unwrap();
        }
        let (tx, rx) = mpsc::channel();
        encoder.set_segment_callback(tx);
        for i in 0..500u64 {
            encoder
                .queue_frame(
                    create_test_audio_frame(1024, i * 1024),
                    Duration::from_secs_f64(i as f64 * 1024.0 / 48_000.0),
                )
                .unwrap();
        }
        (encoder, rx)
    }

    fn record_audio_segments(base_path: &Path, write_behind: bool) -> Vec<(u32, u64, bool)> {
        let (mut encoder, rx) = queue_audio_segments(base_path, write_behind);
        encoder.finish().unwrap();
        drop(encoder);
        rx.try_iter()
            .map(|event| (event.index, event.file_size, event.is_init))
            .collect()
    }

    #[test]
    fn instant_audio_lost_packets_keep_final_fragments_without_certifying_completion() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let (mut encoder, _events) = queue_audio_segments(path, true);
        encoder.mux.drain();
        let retained = encoder.completed_segments();
        assert!(!retained.is_empty());
        let first = std::fs::read(&retained[0].path).unwrap();
        let lost = encoder.mux.lost_packets_counter().unwrap();
        assert_eq!(lost.load(Ordering::Relaxed), 0);
        lost.store(3, Ordering::Relaxed);

        assert!(matches!(
            encoder.finish_instant(),
            Err(FinishError::PacketsLost(3))
        ));
        super::super::dash_output::verify_final_manifest(path).unwrap();
        assert_eq!(std::fs::read(&retained[0].path).unwrap(), first);
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["is_complete"], false);
        assert!(manifest.get("total_duration").is_none());
        let segments = manifest["segments"].as_array().unwrap();
        assert!(segments.len() > retained.len());
        for segment in segments {
            assert_eq!(segment["is_complete"], true);
            let fragment = path.join(segment["path"].as_str().unwrap());
            assert!(read_fragment_metadata(&fragment).unwrap().duration > Duration::ZERO);
        }
    }

    #[test]
    fn instant_audio_packet_loss_does_not_mask_manifest_io_errors() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let (mut encoder, _events) = queue_audio_segments(path, true);
        encoder.mux.drain();
        encoder
            .mux
            .lost_packets_counter()
            .unwrap()
            .store(1, Ordering::Relaxed);
        std::fs::create_dir(path.join("manifest.json.tmp")).unwrap();

        assert!(matches!(encoder.finish_instant(), Err(FinishError::Io(_))));
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["is_complete"], false);
    }

    #[test]
    fn instant_audio_zero_loss_finalizes_inline_and_queued() {
        ffmpeg::init().unwrap();
        for write_behind in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path();
            let (mut encoder, _events) = queue_audio_segments(path, write_behind);
            encoder.finish_instant().unwrap();
            let manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path.join("manifest.json")).unwrap())
                    .unwrap();
            assert_eq!(manifest["is_complete"], true);
            assert!(manifest["total_duration"].as_f64().unwrap() > 0.0);
        }
    }

    #[test]
    fn write_behind_publishes_the_same_audio_segments_as_inline_muxing() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let inline = temp.path().join("inline");
        let behind = temp.path().join("behind");

        let inline_events = record_audio_segments(&inline, false);
        let behind_events = record_audio_segments(&behind, true);

        assert!(inline_events.len() >= 3);
        assert_eq!(inline_events, behind_events);
        let files = |path: &Path| {
            let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(path)
                .unwrap()
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read(entry.path()).unwrap(),
                    )
                })
                .collect();
            files.sort();
            files
        };
        assert_eq!(files(&inline), files(&behind));
    }

    #[test]
    fn audio_manifest_and_events_match_muxer_timeline() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig {
                segment_duration: Duration::from_secs(1),
            },
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        encoder.set_segment_callback(tx);
        let mut events = Vec::new();
        for i in 0..117 {
            encoder
                .queue_frame(
                    create_test_audio_frame(1024, i * 1024),
                    Duration::from_secs_f64((i * 1024) as f64 / 48_000.0),
                )
                .unwrap();
            for event in rx.try_iter().filter(|event| !event.is_init) {
                assert_eq!(event.path.extension().unwrap(), "m4s");
                assert_eq!(
                    event.file_size,
                    std::fs::metadata(&event.path).unwrap().len()
                );
                events.push(event);
            }
        }
        encoder
            .finish_with_timestamp(Duration::from_secs(9))
            .unwrap();
        events.extend(rx.try_iter().filter(|event| !event.is_init));
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        let segments = manifest["segments"].as_array().unwrap();
        let mpd = std::fs::read_to_string(base_path.join("dash_manifest.mpd")).unwrap();
        let attribute = |text: &str, key: &str| -> Option<u64> {
            text.split_once(&format!("{key}=\""))?
                .1
                .split('"')
                .next()?
                .parse()
                .ok()
        };
        let timescale = attribute(&mpd, "timescale").unwrap() as f64;
        let mut durations = Vec::new();
        for line in mpd
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("<S "))
        {
            let duration = attribute(line, "d").unwrap() as f64 / timescale;
            let repeat_count = attribute(line, "r").unwrap_or(0);
            durations.extend(std::iter::repeat_n(duration, repeat_count as usize + 1));
        }
        assert_eq!(events.len(), segments.len());
        assert_eq!(events.len(), durations.len());
        assert!(events.len() >= 3);
        for (event, (segment, duration)) in events.iter().zip(segments.iter().zip(durations)) {
            assert!((event.duration - duration).abs() < 1e-6);
            assert!((segment["duration"].as_f64().unwrap() - duration).abs() < 1e-6);
        }
        assert!((manifest["total_duration"].as_f64().unwrap() - 2.496).abs() < 1e-6);
    }

    #[test]
    fn failed_dash_manifest_publication_retains_audio_without_claiming_completion() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let base_path = directory.path().to_path_buf();
        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig {
                segment_duration: Duration::from_secs(1),
            },
        )
        .unwrap();
        for i in 0..60 {
            encoder
                .queue_frame(
                    create_test_audio_frame(1024, i * 1024),
                    Duration::from_secs_f64((i * 1024) as f64 / 48_000.0),
                )
                .unwrap();
        }
        let retained_segments: Vec<_> = encoder
            .completed_segments()
            .iter()
            .map(|segment| (segment.path.clone(), std::fs::read(&segment.path).unwrap()))
            .collect();
        assert!(!retained_segments.is_empty());
        let manifest_path = base_path.join("dash_manifest.mpd");
        if manifest_path.exists() {
            std::fs::remove_file(&manifest_path).unwrap();
        }
        std::fs::create_dir(&manifest_path).unwrap();

        assert!(encoder.finish().is_err());

        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["is_complete"], false);
        assert!(!encoder.completed_segments().is_empty());
        assert!(encoder.init_segment_path().is_file());
        for (path, bytes) in retained_segments {
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn dash_audio_encoder_creates_init_segment() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig {
                segment_duration: Duration::from_secs(1),
            },
        )
        .unwrap();

        let frame = create_test_audio_frame(1024, 0);
        encoder
            .queue_frame(frame, Duration::from_millis(0))
            .unwrap();

        let manifest_path = base_path.join("manifest.json");
        assert!(manifest_path.exists(), "manifest.json should exist");

        let content = std::fs::read_to_string(&manifest_path).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(manifest["type"], "m4s_audio_segments");
        assert!(!manifest["is_complete"].as_bool().unwrap());
    }

    #[test]
    fn dash_audio_segment_callback_fires() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let (tx, rx) = mpsc::channel::<SegmentCompletedEvent>();

        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig {
                segment_duration: Duration::from_millis(100),
            },
        )
        .unwrap();
        encoder.set_segment_callback(tx);

        let mut sample_offset: u64 = 0;
        for i in 0..100 {
            let frame = create_test_audio_frame(1024, sample_offset);
            sample_offset += 1024;
            let ts = Duration::from_millis(i * 21);
            encoder.queue_frame(frame, ts).unwrap();
        }

        encoder.finish().unwrap();

        let events: Vec<SegmentCompletedEvent> = rx.try_iter().collect();

        let init_events: Vec<&SegmentCompletedEvent> =
            events.iter().filter(|e| e.is_init).collect();
        assert!(
            !init_events.is_empty(),
            "should receive at least one init event"
        );
        assert_eq!(init_events[0].media_type, SegmentMediaType::Audio);

        let non_init: Vec<&SegmentCompletedEvent> = events.iter().filter(|e| !e.is_init).collect();

        for event in &non_init {
            assert_eq!(event.media_type, SegmentMediaType::Audio);
        }
    }

    #[test]
    fn dash_audio_finalize_marks_complete() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig {
                segment_duration: Duration::from_millis(100),
            },
        )
        .unwrap();

        let mut sample_offset: u64 = 0;
        for i in 0..50 {
            let frame = create_test_audio_frame(1024, sample_offset);
            sample_offset += 1024;
            let ts = Duration::from_millis(i * 21);
            encoder.queue_frame(frame, ts).unwrap();
        }

        encoder.finish().unwrap();

        let manifest_path = base_path.join("manifest.json");
        let content = std::fs::read_to_string(&manifest_path).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&content).unwrap();

        assert!(manifest["is_complete"].as_bool().unwrap());
        assert!(manifest["total_duration"].is_number());
    }

    #[test]
    fn throttled_audio_manifest_lists_first_segment_promptly_then_throttles() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig::default(),
        )
        .unwrap();
        let manifest_path = base_path.join("manifest.json");
        let initial = std::fs::read(&manifest_path).unwrap();
        encoder.mux.with_target(|mux| {
            mux.record_completed_segment(AudioSegmentInfo {
                path: base_path.join("segment_001.m4s"),
                index: 1,
                duration: Duration::from_secs(3),
                file_size: Some(10),
            });
            mux.current_index = 2;
            mux.write_in_progress_manifest_throttled();
        });
        let first = std::fs::read(&manifest_path).unwrap();
        assert_ne!(first, initial);
        encoder.mux.with_target(|mux| {
            mux.record_completed_segment(AudioSegmentInfo {
                path: base_path.join("segment_002.m4s"),
                index: 2,
                duration: Duration::from_secs(3),
                file_size: Some(10),
            });
            mux.current_index = 3;
            mux.write_in_progress_manifest_throttled();
        });
        assert_eq!(std::fs::read(&manifest_path).unwrap(), first);
        encoder
            .mux
            .with_target(|mux| mux.write_in_progress_manifest());
        assert_ne!(std::fs::read(&manifest_path).unwrap(), first);
    }

    #[test]
    fn flush_retries_throttled_audio_manifest_after_interval_without_new_segment() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig::default(),
        )
        .unwrap();
        let manifest_path = base_path.join("manifest.json");
        encoder.mux.with_target(|mux| {
            mux.record_completed_segment(AudioSegmentInfo {
                path: base_path.join("segment_001.m4s"),
                index: 1,
                duration: Duration::from_secs(3),
                file_size: Some(10),
            });
            mux.current_index = 2;
            mux.flush_pending_segments();
        });
        let first = std::fs::read(&manifest_path).unwrap();
        encoder.mux.with_target(|mux| {
            mux.record_completed_segment(AudioSegmentInfo {
                path: base_path.join("segment_002.m4s"),
                index: 2,
                duration: Duration::from_secs(3),
                file_size: Some(10),
            });
            mux.current_index = 3;
            mux.flush_pending_segments();
        });
        assert_eq!(std::fs::read(&manifest_path).unwrap(), first);
        encoder.mux.with_target(|mux| {
            *mux.last_in_progress_manifest_attempt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Instant::now()
                .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
                .map(|attempted_at| (attempted_at, (1, 2, Duration::from_secs(3), 10, 1)));
            *mux.last_successful_manifest_signature
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                Some((1, 2, Duration::from_secs(3), 10, 1));
            mux.flush_pending_segments();
        });
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        let complete = manifest["segments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|segment| segment["is_complete"].as_bool().unwrap())
            .count();
        assert_eq!(complete, 2);
    }

    #[test]
    fn audio_manifest_writes_once_before_first_segment_closes() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = DashAudioSegmentEncoder::init(
            base_path.clone(),
            test_audio_info(),
            DashAudioSegmentEncoderConfig::default(),
        )
        .unwrap();
        let manifest_path = base_path.join("manifest.json");
        let metadata = std::fs::metadata(&manifest_path).unwrap();
        let mut seen: Option<(std::time::SystemTime, u64, Vec<u8>)> = Some((
            metadata.modified().unwrap(),
            metadata.len(),
            std::fs::read(&manifest_path).unwrap(),
        ));
        let mut flush = |encoder: &mut DashAudioSegmentEncoder| {
            encoder.mux.with_target(|mux| mux.flush_pending_segments());
            let metadata = std::fs::metadata(&manifest_path).unwrap();
            let current = (
                metadata.modified().unwrap(),
                metadata.len(),
                std::fs::read(&manifest_path).unwrap(),
            );
            let changed = seen.as_ref() != Some(&current);
            if changed {
                seen = Some(current);
            }
            changed
        };
        let mut writes = 1u32;
        for _ in 0..5 {
            writes += u32::from(flush(&mut encoder));
        }
        assert_eq!(writes, 1);
        encoder.mux.with_target(|mux| {
            mux.record_completed_segment(AudioSegmentInfo {
                path: base_path.join("segment_001.m4s"),
                index: 1,
                duration: Duration::from_secs(3),
                file_size: Some(10),
            });
            mux.current_index = 2;
        });
        writes += u32::from(flush(&mut encoder));
        assert_eq!(writes, 2);
        for _ in 0..3 {
            writes += u32::from(flush(&mut encoder));
        }
        assert_eq!(writes, 2);
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        let complete = manifest["segments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|segment| segment["is_complete"].as_bool().unwrap())
            .count();
        assert_eq!(complete, 1);
    }

    #[test]
    fn manifest_write_due_covers_never_succeeded_first_completion_and_backoff() {
        let now = Instant::now();
        let empty = (0, 1, Duration::ZERO, 0, 0);
        let first = (1, 2, Duration::from_secs(3), 10, 1);
        let second = (2, 3, Duration::from_secs(6), 20, 2);
        let past = now
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .unwrap();
        assert!(manifest_write_due(first, None, None, now));
        assert!(manifest_write_due(first, None, Some((now, empty)), now));
        assert!(!manifest_write_due(first, None, Some((now, first)), now));
        assert!(manifest_write_due(first, None, Some((past, first)), now));
        assert!(!manifest_write_due(first, Some(first), None, now));
        assert!(manifest_write_due(
            first,
            Some(empty),
            Some((now, empty)),
            now
        ));
        assert!(!manifest_write_due(
            first,
            Some(empty),
            Some((now, first)),
            now
        ));
        assert!(!manifest_write_due(
            second,
            Some(first),
            Some((now, first)),
            now
        ));
        assert!(manifest_write_due(
            second,
            Some(first),
            Some((past, first)),
            now
        ));
        assert!(manifest_write_due(second, Some(first), None, now));
    }
}
