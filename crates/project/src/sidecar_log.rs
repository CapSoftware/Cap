use crate::{
    cursor::{CursorClickEvent, CursorEvents, CursorMoveEvent},
    keyboard::{KEYBOARD_EVENTS_MAGIC, KeyPressEvent, KeyboardEvents},
};
use serde::{
    Deserialize, Serialize, Serializer,
    ser::{Error as _, SerializeSeq},
};
use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub const SIDECAR_LOG_SUFFIX: &str = ".log";
pub const SIDECAR_LOG_HEADER_BYTES: u64 = HEADER_LEN as u64;

const LOG_MAGIC: &[u8; 8] = b"CAPSLOG1";
const HEADER_LEN: usize = 10;
const RECORD_HEADER_LEN: usize = 9;
const RECORD_KIND_CURSOR: u8 = 1;
const RECORD_KIND_KEYBOARD: u8 = 2;
const RECORD_KIND_BOUNDARY: u8 = 3;
const MAX_RECORD_BYTES: u32 = 64 * 1024 * 1024;
const IO_BUFFER_BYTES: usize = 64 * 1024;

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 {
                (value >> 1) ^ 0xEDB8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        let index = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[index];
    }
    !crc
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidecarStream {
    Cursor = 1,
    Keyboard = 2,
}

#[derive(Debug)]
pub enum SidecarLogError {
    Io(std::io::Error),
    NotALog,
    WrongStream { expected: SidecarStream, found: u8 },
    Encoding(String),
    Json(serde_json::Error),
}

impl fmt::Display for SidecarLogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::NotALog => formatter.write_str("file is not an incremental sidecar log"),
            Self::WrongStream { expected, found } => write!(
                formatter,
                "sidecar log holds stream {found}, expected {}",
                *expected as u8
            ),
            Self::Encoding(message) => write!(formatter, "{message}"),
            Self::Json(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for SidecarLogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for SidecarLogError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for SidecarLogError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Serialize, Deserialize)]
pub struct CursorLogRecord {
    pub moves: Vec<CursorMoveEvent>,
    pub clicks: Vec<CursorClickEvent>,
}

#[derive(Serialize)]
struct CursorLogRecordRef<'a> {
    moves: &'a [CursorMoveEvent],
    clicks: &'a [CursorClickEvent],
}

pub fn sidecar_log_path(canonical_path: &Path) -> PathBuf {
    let mut name = canonical_path.as_os_str().to_os_string();
    name.push(SIDECAR_LOG_SUFFIX);
    PathBuf::from(name)
}

fn encode_log_record(kind: u8, payload: &[u8]) -> Result<Vec<u8>, SidecarLogError> {
    let length = u32::try_from(payload.len())
        .map_err(|_| SidecarLogError::Encoding("sidecar log record is too large".into()))?;
    if length > MAX_RECORD_BYTES {
        return Err(SidecarLogError::Encoding(
            "sidecar log record is too large".into(),
        ));
    }
    let mut record = Vec::with_capacity(RECORD_HEADER_LEN + payload.len());
    record.push(kind);
    record.extend_from_slice(&length.to_le_bytes());
    record.extend_from_slice(&crc32(payload).to_le_bytes());
    record.extend_from_slice(payload);
    Ok(record)
}

pub fn encode_cursor_record(
    moves: &[CursorMoveEvent],
    clicks: &[CursorClickEvent],
) -> Result<Vec<u8>, SidecarLogError> {
    let mut payload = Vec::new();
    bincode::serde::encode_into_std_write(
        &CursorLogRecordRef { moves, clicks },
        &mut payload,
        bincode::config::standard(),
    )
    .map_err(|error| SidecarLogError::Encoding(error.to_string()))?;
    encode_log_record(RECORD_KIND_CURSOR, &payload)
}

pub fn encode_keyboard_record(presses: &[KeyPressEvent]) -> Result<Vec<u8>, SidecarLogError> {
    let mut payload = Vec::new();
    bincode::serde::encode_into_std_write(&presses, &mut payload, bincode::config::standard())
        .map_err(|error| SidecarLogError::Encoding(error.to_string()))?;
    encode_log_record(RECORD_KIND_KEYBOARD, &payload)
}

pub fn encode_boundary_record(label: &str) -> Result<Vec<u8>, SidecarLogError> {
    encode_log_record(RECORD_KIND_BOUNDARY, label.as_bytes())
}

pub struct SidecarLogWriter {
    writer: BufWriter<File>,
    stream: SidecarStream,
}

impl SidecarLogWriter {
    pub fn create(canonical_path: &Path, stream: SidecarStream) -> std::io::Result<Self> {
        let path = sidecar_log_path(canonical_path);
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, file);
        writer.write_all(LOG_MAGIC)?;
        writer.write_all(&[stream as u8, 0])?;
        Ok(Self { writer, stream })
    }

    pub fn open_at(
        canonical_path: &Path,
        stream: SidecarStream,
        committed_bytes: u64,
    ) -> std::io::Result<Self> {
        if committed_bytes < SIDECAR_LOG_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid sidecar log length",
            ));
        }
        let path = sidecar_log_path(canonical_path);
        let mut file = OpenOptions::new().write(true).open(path)?;
        file.set_len(committed_bytes)?;
        file.seek(SeekFrom::Start(committed_bytes))?;
        Ok(Self {
            writer: BufWriter::with_capacity(IO_BUFFER_BYTES, file),
            stream,
        })
    }

    pub fn stream(&self) -> SidecarStream {
        self.stream
    }

    pub fn write_record(&mut self, record: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(record)
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SidecarLogStats {
    pub valid_bytes: u64,
    pub total_bytes: u64,
    pub torn_tail: bool,
}

struct LogReader {
    reader: BufReader<File>,
    total_bytes: u64,
    valid_bytes: u64,
    done: bool,
    invalid: bool,
}

impl LogReader {
    fn open(path: &Path, expected: SidecarStream) -> Result<Self, SidecarLogError> {
        let file = File::open(path)?;
        let total_bytes = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let mut reader = BufReader::with_capacity(IO_BUFFER_BYTES, file);
        let mut header = [0u8; HEADER_LEN];
        let mut got = 0;
        while got < HEADER_LEN {
            match reader.read(&mut header[got..]) {
                Ok(0) => break,
                Ok(count) => got += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if got == 0 {
            return Ok(Self {
                reader,
                total_bytes,
                valid_bytes: 0,
                done: true,
                invalid: false,
            });
        }
        if got < HEADER_LEN {
            if got > 0 {
                let magic_bytes = got.min(LOG_MAGIC.len());
                if &header[..magic_bytes] != &LOG_MAGIC[..magic_bytes] {
                    return Err(SidecarLogError::NotALog);
                }
                if got > LOG_MAGIC.len() && header[LOG_MAGIC.len()] != expected as u8 {
                    return Err(SidecarLogError::WrongStream {
                        expected,
                        found: header[LOG_MAGIC.len()],
                    });
                }
            }
            return Ok(Self {
                reader,
                total_bytes,
                valid_bytes: 0,
                done: true,
                invalid: true,
            });
        }
        if &header[..8] != LOG_MAGIC {
            return Err(SidecarLogError::NotALog);
        }
        let found = header[8];
        if found != expected as u8 {
            return Err(SidecarLogError::WrongStream { expected, found });
        }
        Ok(Self {
            reader,
            total_bytes,
            valid_bytes: SIDECAR_LOG_HEADER_BYTES,
            done: false,
            invalid: false,
        })
    }

    fn next_record(&mut self) -> Result<Option<(u8, Vec<u8>)>, SidecarLogError> {
        if self.done {
            return Ok(None);
        }
        let mut header = [0u8; RECORD_HEADER_LEN];
        let mut got = 0;
        while got < RECORD_HEADER_LEN {
            match self.reader.read(&mut header[got..]) {
                Ok(0) => break,
                Ok(count) => got += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if got < RECORD_HEADER_LEN {
            self.done = true;
            if got > 0 || self.valid_bytes < self.total_bytes {
                self.invalid = true;
            }
            return Ok(None);
        }
        let kind = header[0];
        let length = u32::from_le_bytes(header[1..5].try_into().expect("four bytes"));
        let expected_crc = u32::from_le_bytes(header[5..9].try_into().expect("four bytes"));
        let remaining = self
            .total_bytes
            .saturating_sub(self.valid_bytes.saturating_add(RECORD_HEADER_LEN as u64));
        if length > MAX_RECORD_BYTES || u64::from(length) > remaining {
            self.done = true;
            self.invalid = true;
            return Ok(None);
        }
        let mut payload = vec![0u8; length as usize];
        if let Err(error) = self.reader.read_exact(&mut payload) {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                self.done = true;
                self.invalid = true;
                return Ok(None);
            }
            return Err(error.into());
        }
        if crc32(&payload) != expected_crc {
            self.done = true;
            self.invalid = true;
            return Ok(None);
        }
        self.valid_bytes = self
            .valid_bytes
            .saturating_add(RECORD_HEADER_LEN as u64)
            .saturating_add(u64::from(length));
        Ok(Some((kind, payload)))
    }

    fn mark_invalid(&mut self) {
        self.done = true;
        self.invalid = true;
    }

    fn stats(&self) -> SidecarLogStats {
        SidecarLogStats {
            valid_bytes: self.valid_bytes,
            total_bytes: self.total_bytes,
            torn_tail: self.invalid || self.valid_bytes < self.total_bytes,
        }
    }
}

fn decode_cursor_record(payload: &[u8]) -> Result<CursorLogRecord, SidecarLogError> {
    let (record, consumed) = bincode::serde::decode_from_slice::<CursorLogRecord, _>(
        payload,
        bincode::config::standard(),
    )
    .map_err(|error| SidecarLogError::Encoding(error.to_string()))?;
    if consumed != payload.len() {
        return Err(SidecarLogError::Encoding(
            "cursor log record has trailing bytes".into(),
        ));
    }
    Ok(record)
}

fn decode_keyboard_record(payload: &[u8]) -> Result<Vec<KeyPressEvent>, SidecarLogError> {
    let (presses, consumed) = bincode::serde::decode_from_slice::<Vec<KeyPressEvent>, _>(
        payload,
        bincode::config::standard(),
    )
    .map_err(|error| SidecarLogError::Encoding(error.to_string()))?;
    if consumed != payload.len() {
        return Err(SidecarLogError::Encoding(
            "keyboard log record has trailing bytes".into(),
        ));
    }
    Ok(presses)
}

pub struct CursorLogReplay {
    pub events: CursorEvents,
    pub stats: SidecarLogStats,
}

pub struct KeyboardLogReplay {
    pub events: KeyboardEvents,
    pub stats: SidecarLogStats,
}

pub fn replay_cursor_log(path: &Path) -> Result<CursorLogReplay, SidecarLogError> {
    let mut reader = LogReader::open(path, SidecarStream::Cursor)?;
    let mut events = CursorEvents::default();
    while let Some((kind, payload)) = reader.next_record()? {
        if kind != RECORD_KIND_CURSOR {
            continue;
        }
        match decode_cursor_record(&payload) {
            Ok(record) => {
                events.moves.extend(record.moves);
                events.clicks.extend(record.clicks);
            }
            Err(_) => {
                reader.mark_invalid();
                break;
            }
        }
    }
    let stats = reader.stats();
    Ok(CursorLogReplay { events, stats })
}

pub fn replay_keyboard_log(path: &Path) -> Result<KeyboardLogReplay, SidecarLogError> {
    let mut reader = LogReader::open(path, SidecarStream::Keyboard)?;
    let mut events = KeyboardEvents::default();
    while let Some((kind, payload)) = reader.next_record()? {
        if kind != RECORD_KIND_KEYBOARD {
            continue;
        }
        match decode_keyboard_record(&payload) {
            Ok(presses) => events.presses.extend(presses),
            Err(_) => {
                reader.mark_invalid();
                break;
            }
        }
    }
    let stats = reader.stats();
    Ok(KeyboardLogReplay { events, stats })
}

fn write_stream_atomically<F>(path: &Path, write: F) -> Result<(), SidecarLogError>
where
    F: Fn(&mut BufWriter<File>) -> Result<(), SidecarLogError>,
{
    let write_file = |target: &Path| -> Result<(), SidecarLogError> {
        let file = File::create(target)?;
        let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, file);
        write(&mut writer)?;
        writer.flush()?;
        Ok(())
    };
    let mut temp_name = path.as_os_str().to_os_string();
    temp_name.push(".tmp");
    let temp_path = PathBuf::from(temp_name);
    if let Err(error) = write_file(&temp_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    match std::fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            tracing::warn!(path = %path.display(), %error, "Atomic sidecar finalize failed, writing in place");
            write_file(path)
        }
    }
}

fn remove_finalized_log(log_path: &Path) -> Result<(), SidecarLogError> {
    match std::fs::remove_file(log_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn finalize_cursor_log(log_path: &Path, canonical_path: &Path) -> Result<(), SidecarLogError> {
    let source = log_path.to_path_buf();
    write_stream_atomically(canonical_path, |output| {
        output.write_all(b"{\"clicks\":[")?;
        let mut first = true;
        {
            let mut reader = LogReader::open(&source, SidecarStream::Cursor)?;
            while let Some((kind, payload)) = reader.next_record()? {
                if kind != RECORD_KIND_CURSOR {
                    continue;
                }
                let record = match decode_cursor_record(&payload) {
                    Ok(record) => record,
                    Err(_) => {
                        reader.mark_invalid();
                        break;
                    }
                };
                for click in &record.clicks {
                    if first {
                        first = false;
                    } else {
                        output.write_all(b",")?;
                    }
                    serde_json::to_writer(&mut *output, click)?;
                }
            }
        }
        output.write_all(b"],\"moves\":[")?;
        let mut first = true;
        {
            let mut reader = LogReader::open(&source, SidecarStream::Cursor)?;
            while let Some((kind, payload)) = reader.next_record()? {
                if kind != RECORD_KIND_CURSOR {
                    continue;
                }
                let record = match decode_cursor_record(&payload) {
                    Ok(record) => record,
                    Err(_) => {
                        reader.mark_invalid();
                        break;
                    }
                };
                for event in &record.moves {
                    if first {
                        first = false;
                    } else {
                        output.write_all(b",")?;
                    }
                    serde_json::to_writer(&mut *output, event)?;
                }
            }
        }
        output.write_all(b"]}")?;
        Ok(())
    })?;
    remove_finalized_log(log_path)
}

struct PressesFromLog<'a> {
    log_path: &'a Path,
    count: usize,
}

impl Serialize for PressesFromLog<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut reader =
            LogReader::open(self.log_path, SidecarStream::Keyboard).map_err(S::Error::custom)?;
        let mut sequence = serializer.serialize_seq(Some(self.count))?;
        let mut emitted = 0usize;
        while let Some((kind, payload)) = reader.next_record().map_err(S::Error::custom)? {
            if kind != RECORD_KIND_KEYBOARD {
                continue;
            }
            let presses = match decode_keyboard_record(&payload) {
                Ok(presses) => presses,
                Err(_) => {
                    reader.mark_invalid();
                    break;
                }
            };
            for press in &presses {
                sequence.serialize_element(press)?;
                emitted += 1;
            }
        }
        if emitted != self.count {
            return Err(S::Error::custom("keyboard log changed during finalization"));
        }
        sequence.end()
    }
}

pub fn finalize_keyboard_log(
    log_path: &Path,
    canonical_path: &Path,
) -> Result<(), SidecarLogError> {
    let count = {
        let mut reader = LogReader::open(log_path, SidecarStream::Keyboard)?;
        let mut count = 0usize;
        while let Some((kind, payload)) = reader.next_record()? {
            if kind != RECORD_KIND_KEYBOARD {
                continue;
            }
            match decode_keyboard_record(&payload) {
                Ok(presses) => {
                    count = count.checked_add(presses.len()).ok_or_else(|| {
                        SidecarLogError::Encoding("keyboard event count overflow".into())
                    })?;
                }
                Err(_) => {
                    reader.mark_invalid();
                    break;
                }
            }
        }
        count
    };
    let source = log_path.to_path_buf();
    write_stream_atomically(canonical_path, |output| {
        output.write_all(KEYBOARD_EVENTS_MAGIC)?;
        let presses = PressesFromLog {
            log_path: &source,
            count,
        };
        bincode::serde::encode_into_std_write(&presses, output, bincode::config::standard())
            .map_err(|error| SidecarLogError::Encoding(error.to_string()))?;
        Ok(())
    })?;
    remove_finalized_log(log_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Generator(u64);

    impl Generator {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0
        }

        fn range(&mut self, end: usize) -> usize {
            (self.next() % end as u64) as usize
        }
    }

    fn move_event(seed: usize) -> CursorMoveEvent {
        CursorMoveEvent {
            active_modifiers: if seed % 7 == 0 {
                vec!["Shift".into(), "Meta".into()]
            } else {
                vec![]
            },
            cursor_id: if seed % 13 == 0 {
                "文字🖱".into()
            } else {
                (seed % 5).to_string()
            },
            time_ms: seed as f64 * 16.6667,
            x: (seed % 997) as f64 / 997.25,
            y: (seed % 541) as f64 / 541.5,
        }
    }

    fn click_event(seed: usize) -> CursorClickEvent {
        CursorClickEvent {
            active_modifiers: if seed % 5 == 0 {
                vec!["Control".into()]
            } else {
                vec![]
            },
            cursor_num: (seed % 3) as u8,
            cursor_id: (seed % 4).to_string(),
            time_ms: seed as f64 * 31.25,
            down: seed % 2 == 0,
        }
    }

    fn key_event(seed: usize) -> KeyPressEvent {
        KeyPressEvent {
            key: if seed % 9 == 0 {
                "⌘".into()
            } else {
                char::from(b'a' + (seed % 26) as u8).to_string()
            },
            key_code: format!("Key{}", (seed % 26) as u8 + b'A'),
            time_ms: seed as f64 * 12.5,
            down: seed % 2 == 1,
        }
    }

    fn load_cursor(path: &Path) -> Result<CursorEvents, String> {
        CursorEvents::load_from_file(path)
    }

    fn load_keyboard(path: &Path) -> Result<KeyboardEvents, String> {
        KeyboardEvents::load_from_file(path)
    }

    #[test]
    fn randomized_logs_replay_and_finalize_to_the_legacy_files() {
        let directory = tempfile::tempdir().unwrap();
        let cursor_path = directory.path().join("cursor.json");
        let keyboard_path = directory.path().join("keyboard.bin");
        let mut cursor_log = SidecarLogWriter::create(&cursor_path, SidecarStream::Cursor).unwrap();
        let mut keyboard_log =
            SidecarLogWriter::create(&keyboard_path, SidecarStream::Keyboard).unwrap();
        let mut expected_cursor = CursorEvents::default();
        let mut expected_keyboard = KeyboardEvents::default();
        let mut generator = Generator(0x51DE_CAFE);

        for batch in 0..80 {
            let moves: Vec<_> = (0..generator.range(8))
                .map(|_| move_event(generator.range(10_000)))
                .collect();
            let clicks: Vec<_> = (0..generator.range(4))
                .map(|_| click_event(generator.range(500)))
                .collect();
            let presses: Vec<_> = (0..generator.range(6))
                .map(|_| key_event(generator.range(5_000)))
                .collect();
            if !moves.is_empty() || !clicks.is_empty() {
                let record = encode_cursor_record(&moves, &clicks).unwrap();
                cursor_log.write_record(&record).unwrap();
                expected_cursor.moves.extend(moves);
                expected_cursor.clicks.extend(clicks);
            }
            if !presses.is_empty() {
                let record = encode_keyboard_record(&presses).unwrap();
                keyboard_log.write_record(&record).unwrap();
                expected_keyboard.presses.extend(presses);
            }
            if batch % 11 == 3 {
                cursor_log
                    .write_record(&encode_boundary_record("segment_paused").unwrap())
                    .unwrap();
                cursor_log
                    .write_record(&encode_boundary_record("segment_resumed").unwrap())
                    .unwrap();
            }
            cursor_log.flush().unwrap();
            keyboard_log.flush().unwrap();

            assert!(!cursor_path.exists());
            assert!(!keyboard_path.exists());
            let loaded_cursor = load_cursor(&cursor_path).unwrap();
            assert_eq!(loaded_cursor.moves, expected_cursor.moves);
            assert_eq!(loaded_cursor.clicks, expected_cursor.clicks);
            let loaded_keyboard = load_keyboard(&keyboard_path).unwrap();
            assert_eq!(loaded_keyboard.presses, expected_keyboard.presses);
            assert_eq!(
                CursorEvents::load_clicks_from_file(&cursor_path).unwrap(),
                expected_cursor.clicks
            );
        }

        finalize_cursor_log(&sidecar_log_path(&cursor_path), &cursor_path).unwrap();
        finalize_keyboard_log(&sidecar_log_path(&keyboard_path), &keyboard_path).unwrap();
        assert!(!sidecar_log_path(&cursor_path).exists());
        assert!(!sidecar_log_path(&keyboard_path).exists());
        assert_eq!(
            std::fs::read(&cursor_path).unwrap(),
            serde_json::to_vec(&expected_cursor).unwrap()
        );
        assert_eq!(
            std::fs::read(&keyboard_path).unwrap(),
            expected_keyboard.to_bytes().unwrap()
        );
        let loaded_cursor = load_cursor(&cursor_path).unwrap();
        let parsed_canonical: CursorEvents =
            serde_json::from_slice(&std::fs::read(&cursor_path).unwrap()).unwrap();
        assert_eq!(loaded_cursor.moves, parsed_canonical.moves);
        assert_eq!(loaded_cursor.clicks, parsed_canonical.clicks);
        assert_eq!(
            load_keyboard(&keyboard_path).unwrap().presses,
            expected_keyboard.presses
        );
    }

    #[test]
    fn every_truncation_replays_only_complete_records() {
        let directory = tempfile::tempdir().unwrap();
        let log_path = directory.path().join("cursor.json.log");
        let canonical_path = directory.path().join("cursor.json");
        let mut expected_states = vec![(0usize, CursorEvents::default())];
        let mut bytes = {
            let mut header = LOG_MAGIC.to_vec();
            header.extend_from_slice(&[SidecarStream::Cursor as u8, 0]);
            header
        };
        let mut expected = CursorEvents::default();
        let mut generator = Generator(0xC0FF_EE12);
        for batch in 0..6 {
            let moves: Vec<_> = (0..2 + batch % 3)
                .map(|_| move_event(generator.range(1000)))
                .collect();
            let clicks: Vec<_> = (0..1 + batch % 2)
                .map(|_| click_event(generator.range(100)))
                .collect();
            bytes.extend_from_slice(&encode_cursor_record(&moves, &clicks).unwrap());
            expected.moves.extend(moves);
            expected.clicks.extend(clicks);
            expected_states.push((bytes.len(), expected.clone()));
        }
        bytes.extend_from_slice(&encode_boundary_record("segment_dropped").unwrap());
        let boundary_end = bytes.len();
        expected_states.push((boundary_end, expected.clone()));

        let full_event_bytes = {
            let mut copy = bytes.clone();
            copy.extend_from_slice(&[0x01, 0x02, 0x03]);
            copy
        };
        for truncation in 0..=full_event_bytes.len() {
            let state_index = if truncation < HEADER_LEN {
                0
            } else {
                let mut index = 0;
                for (position, (end, _)) in expected_states.iter().enumerate() {
                    if *end <= truncation {
                        index = position;
                    }
                }
                index
            };
            let expected_events = &expected_states[state_index].1;
            let on_boundary = truncation == 0
                || truncation == HEADER_LEN
                || expected_states.iter().any(|(end, _)| *end == truncation);
            std::fs::write(&log_path, &full_event_bytes[..truncation]).unwrap();
            let replay = replay_cursor_log(&log_path).unwrap();
            assert_eq!(replay.events.moves, expected_events.moves);
            assert_eq!(replay.events.clicks, expected_events.clicks);
            assert_eq!(replay.stats.torn_tail, !on_boundary);
            let loaded = load_cursor(&canonical_path).unwrap();
            assert_eq!(loaded.moves, expected_events.moves);
            assert_eq!(loaded.clicks, expected_events.clicks);

            finalize_cursor_log(&log_path, &canonical_path).unwrap();
            assert_eq!(
                std::fs::read(&canonical_path).unwrap(),
                serde_json::to_vec(expected_events).unwrap()
            );
            assert!(!log_path.exists());
        }
    }

    #[test]
    fn every_keyboard_truncation_replays_only_complete_records() {
        let directory = tempfile::tempdir().unwrap();
        let log_path = directory.path().join("keyboard.bin.log");
        let canonical_path = directory.path().join("keyboard.bin");
        let mut expected_states = vec![(0usize, Vec::new())];
        let mut bytes = {
            let mut header = LOG_MAGIC.to_vec();
            header.extend_from_slice(&[SidecarStream::Keyboard as u8, 0]);
            header
        };
        let mut expected: Vec<KeyPressEvent> = Vec::new();
        for batch in 0..6 {
            let presses: Vec<_> = (0..1 + batch % 3)
                .map(|_| key_event(10 + batch * 7))
                .collect();
            bytes.extend_from_slice(&encode_keyboard_record(&presses).unwrap());
            expected.extend(presses);
            expected_states.push((bytes.len(), expected.clone()));
        }
        for truncation in 0..=bytes.len() {
            let state_index = if truncation < HEADER_LEN {
                0
            } else {
                let mut index = 0;
                for (position, (end, _)) in expected_states.iter().enumerate() {
                    if *end <= truncation {
                        index = position;
                    }
                }
                index
            };
            let expected_presses = &expected_states[state_index].1;
            let on_boundary = truncation == 0
                || truncation == HEADER_LEN
                || expected_states.iter().any(|(end, _)| *end == truncation);
            std::fs::write(&log_path, &bytes[..truncation]).unwrap();
            let replay = replay_keyboard_log(&log_path).unwrap();
            assert_eq!(&replay.events.presses, expected_presses);
            assert_eq!(replay.stats.torn_tail, !on_boundary);
            let loaded = load_keyboard(&canonical_path).unwrap();
            assert_eq!(&loaded.presses, expected_presses);

            finalize_keyboard_log(&log_path, &canonical_path).unwrap();
            assert_eq!(
                std::fs::read(&canonical_path).unwrap(),
                KeyboardEvents {
                    presses: expected_presses.clone()
                }
                .to_bytes()
                .unwrap()
            );
            assert!(!log_path.exists());
        }
    }

    #[test]
    fn non_log_files_fall_back_to_legacy_sidecars() {
        let directory = tempfile::tempdir().unwrap();
        let cursor_path = directory.path().join("cursor.json");
        let keyboard_path = directory.path().join("keyboard.bin");
        let cursor = CursorEvents {
            clicks: vec![click_event(12)],
            moves: vec![move_event(34)],
        };
        let keyboard = KeyboardEvents {
            presses: vec![key_event(56)],
        };
        std::fs::write(&cursor_path, serde_json::to_vec(&cursor).unwrap()).unwrap();
        std::fs::write(&keyboard_path, keyboard.to_bytes().unwrap()).unwrap();
        std::fs::write(sidecar_log_path(&cursor_path), b"not a log").unwrap();
        std::fs::write(sidecar_log_path(&keyboard_path), b"not a log").unwrap();
        let loaded_cursor = load_cursor(&cursor_path).unwrap();
        assert_eq!(loaded_cursor.moves, cursor.moves);
        assert_eq!(loaded_cursor.clicks, cursor.clicks);
        assert_eq!(
            load_keyboard(&keyboard_path).unwrap().presses,
            keyboard.presses
        );
    }
}
