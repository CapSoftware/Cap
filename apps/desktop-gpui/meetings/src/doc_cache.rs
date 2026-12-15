use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::SystemTime;

use crate::dictionary::{Corrector, SpellQuery};
use crate::transcript::{LogLine, Transcript, Utterance, append_jsonl};

const MAX_DOCUMENTS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn disk_stamp(path: &Path) -> io::Result<Option<DiskStamp>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(DiskStamp {
            len: meta.len(),
            modified: meta.modified().ok(),
        })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn load_stable(path: &Path) -> io::Result<(Transcript, Option<DiskStamp>)> {
    let mut last = None;
    for _ in 0..4 {
        let before = disk_stamp(path)?;
        let (transcript, _) = Transcript::load_jsonl(path)?;
        let after = disk_stamp(path)?;
        if before == after {
            return Ok((transcript, after));
        }
        last = Some((transcript, after));
    }
    let (transcript, _) = Transcript::load_jsonl(path)?;
    let after = disk_stamp(path)?;
    Ok(last
        .filter(|(_, stamp)| *stamp == after)
        .unwrap_or((transcript, after)))
}

struct State {
    loaded: bool,
    stamp: Option<DiskStamp>,
    transcript: Arc<Transcript>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            loaded: false,
            stamp: None,
            transcript: Arc::new(Transcript::new()),
        }
    }
}

struct Entry {
    path: PathBuf,
    last_used: AtomicU64,
    state: Mutex<State>,
}

#[derive(Default)]
struct Registry {
    docs: HashMap<PathBuf, Arc<Entry>>,
    clock: u64,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

#[derive(Clone)]
pub struct CachedTranscript {
    entry: Arc<Entry>,
}

impl CachedTranscript {
    pub fn path(&self) -> &Path {
        &self.entry.path
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.entry
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn ensure_loaded(&self, state: &mut State) -> io::Result<()> {
        if state.loaded {
            let current = disk_stamp(&self.entry.path)?;
            if current == state.stamp {
                return Ok(());
            }
        }
        let (transcript, stamp) = load_stable(&self.entry.path)?;
        state.transcript = Arc::new(transcript);
        state.stamp = stamp;
        state.loaded = true;
        Ok(())
    }

    pub fn read<R>(&self, f: impl FnOnce(&Transcript) -> R) -> io::Result<R> {
        let mut state = self.lock();
        self.ensure_loaded(&mut state)?;
        Ok(f(&state.transcript))
    }

    pub fn snapshot(&self) -> io::Result<Arc<Transcript>> {
        let mut state = self.lock();
        self.ensure_loaded(&mut state)?;
        Ok(Arc::clone(&state.transcript))
    }

    pub fn append(&self, lines: &[LogLine]) -> io::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let mut state = self.lock();
        if state.loaded {
            self.ensure_loaded(&mut state)?;
        }
        append_jsonl(&self.entry.path, lines)?;
        if state.loaded {
            for line in lines {
                apply_line(&mut state, line.clone());
            }
        }
        restamp(&mut state, &self.entry.path);
        Ok(())
    }

    pub fn rewrite(
        &self,
        change: impl FnOnce(&Transcript) -> Vec<LogLine>,
    ) -> io::Result<Option<Arc<Transcript>>> {
        let mut state = self.lock();
        self.ensure_loaded(&mut state)?;
        let lines = change(&state.transcript);
        if lines.is_empty() {
            return Ok(None);
        }
        append_jsonl(&self.entry.path, &lines)?;
        for line in &lines {
            apply_line(&mut state, line.clone());
        }
        restamp(&mut state, &self.entry.path);
        Ok(Some(Arc::clone(&state.transcript)))
    }

    pub fn respell_pending(
        &self,
        corrector: &Corrector,
        finals_only: bool,
        pending: &[LogLine],
    ) -> io::Result<Vec<LogLine>> {
        let mut state = self.lock();
        self.ensure_loaded(&mut state)?;
        if pending.is_empty() {
            return Ok(collect_respell(&state.transcript, corrector, finals_only));
        }
        let mut scratch = (*state.transcript).clone();
        for line in pending {
            scratch.apply(line.clone());
        }
        Ok(collect_respell(&scratch, corrector, finals_only))
    }

    pub fn respell_and_persist(
        &self,
        corrector: &Corrector,
        finals_only: bool,
    ) -> io::Result<Option<Vec<LogLine>>> {
        let mut state = self.lock();
        self.ensure_loaded(&mut state)?;
        let lines = collect_respell(&state.transcript, corrector, finals_only);
        if lines.is_empty() {
            return Ok(None);
        }
        append_jsonl(&self.entry.path, &lines)?;
        for line in &lines {
            apply_line(&mut state, line.clone());
        }
        restamp(&mut state, &self.entry.path);
        Ok(Some(lines))
    }
}

pub fn open(path: &Path) -> CachedTranscript {
    let mut registry = registry().lock().unwrap_or_else(PoisonError::into_inner);
    registry.clock += 1;
    let tick = registry.clock;
    if let Some(entry) = registry.docs.get(path) {
        entry.last_used.store(tick, Ordering::Relaxed);
        return CachedTranscript {
            entry: Arc::clone(entry),
        };
    }
    if registry.docs.len() >= MAX_DOCUMENTS
        && let Some(oldest) = registry
            .docs
            .iter()
            .min_by_key(|(_, entry)| entry.last_used.load(Ordering::Relaxed))
            .map(|(path, _)| path.clone())
    {
        registry.docs.remove(&oldest);
    }
    let entry = Arc::new(Entry {
        path: path.to_path_buf(),
        last_used: AtomicU64::new(tick),
        state: Mutex::new(State::default()),
    });
    registry.docs.insert(path.to_path_buf(), Arc::clone(&entry));
    CachedTranscript { entry }
}

fn restamp(state: &mut State, path: &Path) {
    match disk_stamp(path) {
        Ok(stamp) => state.stamp = stamp,
        Err(_) => {
            state.loaded = false;
        }
    }
}

fn apply_line(state: &mut State, line: LogLine) {
    Arc::make_mut(&mut state.transcript).apply(line);
}

pub fn respell(corrector: &Corrector, line: &Utterance) -> Option<Utterance> {
    let mut words: Vec<String> = line.text.split(' ').map(str::to_string).collect();
    if corrector.apply_strings(&mut words) == 0 {
        return None;
    }
    let mut line = line.clone();
    line.text = words.join(" ");
    corrector.apply_timed(
        &mut line.words,
        |w| w.text.as_str(),
        |_, text, start_ms, end_ms| crate::transcript::Word {
            text,
            start_ms,
            end_ms,
        },
        |w| (w.start_ms, w.end_ms),
    );
    Some(line)
}

fn collect_respell(
    transcript: &Transcript,
    corrector: &Corrector,
    finals_only: bool,
) -> Vec<LogLine> {
    if corrector.is_empty() {
        return Vec::new();
    }
    let query = SpellQuery::new(corrector);
    if query.is_empty() {
        return Vec::new();
    }
    transcript
        .utterances()
        .iter()
        .filter(|utterance| !finals_only || utterance.is_final)
        .filter(|utterance| query.may_match_text(&utterance.text))
        .filter_map(|utterance| respell(corrector, utterance))
        .map(|utterance| LogLine::Upsert { utterance })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::Entry;
    use crate::transcript::{Gap, Source, Voice, Word};
    use cap_diarize::{SpeakerId, SpeakerNames};
    use std::io::Write as _;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 16
        }

        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[(self.next() as usize) % items.len()]
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    const WORDS: &[&str] = &[
        "Kap", "kap", "cap", "Cap", "cap's", "Zefir", "zefir", "Zephyr", "blue", "Blue", "arbor",
        "Arbor", "Harbor", "Ac", "ac", "e", "foo-bar", "Foo-Bar", "hello", "world.", "Hello,",
        "north", "North", "star", "Star", "I'm", "i'm", "Ben", "ben", "the", "and", "we",
    ];

    fn random_text(rng: &mut Rng) -> String {
        let count = 1 + rng.below(7) as usize;
        let mut words = Vec::with_capacity(count);
        for _ in 0..count {
            words.push(*rng.pick(WORDS));
        }
        words.join(" ")
    }

    fn timed_words(text: &str, start_ms: u64) -> Vec<Word> {
        text.split(' ')
            .enumerate()
            .map(|(index, word)| {
                let at = start_ms + index as u64 * 100;
                Word {
                    text: word.to_string(),
                    start_ms: at,
                    end_ms: at + 90,
                }
            })
            .collect()
    }

    fn random_utterance(rng: &mut Rng, id: u64) -> Utterance {
        let text = random_text(rng);
        let source = if rng.below(2) == 0 {
            Source::Mic
        } else {
            Source::System
        };
        let start_ms = rng.below(40) * 1_000;
        let speaker_id = (rng.below(4) == 0).then(|| rng.below(4) as u32);
        let speaker = (rng.below(5) == 0).then(|| format!("Name{}", rng.below(2)));
        let words = (rng.below(3) != 0)
            .then(|| timed_words(&text, start_ms))
            .unwrap_or_default();
        let end_ms = words
            .last()
            .map_or(start_ms + 500, |word| word.end_ms)
            .max(start_ms);
        Utterance {
            id: format!("u{id}"),
            source,
            speaker,
            speaker_id,
            start_ms,
            end_ms,
            text,
            is_final: rng.below(5) != 0,
            words,
        }
    }

    fn random_line(rng: &mut Rng, next_id: &mut u64, existing: &[String]) -> LogLine {
        match rng.below(10) {
            0 | 1 | 2 | 3 | 4 | 5 => {
                let utterance = random_utterance(rng, *next_id);
                *next_id += 1;
                LogLine::Upsert { utterance }
            }
            6 if !existing.is_empty() => {
                let mut ids = Vec::new();
                for _ in 0..=rng.below(2) {
                    if let Some(id) = existing.get(rng.below(existing.len() as u64) as usize) {
                        ids.push(id.clone());
                    }
                }
                LogLine::Delete { ids }
            }
            7 => LogLine::RenameSpeaker {
                from: format!("Name{}", rng.below(2)),
                to: format!("Name{}", rng.below(2)),
            },
            8 => LogLine::SourceLabel {
                source: if rng.below(2) == 0 {
                    Source::Mic
                } else {
                    Source::System
                },
                label: (rng.below(3) != 0).then(|| format!("Track{}", rng.below(2))),
            },
            _ => LogLine::LeaveOut {
                voice: if rng.below(2) == 0 {
                    Voice::Source(Source::Mic)
                } else {
                    Voice::Named(format!("Name{}", rng.below(2)))
                },
                out: rng.below(2) == 0,
                forget: rng.below(3) == 0,
            },
        }
    }

    fn corrector(rng: &mut Rng) -> Corrector {
        let mut entries = vec![
            Entry::new("Cap").with_sounds_like(&["Kap", "kap"]),
            Entry::new("Zephyr").with_sounds_like(&["Zefir", "zefir"]),
            Entry::new("Blue Harbor").with_sounds_like(&["blue arbor", "Blue Arbor"]),
            Entry::new("Ace").with_sounds_like(&["Ac e", "ac"]),
            Entry::new("North Star").with_sounds_like(&["north star"]),
            Entry::new("Foo-Bar").with_sounds_like(&["foo-bar"]),
            Entry::new("Hello").with_sounds_like(&["hello"]),
        ];
        if rng.below(2) == 0 {
            entries.truncate(1 + rng.below(entries.len() as u64) as usize);
        }
        Corrector::new(&entries)
    }

    fn ids_of(transcript: &Transcript) -> Vec<String> {
        transcript
            .utterances()
            .iter()
            .map(|utterance| utterance.id.clone())
            .collect()
    }

    fn assert_matches_disk(cache: &CachedTranscript) {
        let cached = cache.snapshot().unwrap();
        let (loaded, _) = Transcript::load_jsonl(cache.path()).unwrap();
        assert_eq!(*cached, loaded);
    }

    fn reference_respell(
        transcript: &Transcript,
        corrector: &Corrector,
        finals_only: bool,
    ) -> Transcript {
        let mut expected = transcript.clone();
        let lines: Vec<LogLine> = transcript
            .utterances()
            .iter()
            .filter(|utterance| !finals_only || utterance.is_final)
            .filter_map(|utterance| respell(corrector, utterance))
            .map(|utterance| LogLine::Upsert { utterance })
            .collect();
        for line in lines {
            expected.apply(line);
        }
        expected
    }

    #[test]
    fn incremental_edits_match_full_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let mut rng = Rng(0x5eed);
        let mut next_id = 0u64;
        let mut initial = Vec::new();
        let mut ids = Vec::new();
        for _ in 0..80 {
            let line = random_line(&mut rng, &mut next_id, &ids);
            if let LogLine::Upsert { utterance } = &line {
                ids.push(utterance.id.clone());
            }
            initial.push(line);
        }
        initial.push(LogLine::SpeakerNames {
            names: SpeakerNames::new(None),
        });
        append_jsonl(&path, &initial).unwrap();
        let cache = open(&path);
        assert_matches_disk(&cache);

        for step in 0..300 {
            let before = cache.snapshot().unwrap();
            let existing = ids_of(&before);
            match rng.below(10) {
                0..=5 => {
                    let lines: Vec<LogLine> = (0..1 + rng.below(3))
                        .map(|_| random_line(&mut rng, &mut next_id, &existing))
                        .collect();
                    let mut expected = (*before).clone();
                    for line in &lines {
                        expected.apply(line.clone());
                    }
                    cache.append(&lines).unwrap();
                    assert_eq!(*cache.snapshot().unwrap(), expected);
                    assert_matches_disk(&cache);
                }
                6 | 7 => {
                    let mut corrector = corrector(&mut rng);
                    if rng.below(2) == 0 {
                        corrector = Corrector::new(&[Entry::new("Cap").with_sounds_like(&["Kap"])]);
                    }
                    let finals_only = rng.below(4) != 0;
                    if rng.below(2) == 0 {
                        let expected = reference_respell(&before, &corrector, finals_only);
                        let outcome = cache.respell_and_persist(&corrector, finals_only).unwrap();
                        if outcome.is_none() {
                            let lines =
                                cache.respell_pending(&corrector, finals_only, &[]).unwrap();
                            assert!(lines.is_empty(), "step {step}");
                        }
                        assert_eq!(*cache.snapshot().unwrap(), expected, "step {step}");
                    } else {
                        let lines = cache.respell_pending(&corrector, finals_only, &[]).unwrap();
                        let mut expected = (*before).clone();
                        for line in &lines {
                            expected.apply(line.clone());
                        }
                        cache.append(&lines).unwrap();
                        assert_eq!(*cache.snapshot().unwrap(), expected, "step {step}");
                    }
                    assert_matches_disk(&cache);
                }
                8 => {
                    let names = if rng.below(2) == 0 {
                        let mut names = SpeakerNames::new(None);
                        names.rename(SpeakerId(rng.below(4) as u32), "Dana");
                        names
                    } else {
                        SpeakerNames::new(None)
                    };
                    let line = if rng.below(2) == 0 {
                        LogLine::SpeakerNames { names }
                    } else {
                        LogLine::Speakers {
                            assign: existing
                                .iter()
                                .take(5)
                                .map(|id| (id.clone(), rng.below(4) as u32))
                                .collect(),
                        }
                    };
                    let mut expected = (*before).clone();
                    expected.apply(line.clone());
                    let lines = vec![line];
                    cache.rewrite(|_| lines.clone()).unwrap();
                    assert_eq!(*cache.snapshot().unwrap(), expected, "step {step}");
                    assert_matches_disk(&cache);
                }
                _ => {
                    if rng.below(2) == 0 {
                        let extra: Vec<LogLine> = (0..1 + rng.below(3))
                            .map(|_| {
                                let utterance = random_utterance(&mut rng, next_id);
                                next_id += 1;
                                LogLine::Upsert { utterance }
                            })
                            .collect();
                        append_jsonl(&path, &extra).unwrap();
                    } else {
                        let (loaded, _) = Transcript::load_jsonl(&path).unwrap();
                        let mut lines = loaded.to_log_lines();
                        lines.truncate(rng.below(lines.len() as u64 + 1) as usize);
                        let mut bytes = Vec::new();
                        for line in &lines {
                            bytes
                                .extend_from_slice(serde_json::to_string(line).unwrap().as_bytes());
                            bytes.push(b'\n');
                        }
                        if rng.below(3) == 0 {
                            bytes.extend_from_slice(b"{\"op\":\"upsert\",\"utter");
                        }
                        fs::write(&path, bytes).unwrap();
                    }
                    assert_matches_disk(&cache);
                }
            }
        }
    }

    #[test]
    fn respell_writes_only_candidates_in_one_append_and_replays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let mut lines = Vec::new();
        for index in 0..120u64 {
            let text = if index % 6 == 0 {
                format!("We chose Kap for project {index}.")
            } else {
                format!("Regular line {index} without the name.")
            };
            lines.push(LogLine::Upsert {
                utterance: Utterance {
                    id: format!("u{index}"),
                    source: Source::Mic,
                    speaker_id: Some(1),
                    start_ms: index * 1_000,
                    end_ms: index * 1_000 + 800,
                    text: text.clone(),
                    is_final: true,
                    words: timed_words(&text, index * 1_000),
                    ..Utterance::default()
                },
            });
        }
        append_jsonl(&path, &lines).unwrap();
        let before = fs::read(&path).unwrap();
        let cache = open(&path);
        let corrector = Corrector::new(&[Entry::new("Cap").with_sounds_like(&["Kap"])]);
        let changed = cache
            .respell_and_persist(&corrector, true)
            .unwrap()
            .unwrap();
        assert_eq!(changed.len(), 20);
        let after = fs::read(&path).unwrap();
        assert!(after.starts_with(&before));
        let appended = String::from_utf8(after[before.len()..].to_vec()).unwrap();
        assert_eq!(appended.lines().count(), 20);
        assert_matches_disk(&cache);
        let (loaded, _) = Transcript::load_jsonl(&path).unwrap();
        assert!(
            loaded
                .utterances()
                .iter()
                .filter(|utterance| utterance.text.contains("Kap"))
                .count()
                == 0
        );
        assert!(
            cache
                .respell_and_persist(&corrector, true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn torn_tail_is_skipped_and_healed_by_the_next_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let first = Utterance {
            id: "u1".into(),
            source: Source::Mic,
            start_ms: 0,
            end_ms: 400,
            text: "First line".into(),
            is_final: true,
            ..Utterance::default()
        };
        let line = serde_json::to_string(&LogLine::Upsert {
            utterance: first.clone(),
        })
        .unwrap();
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(line.as_bytes()).unwrap();
        file.write_all(b"\n{\"op\":\"upsert\",\"utterance\":{\"id\":\"torn")
            .unwrap();
        file.sync_all().unwrap();
        drop(file);
        let cache = open(&path);
        let snapshot = cache.snapshot().unwrap();
        let (loaded, report) = Transcript::load_jsonl(&path).unwrap();
        assert_eq!(*snapshot, loaded);
        assert_eq!(report.skipped, 1);
        let second = Utterance {
            id: "u2".into(),
            source: Source::System,
            start_ms: 1_000,
            end_ms: 1_400,
            text: "Second line".into(),
            is_final: true,
            ..Utterance::default()
        };
        cache
            .append(&[LogLine::Upsert { utterance: second }])
            .unwrap();
        assert_matches_disk(&cache);
        let (loaded, _) = Transcript::load_jsonl(&path).unwrap();
        assert!(loaded.get("u1").is_some());
        assert!(loaded.get("u2").is_some());
        assert!(loaded.get("torn").is_none());
    }

    #[test]
    fn external_changes_invalidate_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let line = |id: &str, text: &str| LogLine::Upsert {
            utterance: Utterance {
                id: id.into(),
                source: Source::Mic,
                text: text.into(),
                is_final: true,
                end_ms: 100,
                ..Utterance::default()
            },
        };
        append_jsonl(&path, &[line("u1", "One")]).unwrap();
        let cache = open(&path);
        assert_eq!(cache.snapshot().unwrap().len(), 1);
        append_jsonl(&path, &[line("u2", "Two")]).unwrap();
        assert_eq!(cache.snapshot().unwrap().len(), 2);
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&line("u3", "Three")).unwrap(),
                serde_json::to_string(&line("u4", "Four")).unwrap()
            ),
        )
        .unwrap();
        let snapshot = cache.snapshot().unwrap();
        let (loaded, _) = Transcript::load_jsonl(&path).unwrap();
        assert_eq!(*snapshot, loaded);
        assert!(snapshot.get("u3").is_some() && snapshot.get("u2").is_none());
        cache.append(&[line("u5", "Five")]).unwrap();
        assert_matches_disk(&cache);
        fs::remove_file(&path).unwrap();
        assert!(cache.snapshot().unwrap().is_empty());
        cache.append(&[line("u6", "Six")]).unwrap();
        assert_matches_disk(&cache);
        assert!(cache.snapshot().unwrap().get("u6").is_some());
    }

    #[test]
    fn respell_pending_uses_unsaved_lines_without_mutating_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let cache = open(&path);
        let original = Utterance {
            id: "u1".into(),
            source: Source::Mic,
            text: "Kap is here".into(),
            is_final: true,
            end_ms: 500,
            ..Utterance::default()
        };
        append_jsonl(
            &path,
            &[LogLine::Upsert {
                utterance: original,
            }],
        )
        .unwrap();
        let pending = vec![LogLine::Upsert {
            utterance: Utterance {
                id: "u1".into(),
                source: Source::Mic,
                text: "Kap is here with more".into(),
                is_final: true,
                end_ms: 900,
                ..Utterance::default()
            },
        }];
        let corrector = Corrector::new(&[Entry::new("Cap").with_sounds_like(&["Kap"])]);
        let lines = cache.respell_pending(&corrector, true, &pending).unwrap();
        assert_eq!(lines.len(), 1);
        match &lines[0] {
            LogLine::Upsert { utterance } => {
                assert_eq!(utterance.text, "Cap is here with more");
            }
            other => panic!("unexpected {other:?}"),
        }
        let snapshot = cache.snapshot().unwrap();
        assert_eq!(snapshot.get("u1").unwrap().text, "Kap is here");
        assert_matches_disk(&cache);
    }

    #[test]
    fn gaps_and_index_lifecycle_match_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let cache = open(&path);
        let gap = Gap {
            id: "g1".into(),
            source: Source::Mic,
            start_sample: 16,
            end_sample: 64,
            segments: vec![(16, 48)],
            reason: "busy".into(),
        };
        cache
            .rewrite(|_| {
                vec![
                    LogLine::Gap { gap: gap.clone() },
                    LogLine::Upsert {
                        utterance: Utterance {
                            id: "u1".into(),
                            source: Source::Mic,
                            start_ms: 0,
                            end_ms: 100,
                            text: "Kap".into(),
                            is_final: true,
                            ..Utterance::default()
                        },
                    },
                ]
            })
            .unwrap();
        assert_matches_disk(&cache);
        let corrector = Corrector::new(&[Entry::new("Cap").with_sounds_like(&["Kap"])]);
        cache.respell_and_persist(&corrector, true).unwrap();
        assert_matches_disk(&cache);
        cache
            .rewrite(|_| {
                vec![
                    LogLine::Delete {
                        ids: vec!["u1".into()],
                    },
                    LogLine::GapClosed {
                        ids: vec!["g1".into()],
                    },
                ]
            })
            .unwrap();
        assert_matches_disk(&cache);
        let snapshot = cache.snapshot().unwrap();
        assert!(snapshot.get("u1").is_none());
        assert!(snapshot.gaps().is_empty());
    }

    #[test]
    #[ignore = "release benchmark over a 10k utterance, ~30 MB transcript"]
    fn benchmark_ten_thousand_utterance_edits() {
        const COUNT: usize = 10_000;
        const WORDS: usize = 48;
        const BANK: &[&str] = &[
            "the",
            "meeting",
            "notes",
            "and",
            "we",
            "will",
            "review",
            "launch",
            "plan",
            "today",
            "with",
            "team",
            "share",
            "updates",
            "about",
            "project",
            "timeline",
            "budget",
            "design",
            "research",
            "customer",
            "feedback",
            "next",
            "steps",
            "action",
            "items",
            "before",
            "finish",
            "this",
            "call",
            "please",
            "check",
            "draft",
            "document",
            "for",
            "any",
            "questions",
            "or",
            "comments",
            "thanks",
            "everyone",
            "joining",
            "quick",
            "sync",
            "on",
            "current",
            "status",
            "work",
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bench.jsonl");
        let mut lines = Vec::with_capacity(COUNT + 1);
        let mut names = SpeakerNames::new(None);
        names.rename(SpeakerId(2), "Person Two");
        lines.push(LogLine::SpeakerNames { names });
        for index in 0..COUNT {
            let mut words_text = Vec::with_capacity(WORDS);
            for position in 0..WORDS {
                words_text.push(if index % 100 < 5 && position == 12 {
                    format!("Xkap{}", index % 100)
                } else {
                    BANK[(index * 7 + position * 13 + index / 3) % BANK.len()].to_string()
                });
            }
            let text = words_text.join(" ");
            let start_ms = index as u64 * 6_000;
            let words: Vec<Word> = words_text
                .iter()
                .enumerate()
                .map(|(position, word)| {
                    let at = start_ms + position as u64 * 100;
                    Word {
                        text: word.clone(),
                        start_ms: at,
                        end_ms: at + 90,
                    }
                })
                .collect();
            let end_ms = words.last().map_or(start_ms, |word| word.end_ms);
            lines.push(LogLine::Upsert {
                utterance: Utterance {
                    id: format!("u{index}"),
                    source: if index % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    },
                    speaker_id: Some(if index % 2 == 0 {
                        1
                    } else {
                        2 + (index as u32 % 3)
                    }),
                    start_ms,
                    end_ms,
                    text,
                    is_final: true,
                    words,
                    ..Utterance::default()
                },
            });
        }
        append_jsonl(&path, &lines).unwrap();
        let bytes = fs::metadata(&path).unwrap().len();
        let cache = open(&path);
        let started = std::time::Instant::now();
        cache.snapshot().unwrap();
        let open_ms = started.elapsed().as_secs_f64() * 1_000.0;
        let mut spell = Vec::new();
        for index in 0..5u64 {
            let wrong = format!("Xkap{index}");
            let right = format!("Cap{index}");
            let corrector =
                Corrector::new(&[Entry::new(&right).with_sounds_like(&[wrong.as_str()])]);
            let before = fs::metadata(&path).unwrap().len();
            let started = std::time::Instant::now();
            let changed = cache
                .respell_and_persist(&corrector, true)
                .unwrap()
                .map_or(0, |lines| lines.len());
            let elapsed = started.elapsed().as_secs_f64() * 1_000.0;
            let written = fs::metadata(&path).unwrap().len() - before;
            spell.push((changed, elapsed, written));
        }
        let mut rename = Vec::new();
        for (id, name) in [(2u32, "Dana"), (3, "Alex"), (4, "Sam")] {
            let before = fs::metadata(&path).unwrap().len();
            let started = std::time::Instant::now();
            let name = name.to_string();
            cache
                .rewrite(move |transcript| {
                    let before = transcript.names().cloned().unwrap_or_default();
                    let mut after = before.clone();
                    after.rename(SpeakerId(id), &name);
                    (after != before)
                        .then_some(LogLine::SpeakerNames { names: after })
                        .into_iter()
                        .collect()
                })
                .unwrap();
            let count = cache.read(|transcript| transcript.speaker_count()).unwrap();
            let elapsed = started.elapsed().as_secs_f64() * 1_000.0;
            let written = fs::metadata(&path).unwrap().len() - before;
            rename.push((count, elapsed, written));
        }
        eprintln!("bench bytes={bytes} open_ms={open_ms:.2} spell={spell:?} rename={rename:?}");
    }

    #[test]
    fn concurrent_appends_keep_cache_and_log_consistent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let cache = open(&path);
        let mut handles = Vec::new();
        for worker in 0..4u64 {
            let cache = cache.clone();
            handles.push(std::thread::spawn(move || {
                for index in 0..25u64 {
                    let id = format!("w{worker}-{index}");
                    cache
                        .append(&[LogLine::Upsert {
                            utterance: Utterance {
                                id: id.clone(),
                                source: Source::Mic,
                                start_ms: worker * 1_000_000 + index * 100,
                                end_ms: worker * 1_000_000 + index * 100 + 50,
                                text: format!("word {index} Kap"),
                                is_final: true,
                                ..Utterance::default()
                            },
                        }])
                        .unwrap();
                    let _ = cache.snapshot().unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_matches_disk(&cache);
        assert_eq!(cache.snapshot().unwrap().len(), 100);
    }
}
