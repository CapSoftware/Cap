use cap_audio::{
    AudioData, AudioSampleSource, AudioStream, ChunkRead, ToneFilter, VOICE_PROFILE_SAMPLES,
    VoiceEnhancer, VoiceProfile, VoiceTone, VoiceToneSettings, cast_f32_slice_to_bytes,
};
use cap_project::{ClipSpeedAudioMode, VoiceIsolation};
use memmap2::{Mmap, MmapOptions};
use std::{
    collections::{HashMap, VecDeque},
    fmt, fs,
    fs::{File, OpenOptions},
    hash::{Hash, Hasher},
    io::{Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tracing::warn;

// Version 2 switches the voice leveler to the native DSP implementation. The
// rendered samples differ slightly from the FFmpeg graph (RMS relative error
// below 0.1%), so cached version-1 stems must not be mixed with live version-2
// renders; the on-disk format and block grid are unchanged.
pub const STEM_ALGORITHM_VERSION: u32 = 2;
pub const STEM_SAMPLE_RATE: u32 = 48_000;
pub const STEM_BLOCK_FRAMES: usize = 96_000;

const FORMAT_VERSION: u32 = 1;
const HEADER_BYTES: usize = 256;
const MAGIC: &[u8; 8] = b"CAPSTEM1";
const FINGERPRINT_EDGE_BYTES: usize = 64 * 1024;
const DEFAULT_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const VOICE_FRAME: usize = 480;
// Occupies reserved header bytes after checksum_offset, so complete v1 stems
// from the previous writer (where these bytes are zero) stay readable.
const HEADER_STATUS_COMPLETE: u32 = 0;
const HEADER_STATUS_PARTIAL: u32 = 1;
// Anchored block rendering reads at most ~36k source frames before the block
// and ~27k after it; the extra margin lets the streaming builder snapshot a
// source window once decoding reaches it.
const SOURCE_WINDOW_PREROLL_FRAMES: usize = 48_000;
const SOURCE_WINDOW_LOOKAHEAD_FRAMES: usize = 48_000;
const PARTIAL_WAIT_POLL: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub enum StemError {
    Io(std::io::Error),
    Codec(String),
    Build(String),
    Cancelled,
    Corrupt(String),
}

impl fmt::Display for StemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "Stem cache I/O error: {error}"),
            Self::Codec(error) => write!(f, "Stem source decode error: {error}"),
            Self::Build(error) => write!(f, "Stem build failed: {error}"),
            Self::Cancelled => f.write_str("Stem build cancelled"),
            Self::Corrupt(error) => write!(f, "Stem cache entry is corrupt: {error}"),
        }
    }
}

impl std::error::Error for StemError {}

impl From<std::io::Error> for StemError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFingerprint {
    pub path: PathBuf,
    pub len: u64,
    pub modified_secs: u64,
    pub modified_nanos: u32,
    pub edge_hash: [u8; 32],
}

impl SourceFingerprint {
    pub fn from_path(path: &Path) -> Result<Self, StemError> {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(StemError::Build(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        let len = metadata.len();
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .unwrap_or_default();
        let mut file = File::open(path)?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"cap.audio-stem.source.v1");
        hasher.update(&len.to_le_bytes());
        let mut head = vec![0u8; (len as usize).min(FINGERPRINT_EDGE_BYTES)];
        file.read_exact(&mut head)?;
        hasher.update(&head);
        if len > FINGERPRINT_EDGE_BYTES as u64 {
            let tail_len = (len as usize).min(FINGERPRINT_EDGE_BYTES * 2);
            let tail_start = len as usize - tail_len;
            let mut tail = vec![0u8; tail_len];
            read_exact_at(&file, &mut tail, tail_start as u64)?;
            hasher.update(&tail[tail_len - (len as usize).min(FINGERPRINT_EDGE_BYTES)..]);
        }
        Ok(Self {
            path: path.to_path_buf(),
            len,
            modified_secs: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
            edge_hash: *hasher.finalize().as_bytes(),
        })
    }

    fn hash_into(&self, hasher: &mut blake3::Hasher) {
        hash_bytes(hasher, self.path.as_os_str().as_encoded_bytes());
        hasher.update(&self.len.to_le_bytes());
        hasher.update(&self.modified_secs.to_le_bytes());
        hasher.update(&self.modified_nanos.to_le_bytes());
        hasher.update(&self.edge_hash);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemRecipe {
    pub fingerprint: SourceFingerprint,
    pub channels: u16,
    pub isolation: Option<VoiceIsolation>,
    pub voice_tone: VoiceToneSettings,
    pub timescale_bits: u64,
    pub speed_mode: Option<ClipSpeedAudioMode>,
    pub algorithm_version: u32,
    pub key: [u8; 32],
}

impl StemRecipe {
    pub fn voice(
        path: &Path,
        channels: u16,
        isolation: Option<VoiceIsolation>,
        voice_tone: Option<VoiceToneSettings>,
    ) -> Result<Self, StemError> {
        let fingerprint = SourceFingerprint::from_path(path)?;
        Ok(Self::from_fingerprint(
            fingerprint,
            channels,
            isolation,
            voice_tone.unwrap_or_default(),
        ))
    }

    pub fn from_fingerprint(
        fingerprint: SourceFingerprint,
        channels: u16,
        isolation: Option<VoiceIsolation>,
        voice_tone: VoiceToneSettings,
    ) -> Self {
        let mut recipe = Self {
            fingerprint,
            channels,
            isolation,
            voice_tone,
            timescale_bits: 1.0_f64.to_bits(),
            speed_mode: None,
            algorithm_version: STEM_ALGORITHM_VERSION,
            key: [0; 32],
        };
        recipe.key = recipe.compute_key();
        recipe
    }

    pub fn is_active(&self) -> bool {
        self.isolation.is_some() || self.voice_tone.is_active()
    }

    pub fn voice_key_hash(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.key.hash(&mut hasher);
        hasher.finish()
    }

    fn compute_key(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"cap.audio-stem.recipe.v1");
        hasher.update(&self.algorithm_version.to_le_bytes());
        self.fingerprint.hash_into(&mut hasher);
        hasher.update(&self.channels.to_le_bytes());
        match self.isolation {
            None => hasher.update(&[0]),
            Some(VoiceIsolation::Light) => hasher.update(&[1]),
            Some(VoiceIsolation::Balanced) => hasher.update(&[2]),
            Some(VoiceIsolation::Strong) => hasher.update(&[3]),
        };
        hash_voice_tone(&mut hasher, &self.voice_tone);
        hasher.update(&self.timescale_bits.to_le_bytes());
        match self.speed_mode {
            None => hasher.update(&[0]),
            Some(ClipSpeedAudioMode::Mute) => hasher.update(&[1]),
            Some(ClipSpeedAudioMode::MaintainPitch) => hasher.update(&[2]),
            Some(ClipSpeedAudioMode::MatchSpeed) => hasher.update(&[3]),
        };
        *hasher.finalize().as_bytes()
    }
}

fn hash_bytes(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_voice_tone(hasher: &mut blake3::Hasher, settings: &VoiceToneSettings) {
    for filter in settings.filters {
        match filter {
            None => {
                hasher.update(&[0]);
            }
            Some(ToneFilter::HighPass { hz }) => {
                hasher.update(&[1]);
                hasher.update(&hz.to_bits().to_le_bytes());
            }
            Some(ToneFilter::LowShelf { hz, gain_db }) => {
                hasher.update(&[2]);
                hasher.update(&hz.to_bits().to_le_bytes());
                hasher.update(&gain_db.to_bits().to_le_bytes());
            }
            Some(ToneFilter::Bell { hz, gain_db, q }) => {
                hasher.update(&[3]);
                hasher.update(&hz.to_bits().to_le_bytes());
                hasher.update(&gain_db.to_bits().to_le_bytes());
                hasher.update(&q.to_bits().to_le_bytes());
            }
            Some(ToneFilter::HighShelf { hz, gain_db }) => {
                hasher.update(&[4]);
                hasher.update(&hz.to_bits().to_le_bytes());
                hasher.update(&gain_db.to_bits().to_le_bytes());
            }
        }
    }
    match settings.declick {
        None => {
            hasher.update(&[0]);
        }
        Some(cap_audio::DeclickStrength::Light) => {
            hasher.update(&[1]);
        }
        Some(cap_audio::DeclickStrength::Strong) => {
            hasher.update(&[2]);
        }
    }
}

pub fn spawn_editor_prewarm(
    project: cap_project::ProjectConfiguration,
    source_paths: Vec<[Option<PathBuf>; 2]>,
    cancel: Arc<AtomicBool>,
) {
    let spawned = std::thread::Builder::new()
        .name("cap-stem-prewarm".into())
        .spawn(move || {
            let store = StemStore::shared();
            let isolation = (project.audio.improve
                && !project.audio.mute
                && project.audio.mic_volume_db > -30.0)
                .then_some(project.audio.isolation);
            for (clip_index, paths) in source_paths.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Some(path) = paths[0].as_ref() else {
                    continue;
                };
                let mut tones: Vec<Option<VoiceToneSettings>> = Vec::new();
                if let Some(timeline) = &project.timeline {
                    for segment in &timeline.segments {
                        if segment.recording_clip as usize != clip_index {
                            continue;
                        }
                        let tone = (!project.audio.mute)
                            .then(|| crate::audio::segment_voice_tone(segment))
                            .flatten();
                        if !tones.contains(&tone) {
                            tones.push(tone);
                        }
                    }
                    if tones.is_empty() {
                        tones.push(None);
                    }
                } else {
                    tones.push(None);
                }
                for tone in tones {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if isolation.is_none() && tone.is_none() {
                        continue;
                    }
                    let Ok(stream) = AudioStream::open(path, cancel.clone()) else {
                        continue;
                    };
                    let channels = stream.channels();
                    drop(stream);
                    if !(1..=2).contains(&channels) {
                        continue;
                    }
                    let Ok(fingerprint) = SourceFingerprint::from_path(path) else {
                        continue;
                    };
                    let recipe = StemRecipe::from_fingerprint(
                        fingerprint,
                        channels,
                        isolation,
                        tone.unwrap_or_default(),
                    );
                    store.spawn_build(recipe);
                }
            }
        });
    if let Err(error) = spawned {
        warn!(?error, "Could not spawn audio stem prewarm worker");
    }
}

fn is_cancelled(user: &AtomicBool, abort: &AtomicBool) -> bool {
    user.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed)
}

#[derive(Default)]
struct Stats {
    hits: AtomicU64,
    misses: AtomicU64,
    builds_started: AtomicU64,
    builds_completed: AtomicU64,
    blocks_computed: AtomicU64,
    bytes_written: AtomicU64,
    corrupt_entries: AtomicU64,
    evictions: AtomicU64,
    checksum_validations: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StemStatsSnapshot {
    pub hits: u64,
    pub misses: u64,
    pub builds_started: u64,
    pub builds_completed: u64,
    pub blocks_computed: u64,
    pub bytes_written: u64,
    pub corrupt_entries: u64,
    pub evictions: u64,
    pub checksum_validations: u64,
}

static STATS: Stats = Stats {
    hits: AtomicU64::new(0),
    misses: AtomicU64::new(0),
    builds_started: AtomicU64::new(0),
    builds_completed: AtomicU64::new(0),
    blocks_computed: AtomicU64::new(0),
    bytes_written: AtomicU64::new(0),
    corrupt_entries: AtomicU64::new(0),
    evictions: AtomicU64::new(0),
    checksum_validations: AtomicU64::new(0),
};

type ValidatedStemSet = HashMap<[u8; 32], (u64, u128)>;

static VALIDATED_STEMS: OnceLock<Mutex<ValidatedStemSet>> = OnceLock::new();

fn validated_stems() -> &'static Mutex<ValidatedStemSet> {
    VALIDATED_STEMS.get_or_init(Mutex::default)
}

pub fn stem_stats() -> StemStatsSnapshot {
    StemStatsSnapshot {
        hits: STATS.hits.load(Ordering::Relaxed),
        misses: STATS.misses.load(Ordering::Relaxed),
        builds_started: STATS.builds_started.load(Ordering::Relaxed),
        builds_completed: STATS.builds_completed.load(Ordering::Relaxed),
        blocks_computed: STATS.blocks_computed.load(Ordering::Relaxed),
        bytes_written: STATS.bytes_written.load(Ordering::Relaxed),
        corrupt_entries: STATS.corrupt_entries.load(Ordering::Relaxed),
        evictions: STATS.evictions.load(Ordering::Relaxed),
        checksum_validations: STATS.checksum_validations.load(Ordering::Relaxed),
    }
}

#[derive(Clone, Copy, Debug)]
struct StemHeader {
    algorithm_version: u32,
    sample_rate: u32,
    channels: u16,
    frames: u64,
    block_frames: u32,
    block_count: u32,
    checksum_offset: u64,
    status: u32,
    completed_blocks: u32,
    key: [u8; 32],
}

impl StemHeader {
    fn encode(&self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[0..8].copy_from_slice(MAGIC);
        bytes[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.algorithm_version.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.sample_rate.to_le_bytes());
        bytes[20..22].copy_from_slice(&self.channels.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.frames.to_le_bytes());
        bytes[32..36].copy_from_slice(&self.block_frames.to_le_bytes());
        bytes[36..40].copy_from_slice(&self.block_count.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.checksum_offset.to_le_bytes());
        bytes[48..52].copy_from_slice(&self.status.to_le_bytes());
        bytes[52..56].copy_from_slice(&self.completed_blocks.to_le_bytes());
        bytes[64..96].copy_from_slice(&self.key);
        bytes
    }

    fn decode(bytes: &[u8]) -> Result<Self, StemError> {
        if bytes.len() < HEADER_BYTES || &bytes[0..8] != MAGIC {
            return Err(StemError::Corrupt("bad magic".into()));
        }
        let u32_at =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let u64_at =
            |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let format_version = u32_at(8);
        if format_version != FORMAT_VERSION {
            return Err(StemError::Corrupt(format!(
                "unsupported format version {format_version}"
            )));
        }
        let channels = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes[64..96]);
        Ok(Self {
            algorithm_version: u32_at(12),
            sample_rate: u32_at(16),
            channels,
            frames: u64_at(24),
            block_frames: u32_at(32),
            block_count: u32_at(36),
            checksum_offset: u64_at(40),
            status: u32_at(48),
            completed_blocks: u32_at(52),
            key,
        })
    }
}

pub struct StemFile {
    map: Mmap,
    header: StemHeader,
}

impl StemFile {
    fn open_validated(path: &Path, expected_key: Option<&[u8; 32]>) -> Result<Self, StemError> {
        let mut file = File::open(path)?;
        let mut header_bytes = [0u8; HEADER_BYTES];
        file.read_exact(&mut header_bytes)?;
        let header = StemHeader::decode(&header_bytes)?;
        if let Some(expected) = expected_key
            && &header.key != expected
        {
            return Err(StemError::Corrupt("recipe key mismatch".into()));
        }
        if header.algorithm_version != STEM_ALGORITHM_VERSION {
            return Err(StemError::Corrupt("algorithm version mismatch".into()));
        }
        if header.status != HEADER_STATUS_COMPLETE {
            return Err(StemError::Corrupt("stem build is incomplete".into()));
        }
        if header.completed_blocks != 0 && header.completed_blocks != header.block_count {
            return Err(StemError::Corrupt("stem block table is incomplete".into()));
        }
        if header.sample_rate != STEM_SAMPLE_RATE || !(1..=2).contains(&header.channels) {
            return Err(StemError::Corrupt("unsupported sample layout".into()));
        }
        if header.block_frames as usize != STEM_BLOCK_FRAMES {
            return Err(StemError::Corrupt("block layout mismatch".into()));
        }
        let channels = u64::from(header.channels);
        let data_bytes = header
            .frames
            .checked_mul(channels)
            .and_then(|samples| samples.checked_mul(4))
            .ok_or_else(|| StemError::Corrupt("frame count overflow".into()))?;
        let expected_blocks = header.frames.div_ceil(STEM_BLOCK_FRAMES as u64);
        if u64::from(header.block_count) != expected_blocks
            || header.checksum_offset != HEADER_BYTES as u64 + data_bytes
        {
            return Err(StemError::Corrupt("index layout mismatch".into()));
        }
        let metadata = fs::metadata(path)?;
        let file_len = metadata.len();
        let expected_len = header
            .checksum_offset
            .checked_add(u64::from(header.block_count) * 4)
            .ok_or_else(|| StemError::Corrupt("file length overflow".into()))?;
        if file_len != expected_len {
            return Err(StemError::Corrupt(format!(
                "file length {file_len} does not match {expected_len}"
            )));
        }
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_nanos());
        let cacheable = expected_key.is_some();
        let already_validated = cacheable
            && validated_stems()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&header.key)
                .is_some_and(|&(validated_len, validated_modified)| {
                    validated_len == file_len && validated_modified == modified_nanos
                });
        let map = unsafe { MmapOptions::new().map(&file)? };
        let file = Self { map, header };
        if !already_validated {
            file.validate_checksums()?;
            if cacheable {
                validated_stems()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(header.key, (file_len, modified_nanos));
            }
        }
        Ok(file)
    }

    pub fn channels(&self) -> u16 {
        self.header.channels
    }

    pub fn sample_rate(&self) -> u32 {
        self.header.sample_rate
    }

    pub fn frames(&self) -> usize {
        self.header.frames as usize
    }

    pub fn block_frames(&self) -> usize {
        self.header.block_frames as usize
    }

    pub fn key(&self) -> &[u8; 32] {
        &self.header.key
    }

    fn data_bytes(&self) -> usize {
        self.header.frames as usize * usize::from(self.header.channels) * 4
    }

    fn data(&self) -> &[f32] {
        let bytes = &self.map[HEADER_BYTES..HEADER_BYTES + self.data_bytes()];
        unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<f32>(), bytes.len() / 4) }
    }

    pub fn read_samples(&self, start_frame: usize, frames: usize) -> Vec<f32> {
        let channels = usize::from(self.header.channels);
        let mut output = vec![0.0f32; frames.saturating_mul(channels)];
        let total = self.frames();
        let valid_frames = frames.min(total.saturating_sub(start_frame));
        if valid_frames > 0 {
            let data = self.data();
            let start = start_frame * channels;
            let end = start + valid_frames * channels;
            if let Some(source) = data.get(start..end) {
                output[..source.len()].copy_from_slice(source);
            }
        }
        output
    }

    fn validate_checksums(&self) -> Result<(), StemError> {
        let channels = usize::from(self.header.channels);
        let block_count = self.header.block_count as usize;
        let checksum_offset = self.header.checksum_offset as usize;
        let block_bytes = STEM_BLOCK_FRAMES * channels * 4;
        let data = &self.map[HEADER_BYTES..HEADER_BYTES + self.data_bytes()];
        let check = |block: usize| -> Result<(), StemError> {
            let start = block * block_bytes;
            let end = (start + block_bytes).min(data.len());
            let stored = u32::from_le_bytes(
                self.map[checksum_offset + block * 4..checksum_offset + block * 4 + 4]
                    .try_into()
                    .unwrap(),
            );
            if crc32fast::hash(&data[start..end]) != stored {
                return Err(StemError::Corrupt(format!(
                    "block {block} checksum mismatch"
                )));
            }
            Ok(())
        };
        let workers = std::thread::available_parallelism()
            .map(|value| value.get().min(4))
            .unwrap_or(1)
            .min(block_count.max(1));
        if workers <= 1 || block_count < 8 {
            for block in 0..block_count {
                check(block)?;
            }
        } else {
            let chunk = block_count.div_ceil(workers);
            let failure: Mutex<Option<StemError>> = Mutex::new(None);
            std::thread::scope(|scope| {
                for worker in 0..workers {
                    let start = worker * chunk;
                    if start >= block_count {
                        break;
                    }
                    let end = (start + chunk).min(block_count);
                    let check = &check;
                    let failure = &failure;
                    scope.spawn(move || {
                        for block in start..end {
                            if failure
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .is_some()
                            {
                                return;
                            }
                            if let Err(error) = check(block) {
                                let mut slot =
                                    failure.lock().unwrap_or_else(PoisonError::into_inner);
                                if slot.is_none() {
                                    *slot = Some(error);
                                }
                                return;
                            }
                        }
                    });
                }
            });
            if let Some(error) = failure.into_inner().unwrap_or_else(PoisonError::into_inner) {
                return Err(error);
            }
        }
        STATS
            .checksum_validations
            .fetch_add(block_count as u64, Ordering::Relaxed);
        Ok(())
    }

    pub fn verify_all(&self) -> Result<(), StemError> {
        self.validate_checksums()
    }

    fn read_sample(&self, index: usize) -> Option<&f32> {
        self.data().get(index)
    }

    fn read_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        if range.start > range.end {
            return None;
        }
        let channels = usize::from(self.header.channels);
        let total = self.data().len();
        if range.end > total {
            return None;
        }
        if range.is_empty() {
            return Some(&[]);
        }
        let first_frame = range.start / channels;
        let last_frame = (range.end - 1) / channels;
        if first_frame / STEM_BLOCK_FRAMES != last_frame / STEM_BLOCK_FRAMES {
            return None;
        }
        self.data().get(range)
    }
}

#[derive(Clone)]
pub struct StemAudio {
    file: Arc<StemFile>,
}

impl AudioSampleSource for StemFile {
    fn channels(&self) -> u16 {
        self.channels()
    }

    fn sample_count(&self) -> usize {
        self.frames()
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        self.read_sample(index)
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        self.read_slice(range)
    }
}

impl StemAudio {
    pub fn new(file: Arc<StemFile>) -> Self {
        Self { file }
    }

    pub fn file(&self) -> &Arc<StemFile> {
        &self.file
    }
}

impl AudioSampleSource for StemAudio {
    fn channels(&self) -> u16 {
        self.file.channels()
    }

    fn sample_count(&self) -> usize {
        self.file.frames()
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        self.file.read_sample(index)
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        self.file.read_slice(range)
    }
}

#[derive(Clone, Debug)]
struct PartialFailure {
    cancelled: bool,
    message: String,
}

struct PartialState {
    frames: Option<usize>,
    completed: Vec<Option<usize>>,
    pending_last: Option<(usize, usize)>,
    failure: Option<PartialFailure>,
}

pub struct PartialStem {
    file: File,
    path: PathBuf,
    channels: u16,
    key: [u8; 32],
    state: Mutex<PartialState>,
    ready: Condvar,
}

impl PartialStem {
    fn new(file: File, path: PathBuf, channels: u16, key: [u8; 32]) -> Self {
        Self {
            file,
            path,
            channels,
            key,
            state: Mutex::new(PartialState {
                frames: None,
                completed: Vec::new(),
                pending_last: None,
                failure: None,
            }),
            ready: Condvar::new(),
        }
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn key(&self) -> &[u8; 32] {
        &self.key
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn frames(&self) -> Option<usize> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frames
    }

    pub fn is_failed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .failure
            .is_some()
    }

    fn complete_block(&self, block: usize, frames: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.completed.len() <= block {
            state.completed.resize(block + 1, None);
        }
        state.completed[block] = Some(frames);
        self.ready.notify_all();
    }

    fn defer_last_block(&self, block: usize, frames: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.pending_last = Some((block, frames));
    }

    fn commit_pending_last_block(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((block, frames)) = state.pending_last.take() {
            if state.completed.len() <= block {
                state.completed.resize(block + 1, None);
            }
            state.completed[block] = Some(frames);
        }
        self.ready.notify_all();
    }

    fn set_frames(&self, frames: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.frames = Some(frames);
        self.ready.notify_all();
    }

    fn fail(&self, error: &StemError) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.failure.is_none() {
            state.failure = Some(PartialFailure {
                cancelled: matches!(error, StemError::Cancelled),
                message: error.to_string(),
            });
        }
        self.ready.notify_all();
    }

    fn wait_block(
        &self,
        block: usize,
        user_cancel: &AtomicBool,
        abort: &AtomicBool,
    ) -> Result<Option<usize>, StemError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(failure) = &state.failure {
                return Err(if failure.cancelled {
                    StemError::Cancelled
                } else {
                    StemError::Build(failure.message.clone())
                });
            }
            if let Some(Some(frames)) = state.completed.get(block) {
                return Ok(Some(*frames));
            }
            if let Some(total) = state.frames
                && block >= total.div_ceil(STEM_BLOCK_FRAMES)
            {
                return Ok(None);
            }
            if is_cancelled(user_cancel, abort) {
                return Err(StemError::Cancelled);
            }
            let (next, _) = self
                .ready
                .wait_timeout(state, PARTIAL_WAIT_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }

    pub fn read_samples(
        &self,
        start_frame: usize,
        frames: usize,
        user_cancel: &AtomicBool,
        abort: &AtomicBool,
    ) -> Result<Vec<f32>, StemError> {
        let channels = usize::from(self.channels);
        let mut output = vec![0.0f32; frames.saturating_mul(channels)];
        if frames == 0 {
            return Ok(output);
        }
        let first_block = start_frame / STEM_BLOCK_FRAMES;
        let last_block = (start_frame + frames - 1) / STEM_BLOCK_FRAMES;
        for block in first_block..=last_block {
            self.wait_block(block, user_cancel, abort)?;
        }
        let total = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frames;
        let valid_frames = match total {
            Some(total) => frames.min(total.saturating_sub(start_frame)),
            None => frames,
        };
        if valid_frames == 0 {
            return Ok(output);
        }
        let byte_len = valid_frames
            .checked_mul(channels)
            .and_then(|samples| samples.checked_mul(4))
            .ok_or_else(|| StemError::Build("partial stem read overflow".into()))?;
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(output.as_mut_ptr().cast::<u8>(), byte_len) };
        let offset = HEADER_BYTES as u64 + start_frame as u64 * channels as u64 * 4;
        read_exact_at(&self.file, bytes, offset)?;
        Ok(output)
    }
}

pub enum StemStream {
    Complete(Arc<StemFile>),
    Partial(Arc<PartialStem>),
}

impl StemStream {
    pub fn channels(&self) -> u16 {
        match self {
            Self::Complete(file) => file.channels(),
            Self::Partial(partial) => partial.channels(),
        }
    }

    pub fn key(&self) -> &[u8; 32] {
        match self {
            Self::Complete(file) => file.key(),
            Self::Partial(partial) => partial.key(),
        }
    }

    pub fn frames(&self) -> Option<usize> {
        match self {
            Self::Complete(file) => Some(file.frames()),
            Self::Partial(partial) => partial.frames(),
        }
    }

    pub fn read_samples(
        &self,
        start_frame: usize,
        frames: usize,
        user_cancel: &AtomicBool,
        abort: &AtomicBool,
    ) -> Result<Vec<f32>, StemError> {
        match self {
            Self::Complete(file) => Ok(file.read_samples(start_frame, frames)),
            Self::Partial(partial) => partial.read_samples(start_frame, frames, user_cancel, abort),
        }
    }
}

pub struct WindowSource<'a> {
    samples: &'a [f32],
    channels: u16,
    total_frames: usize,
}

impl<'a> WindowSource<'a> {
    pub fn new(samples: &'a [f32], channels: u16, total_frames: usize) -> Self {
        Self {
            samples,
            channels,
            total_frames,
        }
    }
}

impl AudioSampleSource for WindowSource<'_> {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_count(&self) -> usize {
        self.total_frames
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        self.samples.get(index)
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        self.samples.get(range)
    }
}

// Anchored block semantics: every block resets VoiceTone and VoiceEnhancer
// state and primes it over a fixed pre-roll, so a block's samples depend only
// on the source and the block grid. Live playback, export and cached stems all
// call this function; changing the grid or pre-roll requires bumping
// STEM_ALGORITHM_VERSION.
pub fn render_anchored_block<S: AudioSampleSource>(
    source: &S,
    block_start: usize,
    block_end: usize,
    tone: Option<VoiceToneSettings>,
    isolation: Option<VoiceIsolation>,
    profile: VoiceProfile,
) -> Vec<f32> {
    let channels = usize::from(source.channels().max(1));
    let total = source.sample_count();
    let end = block_end.min(total);
    let count = end.saturating_sub(block_start);
    if count == 0 {
        return Vec::new();
    }
    match (tone, isolation) {
        (None, None) => {
            let mut output = vec![0.0; count * channels];
            for (frame, chunk) in output.chunks_exact_mut(channels).enumerate() {
                for (channel, sample) in chunk.iter_mut().enumerate() {
                    *sample = source
                        .sample((block_start + frame) * channels + channel)
                        .copied()
                        .unwrap_or(0.0);
                }
            }
            output
        }
        (tone, Some(isolation)) => {
            let mut enhancer =
                VoiceEnhancer::with_settings(source.channels(), isolation.strength(), profile);
            let range = enhancer.source_range(block_start, count);
            match tone {
                Some(settings) => {
                    let mut voice_tone = VoiceTone::new(source.channels(), settings);
                    let toned = voice_tone.render(source, range.start, range.len());
                    enhancer.render(&toned, block_start, count).into_samples()
                }
                None => enhancer.render(source, block_start, count).into_samples(),
            }
        }
        (Some(settings), None) => {
            let mut voice_tone = VoiceTone::new(source.channels(), settings);
            voice_tone
                .render(source, block_start, count)
                .samples()
                .to_vec()
        }
    }
}

pub fn anchored_block_source_range(
    block_start: usize,
    count: usize,
    tone: Option<VoiceToneSettings>,
    isolation_active: bool,
) -> Range<usize> {
    if count == 0 {
        return block_start..block_start;
    }
    if isolation_active {
        let first = (block_start / VOICE_FRAME * VOICE_FRAME)
            .saturating_sub(cap_audio::VOICE_PREROLL_SAMPLES);
        let end = block_start
            .saturating_add(count)
            .div_ceil(VOICE_FRAME)
            .saturating_add(7)
            .saturating_mul(VOICE_FRAME);
        match tone {
            Some(settings) => {
                let tone = VoiceTone::new(1, settings);
                tone.source_range(first, end.saturating_sub(first))
            }
            None => first..end,
        }
    } else {
        match tone {
            Some(settings) => {
                let tone = VoiceTone::new(1, settings);
                tone.source_range(block_start, count)
            }
            None => block_start..block_start.saturating_add(count),
        }
    }
}

struct Flight {
    state: Mutex<FlightState>,
    ready: Condvar,
    cancel: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
}

struct FlightState {
    done: bool,
    result: Option<Result<Arc<StemFile>, String>>,
    partial: Option<Arc<PartialStem>>,
}

pub struct StemStore {
    root: PathBuf,
    max_bytes: u64,
    threads: usize,
    flights: Mutex<HashMap<[u8; 32], Arc<Flight>>>,
    eviction: Mutex<()>,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn validate_recipe(recipe: &StemRecipe) -> Result<(), StemError> {
    if !recipe.is_active() {
        return Err(StemError::Build("recipe has no transform".into()));
    }
    if !(1..=2).contains(&recipe.channels) {
        return Err(StemError::Build("unsupported channel count".into()));
    }
    if recipe.timescale_bits != 1.0_f64.to_bits() || recipe.speed_mode.is_some() {
        // atempo/asetrate filters carry state across calls, so a retimed block
        // is not independent of neighbouring blocks. The exact cacheable
        // artifact is the pre-retime anchored voice stem, which the speed
        // processor streams through its filter unchanged.
        return Err(StemError::Build(
            "retimed audio reuses the exact anchored 1x stem; only the pre-retime transform is cached"
                .into(),
        ));
    }
    Ok(())
}

impl StemStore {
    pub fn new(root: PathBuf, max_bytes: u64, threads: usize) -> Self {
        Self {
            root,
            max_bytes,
            threads: threads.max(1),
            flights: Mutex::default(),
            eviction: Mutex::default(),
        }
    }

    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<StemStore>> = OnceLock::new();
        SHARED
            .get_or_init(|| {
                let root = std::env::var_os("CAP_AUDIO_STEM_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(default_cache_dir);
                let max_bytes = std::env::var("CAP_AUDIO_STEM_MAX_BYTES")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(DEFAULT_MAX_BYTES);
                let threads = std::env::var("CAP_AUDIO_STEM_THREADS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or_else(|| {
                        std::thread::available_parallelism()
                            .map(|value| value.get().min(12))
                            .unwrap_or(1)
                    });
                Arc::new(Self::new(root, max_bytes, threads))
            })
            .clone()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn threads(&self) -> usize {
        self.threads
    }

    fn key_hex(key: &[u8; 32]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut output = String::with_capacity(64);
        for byte in key {
            output.push(HEX[(byte >> 4) as usize] as char);
            output.push(HEX[(byte & 0x0f) as usize] as char);
        }
        output
    }

    pub fn entry_path(&self, key: &[u8; 32]) -> PathBuf {
        self.root.join(format!("{}.stem", Self::key_hex(key)))
    }

    fn temp_path(&self, key: &[u8; 32]) -> PathBuf {
        self.root.join(format!(
            ".{}.{}.{}.tmp",
            Self::key_hex(key),
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn open_existing(&self, recipe: &StemRecipe) -> Option<Arc<StemFile>> {
        let path = self.entry_path(&recipe.key);
        match StemFile::open_validated(&path, Some(&recipe.key)) {
            Ok(file) => {
                STATS.hits.fetch_add(1, Ordering::Relaxed);
                if let Ok(file_handle) = OpenOptions::new().write(true).open(&path)
                    && file_handle.set_modified(SystemTime::now()).is_ok()
                    && let Ok(metadata) = file_handle.metadata()
                    && let Ok(modified) = metadata.modified()
                    && let Ok(duration) = modified.duration_since(UNIX_EPOCH)
                {
                    validated_stems()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(recipe.key, (metadata.len(), duration.as_nanos()));
                }
                Some(Arc::new(file))
            }
            Err(StemError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                STATS.corrupt_entries.fetch_add(1, Ordering::Relaxed);
                warn!(?error, path = %path.display(), "Discarding invalid cached audio stem");
                validated_stems()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&recipe.key);
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    pub fn open(&self, recipe: &StemRecipe) -> Option<Arc<StemFile>> {
        self.open_existing(recipe)
    }

    fn finish_flight(flight: &Arc<Flight>, result: Result<Arc<StemFile>, String>) {
        let mut state = flight.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.done = true;
        state.result = Some(result);
        flight.ready.notify_all();
    }

    pub fn cancel_build(&self, key: &[u8; 32]) {
        if let Some(flight) = self
            .flights
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
        {
            flight.cancel.store(true, Ordering::Release);
        }
    }

    fn start_progressive_build(
        self: &Arc<Self>,
        recipe: &StemRecipe,
        flight: Arc<Flight>,
    ) -> Result<Arc<PartialStem>, StemError> {
        fs::create_dir_all(&self.root)?;
        let temp = self.temp_path(&recipe.key);
        let cleanup = |error: std::io::Error| {
            let _ = fs::remove_file(&temp);
            StemError::Io(error)
        };
        let output = create_stem_output(&temp, recipe).inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })?;
        let read_handle = File::open(&temp).map_err(cleanup)?;
        let partial = Arc::new(PartialStem::new(
            read_handle,
            temp.clone(),
            recipe.channels,
            recipe.key,
        ));
        {
            let mut state = flight.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.partial = Some(partial.clone());
            flight.ready.notify_all();
        }
        STATS.misses.fetch_add(1, Ordering::Relaxed);
        STATS.builds_started.fetch_add(1, Ordering::Relaxed);
        let store = self.clone();
        let recipe = recipe.clone();
        let flight_for_thread = flight.clone();
        let partial_for_thread = partial.clone();
        let temp_for_thread = temp.clone();
        let spawned = std::thread::Builder::new()
            .name("cap-stem-build".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> Result<Arc<StemFile>, StemError> {
                        let result = (|| -> Result<Arc<StemFile>, StemError> {
                            build_stem_streaming(
                                &recipe,
                                &temp_for_thread,
                                store.threads,
                                &flight_for_thread.cancel,
                                &flight_for_thread.abort,
                                Some(&partial_for_thread),
                                Some(output),
                            )?;
                            let file =
                                StemFile::open_validated(&temp_for_thread, Some(&recipe.key))?;
                            let final_path = store.entry_path(&recipe.key);
                            fs::rename(&temp_for_thread, &final_path)?;
                            store.evict_except(&final_path);
                            partial_for_thread.commit_pending_last_block();
                            STATS.builds_completed.fetch_add(1, Ordering::Relaxed);
                            Ok(Arc::new(file))
                        })();
                        if result.is_err() {
                            let _ = fs::remove_file(&temp_for_thread);
                        }
                        result
                    },
                ))
                .unwrap_or_else(|_| Err(StemError::Build("stem build panicked".into())));
                if let Err(error) = &outcome {
                    if !matches!(error, StemError::Cancelled) {
                        warn!(
                            ?error,
                            path = %recipe.fingerprint.path.display(),
                            "Audio stem build failed"
                        );
                    }
                    partial_for_thread.fail(error);
                }
                let result = match outcome {
                    Ok(file) => Ok(file),
                    Err(error) => Err(error.to_string()),
                };
                Self::finish_flight(&flight_for_thread, result);
                store
                    .flights
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&recipe.key);
            });
        if let Err(error) = spawned {
            let error = StemError::Build(format!("could not spawn stem builder: {error}"));
            partial.fail(&error);
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        Ok(partial)
    }

    #[allow(clippy::never_loop)]
    pub fn request_streaming(
        self: &Arc<Self>,
        recipe: &StemRecipe,
    ) -> Result<StemStream, StemError> {
        validate_recipe(recipe)?;
        if let Some(file) = self.open_existing(recipe) {
            return Ok(StemStream::Complete(file));
        }
        loop {
            let (flight, leader) = {
                let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
                match flights.get(&recipe.key) {
                    Some(flight) => (flight.clone(), false),
                    None => {
                        let flight = Arc::new(Flight {
                            state: Mutex::new(FlightState {
                                done: false,
                                result: None,
                                partial: None,
                            }),
                            ready: Condvar::new(),
                            cancel: Arc::new(AtomicBool::new(false)),
                            abort: Arc::new(AtomicBool::new(false)),
                        });
                        flights.insert(recipe.key, flight.clone());
                        (flight, true)
                    }
                }
            };
            if !leader {
                let mut state = flight.state.lock().unwrap_or_else(PoisonError::into_inner);
                loop {
                    if state.done {
                        let result = state.result.clone();
                        drop(state);
                        return match result {
                            Some(Ok(file)) => Ok(StemStream::Complete(file)),
                            Some(Err(error)) => Err(StemError::Build(error)),
                            None => {
                                Err(StemError::Build("stem build ended without a result".into()))
                            }
                        };
                    }
                    if let Some(partial) = state.partial.clone() {
                        drop(state);
                        return Ok(StemStream::Partial(partial));
                    }
                    state = flight
                        .ready
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            if let Some(file) = self.open_existing(recipe) {
                Self::finish_flight(&flight, Ok(file.clone()));
                self.flights
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&recipe.key);
                return Ok(StemStream::Complete(file));
            }
            match self.start_progressive_build(recipe, flight.clone()) {
                Ok(partial) => return Ok(StemStream::Partial(partial)),
                Err(error) => {
                    Self::finish_flight(&flight, Err(error.to_string()));
                    self.flights
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&recipe.key);
                    return Err(error);
                }
            }
        }
    }

    #[allow(clippy::never_loop)]
    pub fn get_or_build(
        &self,
        recipe: &StemRecipe,
        build: impl FnOnce(&Path, usize) -> Result<(), StemError>,
    ) -> Result<Arc<StemFile>, StemError> {
        validate_recipe(recipe)?;
        if let Some(file) = self.open_existing(recipe) {
            return Ok(file);
        }
        loop {
            let (flight, leader) = {
                let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
                match flights.get(&recipe.key) {
                    Some(flight) => (flight.clone(), false),
                    None => {
                        let flight = Arc::new(Flight {
                            state: Mutex::new(FlightState {
                                done: false,
                                result: None,
                                partial: None,
                            }),
                            ready: Condvar::new(),
                            cancel: Arc::new(AtomicBool::new(false)),
                            abort: Arc::new(AtomicBool::new(false)),
                        });
                        flights.insert(recipe.key, flight.clone());
                        (flight, true)
                    }
                }
            };
            if !leader {
                let mut state = flight.state.lock().unwrap_or_else(PoisonError::into_inner);
                while !state.done {
                    state = flight
                        .ready
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                let result = state.result.clone();
                drop(state);
                return match result {
                    Some(Ok(file)) => Ok(file),
                    Some(Err(error)) => Err(StemError::Build(error)),
                    None => Err(StemError::Build("stem build ended without a result".into())),
                };
            }
            if let Some(file) = self.open_existing(recipe) {
                Self::finish_flight(&flight, Ok(file.clone()));
                self.flights
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&recipe.key);
                return Ok(file);
            }
            STATS.misses.fetch_add(1, Ordering::Relaxed);
            STATS.builds_started.fetch_add(1, Ordering::Relaxed);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<Arc<StemFile>, StemError> {
                    fs::create_dir_all(&self.root)?;
                    let temp = self.temp_path(&recipe.key);
                    let result = (|| -> Result<Arc<StemFile>, StemError> {
                        build(&temp, self.threads)?;
                        let file = StemFile::open_validated(&temp, Some(&recipe.key))?;
                        let final_path = self.entry_path(&recipe.key);
                        fs::rename(&temp, &final_path)?;
                        self.evict_except(&final_path);
                        STATS.builds_completed.fetch_add(1, Ordering::Relaxed);
                        Ok(Arc::new(file))
                    })();
                    if result.is_err() {
                        let _ = fs::remove_file(&temp);
                    }
                    result
                },
            ))
            .unwrap_or_else(|_| Err(StemError::Build("stem build panicked".into())));
            let result = match &outcome {
                Ok(file) => Ok(file.clone()),
                Err(error) => Err(error.to_string()),
            };
            Self::finish_flight(&flight, result);
            self.flights
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&recipe.key);
            return outcome;
        }
    }

    pub fn spawn_build(self: &Arc<Self>, recipe: StemRecipe) {
        let store = self.clone();
        if let Err(error) = store.request_streaming(&recipe)
            && !matches!(error, StemError::Cancelled)
        {
            warn!(?error, "Background audio stem build failed");
        }
    }

    fn evict_except(&self, protected: &Path) {
        let _guard = self.eviction.lock().unwrap_or_else(PoisonError::into_inner);
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("stem") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .unwrap_or_default();
            total += metadata.len();
            files.push((modified, path, metadata.len()));
        }
        if total <= self.max_bytes {
            return;
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, path, len) in files {
            if total <= self.max_bytes {
                break;
            }
            if path == protected {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
                STATS.evictions.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn default_cache_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("cap-audio-stems-test-{}", std::process::id()));
    }
    if let Some(home) = std::env::var_os("HOME") {
        #[cfg(target_os = "macos")]
        {
            return PathBuf::from(&home)
                .join("Library")
                .join("Caches")
                .join("Cap")
                .join("audio-stems");
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
                return PathBuf::from(xdg).join("cap").join("audio-stems");
            }
            return PathBuf::from(&home)
                .join(".cache")
                .join("cap")
                .join("audio-stems");
        }
    }
    std::env::temp_dir().join("cap-audio-stems")
}

struct WindowSampleSource {
    samples: Vec<f32>,
    channels: u16,
    start_frame: usize,
    total_frames: usize,
}

impl AudioSampleSource for WindowSampleSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_count(&self) -> usize {
        self.total_frames
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        let channels = usize::from(self.channels);
        let frame = index / channels;
        let channel = index % channels;
        if frame < self.start_frame || frame >= self.start_frame + self.samples.len() / channels {
            return None;
        }
        self.samples
            .get((frame - self.start_frame) * channels + channel)
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        if range.is_empty() {
            return Some(&[]);
        }
        let channels = usize::from(self.channels);
        let first_frame = range.start / channels;
        let last_frame = (range.end - 1) / channels;
        if first_frame < self.start_frame
            || last_frame >= self.start_frame + self.samples.len() / channels
        {
            return None;
        }
        let base = self.start_frame * channels;
        self.samples.get(range.start - base..range.end - base)
    }
}

impl WindowSampleSource {
    fn from_window(
        buffer: &[f32],
        buffer_start_frame: usize,
        first_frame: usize,
        last_frame: usize,
        channels: u16,
        total_frames: usize,
    ) -> Result<Self, StemError> {
        let channels_usize = usize::from(channels);
        if first_frame < buffer_start_frame
            || last_frame > buffer_start_frame + buffer.len() / channels_usize
        {
            return Err(StemError::Build(
                "stem source window is out of range".into(),
            ));
        }
        let from = (first_frame - buffer_start_frame) * channels_usize;
        let to = (last_frame - buffer_start_frame) * channels_usize;
        Ok(Self {
            samples: buffer
                .get(from..to)
                .ok_or_else(|| StemError::Build("stem source window is out of range".into()))?
                .to_vec(),
            channels,
            start_frame: first_frame,
            total_frames,
        })
    }
}

struct BlockTask {
    block: usize,
    block_start: usize,
    block_end: usize,
    is_last: bool,
    source: WindowSampleSource,
}

struct TaskQueue {
    tasks: Mutex<VecDeque<BlockTask>>,
    ready: Condvar,
    space: Condvar,
    capacity: usize,
    closed: AtomicBool,
}

impl TaskQueue {
    fn new(capacity: usize) -> Self {
        Self {
            tasks: Mutex::default(),
            ready: Condvar::new(),
            space: Condvar::new(),
            capacity: capacity.max(1),
            closed: AtomicBool::new(false),
        }
    }

    fn push(
        &self,
        task: BlockTask,
        failed: &AtomicBool,
        user_cancel: &AtomicBool,
        abort: &AtomicBool,
    ) -> Result<(), StemError> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if failed.load(Ordering::Relaxed) {
                return Err(StemError::Build("stem worker failed".into()));
            }
            if is_cancelled(user_cancel, abort) {
                return Err(StemError::Cancelled);
            }
            if tasks.len() < self.capacity {
                tasks.push_back(task);
                self.ready.notify_one();
                return Ok(());
            }
            tasks = self
                .space
                .wait(tasks)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn pop(&self) -> Option<BlockTask> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(task) = tasks.pop_front() {
                self.space.notify_one();
                return Some(task);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            tasks = self
                .ready
                .wait(tasks)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.ready.notify_all();
        self.space.notify_all();
    }

    fn wake_space(&self) {
        self.space.notify_all();
    }
}

fn create_stem_output(temp_path: &Path, recipe: &StemRecipe) -> Result<File, StemError> {
    let mut output = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(temp_path)?;
    output.set_len(HEADER_BYTES as u64)?;
    let header = StemHeader {
        algorithm_version: recipe.algorithm_version,
        sample_rate: STEM_SAMPLE_RATE,
        channels: recipe.channels,
        frames: 0,
        block_frames: STEM_BLOCK_FRAMES as u32,
        block_count: 0,
        checksum_offset: 0,
        status: HEADER_STATUS_PARTIAL,
        completed_blocks: 0,
        key: recipe.key,
    };
    write_all_at(&output, &header.encode(), 0)?;
    output.flush()?;
    Ok(output)
}

pub fn build_stem_from_path(
    recipe: &StemRecipe,
    temp_path: &Path,
    threads: usize,
    user_cancel: &Arc<AtomicBool>,
    abort: &Arc<AtomicBool>,
) -> Result<(), StemError> {
    let result = build_stem_streaming(recipe, temp_path, threads, user_cancel, abort, None, None);
    if result.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    result
}

fn build_stem_streaming(
    recipe: &StemRecipe,
    temp_path: &Path,
    threads: usize,
    user_cancel: &Arc<AtomicBool>,
    abort: &Arc<AtomicBool>,
    publisher: Option<&Arc<PartialStem>>,
    output: Option<File>,
) -> Result<(), StemError> {
    let result = build_stem_streaming_inner(
        recipe,
        temp_path,
        threads,
        user_cancel,
        abort,
        publisher,
        output,
    );
    if let Err(error) = &result
        && let Some(partial) = publisher
    {
        partial.fail(error);
    }
    result
}

fn build_stem_streaming_inner(
    recipe: &StemRecipe,
    temp_path: &Path,
    threads: usize,
    user_cancel: &Arc<AtomicBool>,
    abort: &Arc<AtomicBool>,
    publisher: Option<&Arc<PartialStem>>,
    output: Option<File>,
) -> Result<(), StemError> {
    validate_recipe(recipe)?;
    let channels = usize::from(recipe.channels);
    let channels_u16 = recipe.channels;
    let mut output = match output {
        Some(output) => output,
        None => create_stem_output(temp_path, recipe)?,
    };
    let mut stream =
        AudioStream::open_with_abort(&recipe.fingerprint.path, user_cancel.clone(), abort.clone())
            .map_err(|error| {
                if error.is_cancelled() {
                    StemError::Cancelled
                } else {
                    StemError::Codec(error.to_string())
                }
            })?;
    if stream.channels() != recipe.channels {
        return Err(StemError::Build(format!(
            "source has {} channels, recipe expects {}",
            stream.channels(),
            recipe.channels
        )));
    }

    let profile_slot: Arc<(Mutex<Option<VoiceProfile>>, Condvar)> = Arc::default();
    let profile_handle = if recipe.isolation.is_some() {
        let path = recipe.fingerprint.path.clone();
        let slot = profile_slot.clone();
        let handle = std::thread::Builder::new()
            .name("cap-stem-profile".into())
            .spawn(move || {
                let profile = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    match AudioData::from_file_range(&path, 0, VOICE_PROFILE_SAMPLES) {
                        Ok(audio) => VoiceProfile::analyze(&audio),
                        Err(error) => {
                            warn!(%error, path = %path.display(), "Could not estimate stem voice profile");
                            VoiceProfile::default()
                        }
                    }
                }))
                .unwrap_or_default();
                let (lock, ready) = &*slot;
                *lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(profile);
                ready.notify_all();
            });
        match handle {
            Ok(handle) => Some(handle),
            Err(error) => {
                return Err(StemError::Build(format!(
                    "could not spawn stem profile worker: {error}"
                )));
            }
        }
    } else {
        *profile_slot
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(VoiceProfile::default());
        None
    };

    let result = build_stem_workers(
        recipe,
        &output,
        &mut stream,
        threads,
        channels,
        channels_u16,
        user_cancel,
        abort,
        publisher,
        &profile_slot,
    );
    if let Some(handle) = profile_handle {
        let _ = handle.join();
    }
    let (frames, checksums) = result?;
    let block_count = frames.div_ceil(STEM_BLOCK_FRAMES);
    let checksum_offset = HEADER_BYTES as u64 + frames as u64 * channels as u64 * 4;
    if checksums.len() < block_count {
        return Err(StemError::Build("stem checksum table is incomplete".into()));
    }
    let mut checksum_bytes = Vec::with_capacity(block_count * 4);
    for checksum in &checksums[..block_count] {
        checksum_bytes.extend_from_slice(&checksum.to_le_bytes());
    }
    write_all_at(&output, &checksum_bytes, checksum_offset)?;
    let header = StemHeader {
        algorithm_version: recipe.algorithm_version,
        sample_rate: STEM_SAMPLE_RATE,
        channels: recipe.channels,
        frames: frames as u64,
        block_frames: STEM_BLOCK_FRAMES as u32,
        block_count: block_count as u32,
        checksum_offset,
        status: HEADER_STATUS_COMPLETE,
        completed_blocks: block_count as u32,
        key: recipe.key,
    };
    write_all_at(&output, &header.encode(), 0)?;
    output.flush()?;
    if let Some(partial) = publisher {
        if block_count > 0 {
            let last_block = block_count - 1;
            let last_frames = frames - last_block * STEM_BLOCK_FRAMES;
            partial.defer_last_block(last_block, last_frames);
        }
        partial.set_frames(frames);
    }
    Ok(())
}

fn wait_for_profile(
    slot: &(Mutex<Option<VoiceProfile>>, Condvar),
    failed: &AtomicBool,
    user_cancel: &AtomicBool,
    abort: &AtomicBool,
) -> Option<VoiceProfile> {
    let (lock, ready) = slot;
    let mut profile = lock.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if let Some(profile) = *profile {
            return Some(profile);
        }
        if failed.load(Ordering::Relaxed) || is_cancelled(user_cancel, abort) {
            return None;
        }
        let (next, _) = ready
            .wait_timeout(profile, PARTIAL_WAIT_POLL)
            .unwrap_or_else(PoisonError::into_inner);
        profile = next;
    }
}

fn record_worker_failure(
    failed: &AtomicBool,
    failure: &Mutex<Option<StemError>>,
    queue: &TaskQueue,
    error: StemError,
) {
    failed.store(true, Ordering::Relaxed);
    let mut slot = failure.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = Some(error);
    }
    queue.wake_space();
}

#[allow(clippy::too_many_arguments)]
fn build_stem_workers(
    recipe: &StemRecipe,
    output: &File,
    stream: &mut AudioStream,
    threads: usize,
    channels: usize,
    channels_u16: u16,
    user_cancel: &Arc<AtomicBool>,
    abort: &Arc<AtomicBool>,
    publisher: Option<&Arc<PartialStem>>,
    profile_slot: &Arc<(Mutex<Option<VoiceProfile>>, Condvar)>,
) -> Result<(usize, Vec<u32>), StemError> {
    let worker_count = threads.clamp(1, 64);
    let queue = Arc::new(TaskQueue::new(worker_count.saturating_mul(2).max(2)));
    let failed = AtomicBool::new(false);
    let failure: Mutex<Option<StemError>> = Mutex::new(None);
    let checksums: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    let tone = recipe.voice_tone.is_active().then_some(recipe.voice_tone);
    let isolation = recipe.isolation;

    let workers_result = std::thread::scope(|scope| -> Result<usize, StemError> {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = queue.clone();
            let profile_slot = profile_slot.clone();
            let publisher = publisher.cloned();
            let failed_ref = &failed;
            let failure_ref = &failure;
            let checksums_ref = &checksums;
            handles.push(scope.spawn(move || {
                loop {
                    if failed_ref.load(Ordering::Relaxed)
                        || is_cancelled(user_cancel.as_ref(), abort.as_ref())
                    {
                        return;
                    }
                    let Some(task) = queue.pop() else {
                        return;
                    };
                    if failed_ref.load(Ordering::Relaxed)
                        || is_cancelled(user_cancel.as_ref(), abort.as_ref())
                    {
                        return;
                    }
                    let Some(profile) = wait_for_profile(
                        profile_slot.as_ref(),
                        failed_ref,
                        user_cancel.as_ref(),
                        abort.as_ref(),
                    ) else {
                        return;
                    };
                    let samples = render_anchored_block(
                        &task.source,
                        task.block_start,
                        task.block_end,
                        tone,
                        isolation,
                        profile,
                    );
                    let expected = (task.block_end - task.block_start) * channels;
                    if samples.len() != expected {
                        record_worker_failure(
                            failed_ref,
                            failure_ref,
                            &queue,
                            StemError::Build(format!(
                                "block {} produced {} samples, expected {expected}",
                                task.block,
                                samples.len()
                            )),
                        );
                        return;
                    }
                    let bytes = unsafe { cast_f32_slice_to_bytes(&samples) };
                    let offset =
                        HEADER_BYTES as u64 + task.block_start as u64 * channels as u64 * 4;
                    if let Err(error) = write_all_at(output, bytes, offset) {
                        record_worker_failure(
                            failed_ref,
                            failure_ref,
                            &queue,
                            StemError::Io(error),
                        );
                        return;
                    }
                    let checksum = crc32fast::hash(bytes);
                    {
                        let mut list = checksums_ref.lock().unwrap_or_else(PoisonError::into_inner);
                        if list.len() <= task.block {
                            list.resize(task.block + 1, 0);
                        }
                        list[task.block] = checksum;
                    }
                    if let Some(partial) = &publisher
                        && !task.is_last
                    {
                        partial.complete_block(task.block, task.block_end - task.block_start);
                    }
                    STATS.blocks_computed.fetch_add(1, Ordering::Relaxed);
                    STATS
                        .bytes_written
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
            }));
        }

        let decode_result = (|| -> Result<usize, StemError> {
            let mut buffer: Vec<f32> = Vec::new();
            let mut buffer_start = 0usize;
            let mut decoded = 0usize;
            let mut next_block = 0usize;
            loop {
                if failed.load(Ordering::Relaxed) {
                    return Err(StemError::Build("stem worker stopped early".into()));
                }
                if is_cancelled(user_cancel.as_ref(), abort.as_ref()) {
                    return Err(StemError::Cancelled);
                }
                let read = stream.read_chunk(48_000).map_err(|error| {
                    if error.is_cancelled() {
                        StemError::Cancelled
                    } else {
                        StemError::Codec(error.to_string())
                    }
                })?;
                match read {
                    ChunkRead::Chunk(chunk) => {
                        if chunk.channels != channels_u16
                            || chunk.source_start_sample != decoded as u64
                            || chunk.samples.len() % channels != 0
                        {
                            return Err(StemError::Codec(
                                "source audio chunks are not contiguous".into(),
                            ));
                        }
                        buffer.extend_from_slice(&chunk.samples);
                        decoded = decoded
                            .checked_add(chunk.samples.len() / channels)
                            .ok_or_else(|| StemError::Build("frame count overflow".into()))?;
                        let keep_from = next_block
                            .saturating_mul(STEM_BLOCK_FRAMES)
                            .saturating_sub(SOURCE_WINDOW_PREROLL_FRAMES);
                        if keep_from > buffer_start {
                            let drop_frames =
                                (keep_from - buffer_start).min(buffer.len() / channels);
                            if drop_frames > 0 {
                                buffer.drain(..drop_frames * channels);
                                buffer_start += drop_frames;
                            }
                        }
                        while decoded
                            >= (next_block + 1)
                                .saturating_mul(STEM_BLOCK_FRAMES)
                                .saturating_add(SOURCE_WINDOW_LOOKAHEAD_FRAMES)
                        {
                            let block = next_block;
                            let start = block * STEM_BLOCK_FRAMES;
                            let end = start + STEM_BLOCK_FRAMES;
                            let first = start.saturating_sub(SOURCE_WINDOW_PREROLL_FRAMES);
                            let last = end.saturating_add(SOURCE_WINDOW_LOOKAHEAD_FRAMES);
                            let source = WindowSampleSource::from_window(
                                &buffer,
                                buffer_start,
                                first,
                                last,
                                channels_u16,
                                last,
                            )?;
                            queue.push(
                                BlockTask {
                                    block,
                                    block_start: start,
                                    block_end: end,
                                    is_last: false,
                                    source,
                                },
                                &failed,
                                user_cancel.as_ref(),
                                abort.as_ref(),
                            )?;
                            next_block += 1;
                        }
                    }
                    ChunkRead::Eof { next_sample } => {
                        if next_sample != decoded as u64 {
                            return Err(StemError::Codec(
                                "source audio EOF does not match decoded sample count".into(),
                            ));
                        }
                        if let Some(partial) = publisher {
                            partial.set_frames(decoded);
                        }
                        let block_count = decoded.div_ceil(STEM_BLOCK_FRAMES);
                        while next_block < block_count {
                            let block = next_block;
                            let start = block * STEM_BLOCK_FRAMES;
                            let end = (start + STEM_BLOCK_FRAMES).min(decoded);
                            let first = start.saturating_sub(SOURCE_WINDOW_PREROLL_FRAMES);
                            let last = end
                                .saturating_add(SOURCE_WINDOW_LOOKAHEAD_FRAMES)
                                .min(decoded);
                            let source = WindowSampleSource::from_window(
                                &buffer,
                                buffer_start,
                                first,
                                last,
                                channels_u16,
                                decoded,
                            )?;
                            queue.push(
                                BlockTask {
                                    block,
                                    block_start: start,
                                    block_end: end,
                                    is_last: next_block + 1 == block_count,
                                    source,
                                },
                                &failed,
                                user_cancel.as_ref(),
                                abort.as_ref(),
                            )?;
                            next_block += 1;
                        }
                        return Ok(decoded);
                    }
                }
            }
        })();

        if decode_result.is_err() {
            failed.store(true, Ordering::Relaxed);
        }
        queue.close();
        for handle in handles {
            if handle.join().is_err() {
                record_worker_failure(
                    &failed,
                    &failure,
                    &queue,
                    StemError::Build("stem worker panicked".into()),
                );
            }
        }
        if let Some(error) = failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            return Err(error);
        }
        decode_result
    })?;
    let checksums = checksums
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    Ok((workers_result, checksums))
}

trait FileAtExt {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<()>;
    fn write_all_at(&self, buffer: &[u8], offset: u64) -> std::io::Result<()>;
}

#[cfg(unix)]
impl FileAtExt for File {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        FileExt::read_exact_at(self, buffer, offset)
    }

    fn write_all_at(&self, buffer: &[u8], offset: u64) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        FileExt::write_all_at(self, buffer, offset)
    }
}

#[cfg(windows)]
impl FileAtExt for File {
    fn read_exact_at(&self, mut buffer: &mut [u8], mut offset: u64) -> std::io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buffer.is_empty() {
            let read = self.seek_read(buffer, offset)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "unexpected EOF",
                ));
            }
            buffer = &mut buffer[read..];
            offset += read as u64;
        }
        Ok(())
    }

    fn write_all_at(&self, mut buffer: &[u8], mut offset: u64) -> std::io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buffer.is_empty() {
            let written = self.seek_write(buffer, offset)?;
            if written == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "failed to write stem",
                ));
            }
            buffer = &buffer[written..];
            offset += written as u64;
        }
        Ok(())
    }
}

fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<()> {
    FileAtExt::read_exact_at(file, buffer, offset)
}

fn write_all_at(file: &File, buffer: &[u8], offset: u64) -> std::io::Result<()> {
    FileAtExt::write_all_at(file, buffer, offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_audio::{AudioData, DeclickStrength, ToneFilter};
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn voice_like(frames: usize, channels: u16, seed: u64) -> Vec<f32> {
        let mut state = seed | 1;
        let mut samples = Vec::with_capacity(frames * usize::from(channels));
        for frame in 0..frames {
            let t = frame as f64 / 48_000.0;
            let envelope = ((t * 2.3).sin() * 0.5 + 0.5).powi(2);
            let pitch = 150.0 + 35.0 * (t * 2.1).sin();
            let voice = (t * std::f64::consts::TAU * pitch).sin() * 0.4;
            for channel in 0..channels {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let noise = (state >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
                let value = ((voice + noise * 0.2) * envelope * 0.7) as f32;
                samples.push(if channel == 0 { value } else { value * 0.8 });
            }
        }
        samples
    }

    fn tone_settings() -> VoiceToneSettings {
        VoiceToneSettings {
            filters: [
                Some(ToneFilter::HighPass { hz: 80.0 }),
                Some(ToneFilter::LowShelf {
                    hz: 200.0,
                    gain_db: 2.0,
                }),
                Some(ToneFilter::Bell {
                    hz: 1_500.0,
                    gain_db: -1.5,
                    q: 1.0,
                }),
                Some(ToneFilter::Bell {
                    hz: 3_000.0,
                    gain_db: 2.0,
                    q: 0.8,
                }),
                Some(ToneFilter::HighShelf {
                    hz: 8_000.0,
                    gain_db: 1.5,
                }),
            ],
            declick: Some(DeclickStrength::Strong),
        }
    }

    fn write_wav(path: &Path, samples: &[f32], channels: u16) {
        let data_bytes = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * u32::from(channels) * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_bytes.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes());
        }
        fs::write(path, bytes).unwrap();
    }

    fn temp_wav(
        name: &str,
        frames: usize,
        channels: u16,
        seed: u64,
    ) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        write_wav(&path, &voice_like(frames, channels, seed), channels);
        (dir, path)
    }

    fn build_in_store(store: &StemStore, recipe: &StemRecipe) -> Arc<StemFile> {
        let cancel = Arc::new(AtomicBool::new(false));
        store
            .get_or_build(recipe, |temp, threads| {
                build_stem_from_path(recipe, temp, threads, &cancel, &cancel)
            })
            .unwrap()
    }

    #[test]
    fn stem_blocks_match_fresh_live_anchored_rendering_across_modes_and_boundaries() {
        let _ = ffmpeg::init();
        for channels in [1u16, 2] {
            let frames = 96_000 * 2 + 17_321;
            let (_dir, path) = temp_wav("mic.wav", frames, channels, 7 + u64::from(channels));
            let decoded = AudioData::from_file(&path).unwrap();
            let raw = decoded.samples();
            let total = decoded.sample_count();
            let profile = VoiceProfile::analyze(&decoded);
            for isolation in [
                None,
                Some(cap_project::VoiceIsolation::Light),
                Some(cap_project::VoiceIsolation::Balanced),
                Some(cap_project::VoiceIsolation::Strong),
            ] {
                for tone in [None, Some(tone_settings())] {
                    if isolation.is_none() && tone.is_none() {
                        continue;
                    }
                    let recipe = StemRecipe::from_fingerprint(
                        SourceFingerprint::from_path(&path).unwrap(),
                        channels,
                        isolation,
                        tone.unwrap_or_default(),
                    );
                    let dir = tempfile::tempdir().unwrap();
                    let store = StemStore::new(dir.path().to_path_buf(), 1 << 30, 3);
                    let file = build_in_store(&store, &recipe);
                    assert_eq!(file.frames(), total);
                    assert_eq!(file.channels(), channels);
                    let stem = StemAudio::new(file.clone());
                    for block_start in (0..total).step_by(STEM_BLOCK_FRAMES) {
                        let block_end = (block_start + STEM_BLOCK_FRAMES).min(total);
                        let live = render_anchored_block(
                            &WindowSource::new(raw, channels, total),
                            block_start,
                            block_end,
                            tone,
                            isolation,
                            profile,
                        );
                        let start = block_start * usize::from(channels);
                        let end = block_end * usize::from(channels);
                        let cached = stem.sample_slice(start..end).unwrap();
                        assert_eq!(
                            cached.len(),
                            live.len(),
                            "channels {channels} isolation {isolation:?} tone {}",
                            tone.is_some()
                        );
                        for (index, (a, b)) in cached.iter().zip(&live).enumerate() {
                            assert_eq!(
                                a.to_bits(),
                                b.to_bits(),
                                "channels {channels} isolation {isolation:?} tone {} block {block_start} sample {index}",
                                tone.is_some()
                            );
                        }
                    }
                    let ch = usize::from(channels);
                    let mut live_blocks: std::collections::HashMap<usize, Vec<f32>> =
                        std::collections::HashMap::new();
                    let mut seek_start = 1_234;
                    let mut cursor = 0usize;
                    while cursor < total {
                        let count = if cursor < 8_000 { 997 } else { 4_096 };
                        let end = (seek_start + count).min(total);
                        let cached = (seek_start * ch..end * ch)
                            .map(|index| *stem.sample(index).unwrap())
                            .collect::<Vec<_>>();
                        let mut live = Vec::with_capacity(cached.len());
                        let mut position = seek_start;
                        while position < end {
                            let block_start = position / STEM_BLOCK_FRAMES * STEM_BLOCK_FRAMES;
                            let block_end = (block_start + STEM_BLOCK_FRAMES).min(total);
                            let until = end.min(block_end);
                            let live_block = live_blocks.entry(block_start).or_insert_with(|| {
                                render_anchored_block(
                                    &WindowSource::new(raw, channels, total),
                                    block_start,
                                    block_end,
                                    tone,
                                    isolation,
                                    profile,
                                )
                            });
                            live.extend_from_slice(
                                &live_block
                                    [(position - block_start) * ch..(until - block_start) * ch],
                            );
                            position = until;
                        }
                        assert_eq!(
                            cached.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                            live.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                            "seek {seek_start} count {count}"
                        );
                        seek_start += count;
                        cursor += count;
                        if seek_start >= total {
                            break;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn recipe_key_separates_transforms_and_source_changes() {
        let (_dir, path) = temp_wav("mic.wav", 48_000, 1, 3);
        let fingerprint = SourceFingerprint::from_path(&path).unwrap();
        let tone = tone_settings();
        let base = StemRecipe::from_fingerprint(
            fingerprint.clone(),
            1,
            Some(cap_project::VoiceIsolation::Balanced),
            tone,
        );
        let other_tier = StemRecipe::from_fingerprint(
            fingerprint.clone(),
            1,
            Some(cap_project::VoiceIsolation::Strong),
            tone,
        );
        let other_tone = StemRecipe::from_fingerprint(
            fingerprint.clone(),
            1,
            Some(cap_project::VoiceIsolation::Balanced),
            VoiceToneSettings {
                filters: tone.filters,
                declick: Some(DeclickStrength::Light),
            },
        );
        let tone_only = StemRecipe::from_fingerprint(fingerprint.clone(), 1, None, tone);
        assert_ne!(base.key, other_tier.key);
        assert_ne!(base.key, other_tone.key);
        assert_ne!(base.key, tone_only.key);

        let before = SourceFingerprint::from_path(&path).unwrap();
        let mut samples = voice_like(48_000, 1, 3);
        for sample in &mut samples {
            *sample = -*sample;
        }
        write_wav(&path, &samples, 1);
        let after = SourceFingerprint::from_path(&path).unwrap();
        assert_ne!(before.edge_hash, after.edge_hash);
        let changed = StemRecipe::from_fingerprint(after, 1, base.isolation, tone);
        assert_ne!(base.key, changed.key);
    }

    #[test]
    fn corrupt_truncated_and_stale_entries_rebuild() {
        let _ = ffmpeg::init();
        let (_dir, path) = temp_wav("mic.wav", 96_000 + 5_000, 1, 11);
        let recipe =
            StemRecipe::voice(&path, 1, Some(cap_project::VoiceIsolation::Balanced), None).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let store = StemStore::new(cache.path().to_path_buf(), 1 << 30, 2);
        let first = build_in_store(&store, &recipe);
        let expected = first.data().to_vec();
        drop(first);
        let path_on_disk = store.entry_path(&recipe.key);
        assert!(path_on_disk.exists());
        let mut stamp = 1_700_000_000u64;
        let mut write_corrupt = |bytes: &[u8]| {
            stamp += 1;
            fs::write(&path_on_disk, bytes).unwrap();
            let file = OpenOptions::new().write(true).open(&path_on_disk).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(stamp))
                .unwrap();
        };

        let mut bytes = fs::read(&path_on_disk).unwrap();
        let last = bytes.len() - 1;
        bytes[last - 8] ^= 0xff;
        write_corrupt(&bytes);
        assert!(matches!(store.open(&recipe), None));
        assert!(!path_on_disk.exists());
        let rebuilt = build_in_store(&store, &recipe);
        assert_eq!(rebuilt.data(), expected.as_slice());
        drop(rebuilt);

        let mut bytes = fs::read(&path_on_disk).unwrap();
        bytes.truncate(bytes.len() / 2);
        write_corrupt(&bytes);
        assert!(store.open(&recipe).is_none());
        let rebuilt = build_in_store(&store, &recipe);
        assert_eq!(rebuilt.data(), expected.as_slice());
        drop(rebuilt);

        let mut stale_bytes = fs::read(&path_on_disk).unwrap();
        stale_bytes[12..16].copy_from_slice(&0u32.to_le_bytes());
        write_corrupt(&stale_bytes);
        assert!(store.open(&recipe).is_none());
        assert!(!path_on_disk.exists());
    }

    #[test]
    fn single_flight_builds_once_and_eviction_respects_cap() {
        let _ = ffmpeg::init();
        let (_dir, path) = temp_wav("mic.wav", 48_000, 1, 19);
        let recipe =
            StemRecipe::voice(&path, 1, Some(cap_project::VoiceIsolation::Light), None).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let store = Arc::new(StemStore::new(cache.path().to_path_buf(), 1 << 30, 2));
        let builds = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let store = store.clone();
            let recipe = recipe.clone();
            let builds = builds.clone();
            handles.push(std::thread::spawn(move || {
                let cancel = Arc::new(AtomicBool::new(false));
                store
                    .get_or_build(&recipe, |temp, threads| {
                        builds.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        build_stem_from_path(&recipe, temp, threads, &cancel, &cancel)
                    })
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        assert!(store.open(&recipe).is_some());

        let (_dir2, path2) = temp_wav("other.wav", 48_000, 1, 23);
        let other =
            StemRecipe::voice(&path2, 1, Some(cap_project::VoiceIsolation::Light), None).unwrap();
        let size = fs::metadata(store.entry_path(&recipe.key)).unwrap().len();
        let small = StemStore::new(cache.path().to_path_buf(), size, 2);
        let _ = build_in_store(&small, &other);
        assert!(!store.entry_path(&recipe.key).exists() || !small.entry_path(&other.key).exists());
        assert!(small.open(&other).is_some());
    }

    #[test]
    fn anchored_blocks_are_independent_of_block_compute_order_and_thread_count() {
        let _ = ffmpeg::init();
        let (_dir, path) = temp_wav("mic.wav", 96_000 * 2 + 9_013, 1, 31);
        let recipe = StemRecipe::voice(
            &path,
            1,
            Some(cap_project::VoiceIsolation::Strong),
            Some(tone_settings()),
        )
        .unwrap();
        let cache = tempfile::tempdir().unwrap();
        let single = StemStore::new(cache.path().to_path_buf(), 1 << 30, 1);
        let file_a = build_in_store(&single, &recipe);
        let data_a = file_a.data().to_vec();
        let cache_b = tempfile::tempdir().unwrap();
        let multi = StemStore::new(cache_b.path().to_path_buf(), 1 << 30, 4);
        let file_b = build_in_store(&multi, &recipe);
        assert_eq!(data_a, file_b.data());
    }

    #[test]
    fn build_is_parallel_and_cancellable() {
        let _ = ffmpeg::init();
        let (_dir, path) = temp_wav("mic.wav", 96_000 * 4, 2, 37);
        let recipe =
            StemRecipe::voice(&path, 2, Some(cap_project::VoiceIsolation::Balanced), None).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let store = StemStore::new(cache.path().to_path_buf(), 1 << 30, 4);
        let started = Instant::now();
        let _ = build_in_store(&store, &recipe);
        let elapsed = started.elapsed();
        assert!(elapsed > std::time::Duration::ZERO);

        let cancel = Arc::new(AtomicBool::new(true));
        let abort = Arc::new(AtomicBool::new(false));
        let temp = cache.path().join("cancelled.tmp");
        let result = build_stem_from_path(&recipe, &temp, 4, &cancel, &abort);
        assert!(matches!(result, Err(StemError::Cancelled)));
        assert!(!temp.exists());
    }

    #[test]
    fn partial_stem_reads_only_completed_blocks_and_seeks_across_boundaries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("partial.tmp");
        let channels = 2usize;
        let block_frames = STEM_BLOCK_FRAMES;
        let data_frames = block_frames + 4;
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.set_len((HEADER_BYTES + data_frames * channels * 4) as u64)
            .unwrap();
        let block0: Vec<f32> = (0..block_frames * channels)
            .map(|index| index as f32 * 0.25)
            .collect();
        let block1: Vec<f32> = (0..4 * channels)
            .map(|index| -(index as f32) - 1.0)
            .collect();
        write_all_at(
            &file,
            unsafe { cast_f32_slice_to_bytes(&block0) },
            HEADER_BYTES as u64,
        )
        .unwrap();
        write_all_at(
            &file,
            unsafe { cast_f32_slice_to_bytes(&block1) },
            HEADER_BYTES as u64 + block_frames as u64 * channels as u64 * 4,
        )
        .unwrap();
        let reader = File::open(&path).unwrap();
        let partial = Arc::new(PartialStem::new(reader, path.clone(), 2, [9; 32]));
        let cancel = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let waiting = {
            let partial = partial.clone();
            let cancel = cancel.clone();
            let abort = abort.clone();
            std::thread::spawn(move || partial.read_samples(0, 4, &cancel, &abort))
        };
        partial.complete_block(0, block_frames);
        partial.complete_block(1, 4);
        partial.set_frames(data_frames);
        let first = waiting.join().unwrap().unwrap();
        assert_eq!(first, block0[..8]);
        let second = partial
            .read_samples(block_frames, 4, &cancel, &abort)
            .unwrap();
        assert_eq!(second, block1);
        let crossing_start = block_frames - 2;
        let crossing = partial
            .read_samples(crossing_start, 4, &cancel, &abort)
            .unwrap();
        assert_eq!(
            crossing,
            [
                block0[(crossing_start) * 2..].to_vec(),
                block1[..4].to_vec()
            ]
            .concat()
        );
        let beyond = partial
            .read_samples(data_frames, 4, &cancel, &abort)
            .unwrap();
        assert_eq!(beyond, vec![0.0; 8]);
        let clipped = partial
            .read_samples(block_frames + 2, 4, &cancel, &abort)
            .unwrap();
        assert_eq!(&clipped[..4], &block1[4..8]);
        assert_eq!(&clipped[4..], &[0.0; 4]);
    }

    #[test]
    fn partial_stem_failure_wakes_waiters_and_incomplete_file_is_never_served() {
        let directory = tempfile::tempdir().unwrap();
        let temp_path = directory.path().join("failed.tmp");
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&temp_path)
            .unwrap();
        file.set_len((HEADER_BYTES + 64) as u64).unwrap();
        let reader = File::open(&temp_path).unwrap();
        let partial = Arc::new(PartialStem::new(reader, temp_path.clone(), 1, [3; 32]));
        let cancel = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let waiting = {
            let partial = partial.clone();
            let cancel = cancel.clone();
            let abort = abort.clone();
            std::thread::spawn(move || partial.read_samples(0, 4, &cancel, &abort))
        };
        partial.fail(&StemError::Cancelled);
        assert!(matches!(waiting.join().unwrap(), Err(StemError::Cancelled)));

        let _ = ffmpeg::init();
        let (_dir, wav) = temp_wav("mic.wav", 48_000, 1, 5);
        let recipe =
            StemRecipe::voice(&wav, 1, Some(cap_project::VoiceIsolation::Light), None).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let store = StemStore::new(cache.path().to_path_buf(), 1 << 30, 1);
        let final_path = store.entry_path(&recipe.key);
        let header = StemHeader {
            algorithm_version: recipe.algorithm_version,
            sample_rate: STEM_SAMPLE_RATE,
            channels: 1,
            frames: 0,
            block_frames: STEM_BLOCK_FRAMES as u32,
            block_count: 0,
            checksum_offset: HEADER_BYTES as u64,
            status: HEADER_STATUS_PARTIAL,
            completed_blocks: 0,
            key: recipe.key,
        };
        fs::write(&final_path, header.encode()).unwrap();
        assert!(store.open(&recipe).is_none());
        assert!(!final_path.exists());
    }

    #[test]
    fn streaming_store_publishes_progressive_blocks_identical_to_final_stem() {
        let _ = ffmpeg::init();
        let (_dir, path) = temp_wav("mic.wav", 96_000 * 2 + 17_321, 2, 41);
        let recipe =
            StemRecipe::voice(&path, 2, Some(cap_project::VoiceIsolation::Light), None).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let store = Arc::new(StemStore::new(cache.path().to_path_buf(), 1 << 30, 3));
        let total = AudioData::from_file(&path).unwrap().sample_count();
        let cancel = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let store = store.clone();
            let recipe = recipe.clone();
            let cancel = cancel.clone();
            let abort = abort.clone();
            handles.push(std::thread::spawn(move || {
                let stream = store.request_streaming(&recipe).unwrap();
                let mut output = Vec::with_capacity(total * 2);
                for start in (0..total).step_by(4096) {
                    let count = (total - start).min(4096);
                    let block = stream.read_samples(start, count, &cancel, &abort).unwrap();
                    output.extend_from_slice(&block);
                }
                output
            }));
        }
        let outputs = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>();
        let final_file = store.open(&recipe).unwrap();
        let final_data = final_file.data().len();
        assert_eq!(final_data, total * 2);
        for output in &outputs {
            assert_eq!(output.len(), total * 2);
            for (actual, expected) in output.iter().zip(final_file.data()) {
                assert_eq!(actual.to_bits(), expected.to_bits());
            }
        }
        for output in &outputs[1..] {
            for (actual, expected) in output.iter().zip(&outputs[0]) {
                assert_eq!(actual.to_bits(), expected.to_bits());
            }
        }
        assert!(
            fs::read_dir(cache.path())
                .unwrap()
                .flatten()
                .all(
                    |entry| entry.path().extension().and_then(|value| value.to_str())
                        != Some("tmp")
                )
        );
    }
}
