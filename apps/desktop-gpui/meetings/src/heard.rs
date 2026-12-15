use std::{collections::HashMap, fs, path::Path, time::SystemTime};

use crate::transcript::{LogLine, Source, Transcript, Utterance};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint {
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Debug)]
struct HeardLine {
    source: Source,
    spans: Vec<(u64, u64)>,
}

#[derive(Clone, Debug, Default)]
pub struct HeardIndex {
    lines: HashMap<String, HeardLine>,
    fingerprint: Option<Fingerprint>,
    valid: bool,
    dirty: bool,
}

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let meta = fs::metadata(path).ok()?;
    Some(Fingerprint {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn line_spans(utterance: &Utterance, source: Source) -> Option<HeardLine> {
    if !utterance.is_final {
        return None;
    }
    let spans = if utterance.words.is_empty() {
        vec![(utterance.start_ms, utterance.end_ms.max(utterance.start_ms))]
    } else {
        utterance
            .words
            .iter()
            .map(|w| (w.start_ms, w.end_ms.max(w.start_ms)))
            .collect()
    };
    Some(HeardLine { source, spans })
}

impl HeardIndex {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let (transcript, _) = Transcript::load_jsonl(path)?;
        Ok(Self::from_transcript(&transcript, path))
    }

    pub fn from_transcript(transcript: &Transcript, path: &Path) -> Self {
        let mut lines = HashMap::new();
        for u in transcript.utterances().iter().filter(|u| u.is_final) {
            if let Some(line) = line_spans(u, u.source) {
                lines.insert(u.id.clone(), line);
            }
        }
        Self {
            lines,
            fingerprint: fingerprint(path),
            valid: true,
            dirty: false,
        }
    }

    pub fn apply(&mut self, line: &LogLine) {
        match line {
            LogLine::Upsert { utterance } => {
                if utterance.id.is_empty() || !utterance.is_final {
                    return;
                }
                if let Some(line) = line_spans(utterance, utterance.source) {
                    self.lines.insert(utterance.id.clone(), line);
                }
            }
            LogLine::Delete { ids } => {
                for id in ids {
                    self.lines.remove(id);
                }
            }
            LogLine::TrimEcho { .. } => {
                self.dirty = true;
            }
            LogLine::RenameSpeaker { .. }
            | LogLine::SourceLabel { .. }
            | LogLine::Speakers { .. }
            | LogLine::SpeakerNames { .. }
            | LogLine::Gap { .. }
            | LogLine::GapClosed { .. }
            | LogLine::LeaveOut { .. } => {}
        }
    }

    pub fn record_written(&mut self, path: &Path, lines: &[LogLine]) {
        if !self.valid {
            return;
        }
        for line in lines {
            self.apply(line);
        }
        match fingerprint(path) {
            Some(current) => self.fingerprint = Some(current),
            None => self.dirty = true,
        }
    }

    pub fn spans(&mut self, path: &Path) -> [Vec<(u64, u64)>; 2] {
        let current = fingerprint(path);
        if self.valid && !self.dirty && self.fingerprint == current {
            return self.collect();
        }
        match Self::load(path) {
            Ok(index) => {
                *self = index;
                self.collect()
            }
            Err(_) => [Vec::new(), Vec::new()],
        }
    }

    fn collect(&self) -> [Vec<(u64, u64)>; 2] {
        let mut heard = [Vec::new(), Vec::new()];
        for line in self.lines.values() {
            let index = match line.source {
                Source::Mic => 0,
                Source::System => 1,
            };
            heard[index].extend_from_slice(&line.spans);
        }
        for spans in &mut heard {
            spans.sort_unstable();
        }
        heard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Word, append_jsonl};

    fn word(text: &str, start: u64, end: u64) -> Word {
        Word {
            text: text.into(),
            start_ms: start,
            end_ms: end,
        }
    }

    fn line(id: &str, source: Source, start: u64, end: u64, final_: bool) -> LogLine {
        LogLine::Upsert {
            utterance: Utterance {
                id: id.into(),
                source,
                start_ms: start,
                end_ms: end,
                text: "x".into(),
                is_final: final_,
                words: vec![word("a", start, start + 200), word("b", end - 200, end)],
                ..Default::default()
            },
        }
    }

    fn reference(path: &Path) -> [Vec<(u64, u64)>; 2] {
        let (transcript, _) = Transcript::load_jsonl(path).unwrap_or_default();
        let mut heard: [Vec<(u64, u64)>; 2] = [Vec::new(), Vec::new()];
        for u in transcript.utterances().iter().filter(|u| u.is_final) {
            let spans = if u.words.is_empty() {
                vec![(u.start_ms, u.end_ms.max(u.start_ms))]
            } else {
                u.words
                    .iter()
                    .map(|w| (w.start_ms, w.end_ms.max(w.start_ms)))
                    .collect()
            };
            heard[match u.source {
                Source::Mic => 0,
                Source::System => 1,
            }]
            .extend(spans);
        }
        for spans in &mut heard {
            spans.sort_unstable();
        }
        heard
    }

    #[test]
    fn incremental_spans_match_a_full_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        append_jsonl(
            &path,
            &[
                line("m0", Source::Mic, 1_000, 1_500, true),
                line("s0", Source::System, 500, 900, true),
                LogLine::Gap {
                    gap: crate::transcript::Gap {
                        id: "gm".into(),
                        source: Source::Mic,
                        start_sample: 0,
                        end_sample: 16_000,
                        segments: Vec::new(),
                        reason: "sweep".into(),
                    },
                },
            ],
        )
        .unwrap();
        let mut index = HeardIndex::load(&path).unwrap();
        let mut lines = Vec::new();
        for step in 0..40u64 {
            let id = format!("id{}", step % 7);
            let source = if step % 3 == 0 {
                Source::System
            } else {
                Source::Mic
            };
            let entry = match step % 5 {
                0 => line(&id, source, step * 1_000, step * 1_000 + 400, true),
                1 => LogLine::Upsert {
                    utterance: Utterance {
                        id: id.clone(),
                        source,
                        start_ms: step * 1_000,
                        end_ms: step * 1_000 + 100,
                        text: "partial".into(),
                        is_final: false,
                        words: Vec::new(),
                        ..Default::default()
                    },
                },
                2 => LogLine::Delete {
                    ids: vec![id.clone()],
                },
                3 => LogLine::Delete {
                    ids: vec![format!("id{}", (step + 3) % 7)],
                },
                _ => LogLine::Upsert {
                    utterance: Utterance {
                        id: format!("empty{}", step % 2),
                        source,
                        start_ms: step * 1_000,
                        end_ms: step * 1_000 + 800,
                        text: "whole".into(),
                        is_final: true,
                        words: Vec::new(),
                        ..Default::default()
                    },
                },
            };
            append_jsonl(&path, std::slice::from_ref(&entry)).unwrap();
            index.record_written(&path, std::slice::from_ref(&entry));
            lines.push(entry);
        }
        assert_eq!(index.spans(&path), reference(&path));
        assert_eq!(lines.len(), 40);
    }

    #[test]
    fn external_edits_and_truncated_tails_fall_back_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let first = line("m0", Source::Mic, 1_000, 2_000, true);
        append_jsonl(&path, std::slice::from_ref(&first)).unwrap();
        let mut index = HeardIndex::load(&path).unwrap();
        assert_eq!(index.spans(&path), reference(&path));

        let second = line("s1", Source::System, 3_000, 4_000, true);
        append_jsonl(&path, std::slice::from_ref(&second)).unwrap();
        assert_eq!(index.spans(&path), reference(&path), "external append");
        assert_eq!(index.spans(&path), reference(&path));

        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write as _;
        file.write_all(b"{\"op\":\"upsert\",\"utterance\":{\"id\":\"torn\",\"source\":\"mic\",\"startMs\":5000,\"endMs\":6000,\"text\":\"cut").unwrap();
        drop(file);
        assert_eq!(index.spans(&path), reference(&path), "truncated tail");
        append_jsonl(&path, &[line("m2", Source::Mic, 7_000, 8_000, true)]).unwrap();
        assert_eq!(
            index.spans(&path),
            reference(&path),
            "recovery after torn tail"
        );
    }

    #[test]
    fn trim_echo_and_legacy_lines_reload_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let mic = LogLine::Upsert {
            utterance: Utterance {
                id: "m0".into(),
                source: Source::Mic,
                start_ms: 1_000,
                end_ms: 2_000,
                text: "hello there".into(),
                is_final: true,
                words: vec![word("hello", 1_000, 1_400), word("there", 1_600, 2_000)],
                ..Default::default()
            },
        };
        append_jsonl(&path, std::slice::from_ref(&mic)).unwrap();
        let mut index = HeardIndex::load(&path).unwrap();
        let echo = LogLine::TrimEcho {
            mic: "m0".into(),
            call: "missing".into(),
        };
        append_jsonl(&path, std::slice::from_ref(&echo)).unwrap();
        index.record_written(&path, std::slice::from_ref(&echo));
        assert_eq!(index.spans(&path), reference(&path));

        let legacy = r#"{"id":"legacy","source":"system","startMs":100,"endMs":900,"text":"hi","isFinal":true,"words":[{"text":"hi","startMs":100,"endMs":900}]}"#;
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write as _;
        file.write_all(b"\n").unwrap();
        file.write_all(legacy.as_bytes()).unwrap();
        file.write_all(b"\n").unwrap();
        drop(file);
        assert_eq!(index.spans(&path), reference(&path));
    }
}
