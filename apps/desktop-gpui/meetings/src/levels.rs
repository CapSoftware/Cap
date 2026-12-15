use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub const RATE: u32 = 16_000;
pub const FRAME: usize = 480;
pub const MIN_FRAME: usize = FRAME / 2;

const HEADER: &[u8; 8] = b"CAPLVL01";
const TRAILER: &[u8; 8] = b"CAPLVLEN";
const TRAILER_LEN: usize = 32;
const FLUSH_FRAMES: usize = 64;
const SIDECAR_SUFFIX: &str = ".levels";

pub fn sidecar_path(audio: &Path) -> PathBuf {
    let mut name = audio.as_os_str().to_os_string();
    name.push(SIDECAR_SUFFIX);
    PathBuf::from(name)
}

pub fn frame_count(samples: u64) -> u64 {
    let full = samples / FRAME as u64;
    let rest = (samples % FRAME as u64) as usize;
    full + u64::from(rest >= MIN_FRAME)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LevelFrames {
    sum: f32,
    len: usize,
}

impl LevelFrames {
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        let mut rest = samples;
        if self.len > 0 {
            let take = (FRAME - self.len).min(rest.len());
            for sample in &rest[..take] {
                self.sum += sample * sample;
            }
            self.len += take;
            rest = &rest[take..];
            if self.len == FRAME {
                out.push(db(self.sum / FRAME as f32));
                self.sum = 0.0;
                self.len = 0;
            }
        }
        for frame in rest.chunks_exact(FRAME) {
            let mut sum = 0.0f32;
            for sample in frame {
                sum += sample * sample;
            }
            out.push(db(sum / FRAME as f32));
        }
        let tail = rest.chunks_exact(FRAME).remainder();
        if !tail.is_empty() {
            for sample in tail {
                self.sum += sample * sample;
            }
            self.len = tail.len();
        }
    }

    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.len >= MIN_FRAME {
            out.push(db(self.sum / self.len as f32));
        }
        self.sum = 0.0;
        self.len = 0;
    }
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-12).log10()
}

pub fn levels_from_pcm(pcm: &[f32]) -> Vec<f32> {
    let mut frames = LevelFrames::default();
    let mut out = Vec::new();
    frames.push(pcm, &mut out);
    frames.finish(&mut out);
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct LevelLog {
    pub samples: u64,
    pub levels: Vec<f32>,
}

impl LevelLog {
    pub fn positions(&self, offset_samples: u64) -> impl Iterator<Item = (u64, f32)> + '_ {
        self.levels
            .iter()
            .enumerate()
            .map(move |(index, db)| (offset_samples + (index * FRAME) as u64, *db))
    }
}

pub struct LevelLogWriter {
    path: PathBuf,
    file: Option<File>,
    frames: LevelFrames,
    pending: Vec<f32>,
    total: u64,
    finished: bool,
    ok: bool,
    audio_len: Option<u64>,
}

impl LevelLogWriter {
    pub fn create(path: &Path) -> Self {
        let file = open_private(path).and_then(|mut file| {
            file.write_all(HEADER)?;
            Ok(file)
        });
        Self {
            path: path.to_path_buf(),
            file: file.ok(),
            frames: LevelFrames::default(),
            pending: Vec::new(),
            total: 0,
            finished: false,
            ok: false,
            audio_len: None,
        }
    }

    pub fn set_audio_len(&mut self, len: u64) {
        self.audio_len = Some(len);
    }

    pub fn push(&mut self, samples: &[f32]) {
        if self.finished || self.file.is_none() || samples.is_empty() {
            return;
        }
        self.total += samples.len() as u64;
        self.frames.push(samples, &mut self.pending);
        if self.pending.len() >= FLUSH_FRAMES {
            self.flush();
        }
    }

    pub fn finish(&mut self) -> bool {
        if self.finished {
            return self.ok;
        }
        self.finished = true;
        if self.file.is_none() {
            return false;
        }
        self.frames.finish(&mut self.pending);
        if !self.flush() {
            return false;
        }
        let Some(mut file) = self.file.take() else {
            return false;
        };
        let mut trailer = [0u8; TRAILER_LEN];
        trailer[..8].copy_from_slice(TRAILER);
        trailer[8..16].copy_from_slice(&self.total.to_le_bytes());
        trailer[16..24].copy_from_slice(&frame_count(self.total).to_le_bytes());
        trailer[24..32].copy_from_slice(&self.audio_len.unwrap_or(0).to_le_bytes());
        self.ok = file.write_all(&trailer).is_ok() && file.flush().is_ok();
        self.ok
    }

    fn flush(&mut self) -> bool {
        if self.pending.is_empty() {
            return true;
        }
        let Some(file) = self.file.as_mut() else {
            return false;
        };
        let mut bytes = Vec::with_capacity(self.pending.len() * 4);
        for db in self.pending.drain(..) {
            bytes.extend_from_slice(&db.to_le_bytes());
        }
        if file.write_all(&bytes).is_err() || file.flush().is_err() {
            self.file = None;
            return false;
        }
        true
    }
}

impl Drop for LevelLogWriter {
    fn drop(&mut self) {
        if !self.ok {
            self.file = None;
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(unix)]
fn open_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

pub fn read_levels(path: &Path) -> Option<LevelLog> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.read_to_end(&mut bytes).ok()?;
    if bytes.len() < HEADER.len() + TRAILER_LEN || &bytes[..HEADER.len()] != HEADER {
        return None;
    }
    let trailer_at = bytes.len() - TRAILER_LEN;
    if &bytes[trailer_at..trailer_at + 8] != TRAILER {
        return None;
    }
    let samples = u64::from_le_bytes(bytes[trailer_at + 8..trailer_at + 16].try_into().ok()?);
    let entries = u64::from_le_bytes(bytes[trailer_at + 16..trailer_at + 24].try_into().ok()?);
    let audio_len = u64::from_le_bytes(bytes[trailer_at + 24..trailer_at + 32].try_into().ok()?);
    let expected = frame_count(samples);
    if entries != expected {
        return None;
    }
    if audio_len > 0 {
        let name = path.file_name()?.to_str()?;
        let audio = path.with_file_name(name.strip_suffix(SIDECAR_SUFFIX)?);
        let actual = std::fs::metadata(audio).ok()?.len();
        if actual != audio_len {
            return None;
        }
    }
    let expected_len = HEADER.len() + (expected as usize).checked_mul(4)? + TRAILER_LEN;
    if bytes.len() != expected_len {
        return None;
    }
    let mut levels = Vec::with_capacity(expected as usize);
    for chunk in bytes[HEADER.len()..trailer_at].chunks_exact(4) {
        let db = f32::from_le_bytes(chunk.try_into().ok()?);
        if !db.is_finite() {
            return None;
        }
        levels.push(db);
    }
    Some(LevelLog { samples, levels })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(seed: u64, len: usize) -> Vec<f32> {
        let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (0..len)
            .map(|i| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let noise = ((state >> 33) as f32 / u32::MAX as f32 - 0.5) * 0.2;
                (i as f32 * 0.05).sin() * 0.1 + noise
            })
            .collect()
    }

    fn reference(pcm: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        for frame in pcm.chunks(FRAME) {
            if frame.len() < MIN_FRAME {
                continue;
            }
            let power = frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32;
            out.push(10.0 * power.max(1e-12).log10());
        }
        out
    }

    #[test]
    fn chunked_levels_match_single_decode_frames() {
        for len in [
            0usize, 1, 239, 240, 479, 480, 481, 959, 960, 961, 16_000, 48_123,
        ] {
            let samples = pcm(len as u64, len);
            let expected = reference(&samples);
            assert_eq!(levels_from_pcm(&samples), expected, "len {len}");
            let mut frames = LevelFrames::default();
            let mut got = Vec::new();
            for chunk in samples.chunks(777) {
                frames.push(chunk, &mut got);
            }
            frames.finish(&mut got);
            assert_eq!(got, expected, "chunked len {len}");
        }
    }

    #[test]
    fn sidecar_round_trips_complete_logs_and_rejects_torn_or_corrupt_ones() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("you.ogg");
        let path = sidecar_path(&audio);
        assert_eq!(path.file_name().unwrap(), "you.ogg.levels");
        let samples = pcm(7, 32_777);
        let expected = levels_from_pcm(&samples);
        let mut writer = LevelLogWriter::create(&path);
        for chunk in samples.chunks(1_333) {
            writer.push(chunk);
        }
        assert!(writer.finish());
        drop(writer);
        let log = read_levels(&path).unwrap();
        assert_eq!(log.samples, samples.len() as u64);
        assert_eq!(log.levels, expected);

        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(read_levels(&path).is_none(), "truncated tail");
        let mut corrupt = bytes.clone();
        corrupt[bytes.len() - 8] ^= 0xff;
        std::fs::write(&path, &corrupt).unwrap();
        assert!(read_levels(&path).is_none(), "corrupt trailer");
        let mut nan = bytes.clone();
        nan[HEADER.len()..HEADER.len() + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        std::fs::write(&path, &nan).unwrap();
        assert!(read_levels(&path).is_none(), "non-finite level");
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_levels(&path).is_some());
    }

    #[test]
    fn a_log_for_a_different_audio_length_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("you.ogg");
        std::fs::write(&audio, b"audio bytes").unwrap();
        let path = sidecar_path(&audio);
        let mut writer = LevelLogWriter::create(&path);
        writer.set_audio_len(11);
        writer.push(&pcm(9, 1_000));
        assert!(writer.finish());
        drop(writer);
        assert!(read_levels(&path).is_some());
        std::fs::write(&audio, b"changed audio bytes").unwrap();
        assert!(read_levels(&path).is_none());
        std::fs::remove_file(&audio).unwrap();
        assert!(read_levels(&path).is_none());
    }

    #[test]
    fn an_unfinished_or_failed_writer_leaves_no_valid_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("you.ogg.levels");
        let mut writer = LevelLogWriter::create(&path);
        writer.push(&pcm(1, 16_000));
        drop(writer);
        assert!(read_levels(&path).is_none());
        let mut writer = LevelLogWriter::create(&dir.path().join("missing/you.ogg.levels"));
        writer.push(&pcm(1, 16_000));
        assert!(!writer.finish());
    }

    #[cfg(unix)]
    #[test]
    fn level_sidecar_is_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("you.ogg.levels");
        let mut writer = LevelLogWriter::create(&path);
        writer.push(&pcm(3, 480));
        assert!(writer.finish());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
