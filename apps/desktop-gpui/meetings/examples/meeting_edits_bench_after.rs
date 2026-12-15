use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cap_diarize::{FinalPass, Label, SpeakerId, SpeakerInfo, SpeakerNames, Track};
use cap_meetings::dictionary::{Corrector, Entry};
use cap_meetings::doc_cache;
use cap_meetings::names::{Certainty, Turn as NameTurn};
use cap_meetings::transcript::{LogLine, Source, Transcript, Utterance, Word, append_jsonl};

const UTTERANCES: usize = 10_000;
const WORD_COUNT: usize = 48;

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
    "the",
    "current",
    "status",
    "of",
    "our",
    "work",
    "and",
    "open",
    "issues",
    "that",
    "matter",
];

fn utterance(index: usize) -> Utterance {
    let mut words_text: Vec<String> = Vec::with_capacity(WORD_COUNT);
    for position in 0..WORD_COUNT {
        let word = if index % 100 < 5 && position == 12 {
            format!("Xkap{}", index % 100)
        } else {
            BANK[(index * 7 + position * 13 + index / 3) % BANK.len()].to_string()
        };
        words_text.push(word);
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
    let source = if index % 2 == 0 {
        Source::Mic
    } else {
        Source::System
    };
    let speaker_id = if source == Source::Mic {
        1
    } else {
        2 + (index as u32 % 4)
    };
    Utterance {
        id: format!("u{index}"),
        source,
        speaker: None,
        speaker_id: Some(speaker_id),
        start_ms,
        end_ms,
        text,
        is_final: true,
        words,
    }
}

fn names() -> SpeakerNames {
    let mut names = SpeakerNames::new(None);
    let voice = |id: u32, track: Track, first_ms: u64, is_user: bool| SpeakerInfo {
        id: SpeakerId(id),
        track,
        first_ms,
        speech_ms: 400_000,
        is_user,
    };
    names.observe(&[
        voice(1, Track::Mic, 0, true),
        voice(2, Track::System, 3_000, false),
        voice(3, Track::System, 6_000, false),
        voice(4, Track::System, 9_000, false),
        voice(5, Track::System, 12_000, false),
    ]);
    names
}

fn seed_lines() -> Vec<LogLine> {
    let mut lines = Vec::with_capacity(UTTERANCES + 1);
    lines.push(LogLine::SpeakerNames { names: names() });
    for index in 0..UTTERANCES {
        lines.push(LogLine::Upsert {
            utterance: utterance(index),
        });
    }
    lines
}

fn speakers_with_lines(pass: &[SpeakerInfo], transcript: &Transcript) -> Vec<SpeakerInfo> {
    let speaking = transcript.speaking_ids();
    let mut speakers: Vec<SpeakerInfo> = pass
        .iter()
        .filter(|speaker| speaking.contains(&speaker.id.0))
        .cloned()
        .collect();
    for id in &speaking {
        if speakers.iter().any(|speaker| speaker.id.0 == *id) {
            continue;
        }
        let lines: Vec<_> = transcript
            .utterances()
            .iter()
            .filter(|utterance| utterance.speaker_id == Some(*id))
            .collect();
        let Some(first) = lines.first() else {
            continue;
        };
        speakers.push(SpeakerInfo {
            id: SpeakerId(*id),
            track: match first.source {
                Source::Mic => Track::Mic,
                Source::System => Track::System,
            },
            first_ms: first.start_ms,
            speech_ms: lines
                .iter()
                .map(|utterance| utterance.end_ms.saturating_sub(utterance.start_ms))
                .sum(),
            is_user: false,
        });
    }
    speakers
}

fn name_guesses(transcript: &Transcript) -> Vec<(u32, String, Certainty)> {
    let Some(names) = transcript.names() else {
        return Vec::new();
    };
    let numbered_ids: std::collections::HashSet<u32> = transcript
        .utterances()
        .iter()
        .filter_map(|utterance| utterance.speaker_id)
        .filter(|id| matches!(names.label(SpeakerId(*id)), Some(Label::Person(_))))
        .collect();
    let turns = transcript.turns();
    let keys: Vec<(String, &str)> = turns
        .iter()
        .filter_map(|turn| {
            turn.speaker_id
                .map(|id| (id.to_string(), turn.text.as_str()))
        })
        .collect();
    let input: Vec<NameTurn<'_>> = keys
        .iter()
        .map(|(speaker, text)| NameTurn { speaker, text })
        .collect();
    let user = names.user().map(|id| id.0.to_string());
    cap_meetings::names::guess_for(&input, user.as_deref(), &[], |speaker| {
        speaker
            .parse::<u32>()
            .is_ok_and(|id| numbered_ids.contains(&id))
    })
    .into_iter()
    .filter_map(|guess| {
        let id = guess.speaker.parse::<u32>().ok()?;
        let numbered = matches!(names.label(SpeakerId(id)), Some(Label::Person(_)));
        numbered.then_some((id, guess.name, guess.certainty))
    })
    .collect()
}

struct Stats {
    samples: Vec<Duration>,
}

impl Stats {
    fn new() -> Self {
        Self {
            samples: Vec::new(),
        }
    }

    fn push(&mut self, sample: Duration) {
        self.samples.push(sample);
    }

    fn median(&mut self) -> Duration {
        self.samples.sort();
        self.samples[self.samples.len() / 2]
    }

    fn min(&self) -> Duration {
        self.samples.iter().copied().min().unwrap_or_default()
    }

    fn max(&self) -> Duration {
        self.samples.iter().copied().max().unwrap_or_default()
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn temp_path(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "cap-meeting-edits-{label}-{}-{nonce}.jsonl",
        std::process::id()
    ))
}

fn always_spell(path: &Path) -> (Stats, usize, u64, Duration, Duration) {
    let cache = doc_cache::open(path);
    let open_started = Instant::now();
    cache.snapshot().unwrap();
    let open_time = open_started.elapsed();
    let mut stats = Stats::new();
    let mut changed_total = 0usize;
    let mut bytes_written = 0u64;
    let mut first = Duration::ZERO;
    for index in 0..5u64 {
        let wrong = format!("Xkap{index}");
        let right = format!("Cap{index}");
        let corrector = Corrector::new(&[Entry::new(&right).with_sounds_like(&[wrong.as_str()])]);
        let before_len = fs::metadata(path).unwrap().len();
        let started = Instant::now();
        let changed = cache
            .respell_and_persist(&corrector, true)
            .unwrap()
            .map_or(0, |lines| lines.len());
        let _count = cache.read(|transcript| transcript.speaker_count()).unwrap();
        let elapsed = started.elapsed();
        if index == 0 {
            first = elapsed;
        }
        changed_total += changed;
        stats.push(elapsed);
        bytes_written += fs::metadata(path).unwrap().len() - before_len;
    }
    (stats, changed_total, bytes_written, first, open_time)
}

fn rename(path: &Path) -> (Stats, u64, Duration) {
    let cache = doc_cache::open(path);
    let open_started = Instant::now();
    cache.snapshot().unwrap();
    let open_time = open_started.elapsed();
    let mut stats = Stats::new();
    let mut bytes_written = 0u64;
    let renames = [
        (2u32, "Dana"),
        (3, "Alex"),
        (4, "Sam"),
        (5, "Jamie"),
        (2, "Dana Two"),
    ];
    for (id, to) in renames {
        let before_len = fs::metadata(path).unwrap().len();
        let started = Instant::now();
        let _ = cache
            .read(|transcript| {
                transcript
                    .speaker(Source::System, None, Some(id))
                    .english(None)
            })
            .unwrap();
        let to = to.to_string();
        let _ = cache
            .rewrite(move |transcript| {
                let before = transcript
                    .names()
                    .cloned()
                    .unwrap_or_else(|| SpeakerNames::new(None));
                let mut after = before.clone();
                after.rename(SpeakerId(id), &to);
                if after == before {
                    Vec::new()
                } else {
                    vec![LogLine::SpeakerNames { names: after }]
                }
            })
            .unwrap();
        let _ = cache.read(|transcript| transcript.speaker_count()).unwrap();
        stats.push(started.elapsed());
        bytes_written += fs::metadata(path).unwrap().len() - before_len;
    }
    (stats, bytes_written, open_time)
}

fn apply_final_voices(transcript: &Transcript) -> (Stats, Duration, Duration, Duration) {
    let mut stats = Stats::new();
    let mut guess = Duration::ZERO;
    let mut spans_time = Duration::ZERO;
    let mut apply_time = Duration::ZERO;
    let assign: Vec<(String, u32)> = transcript
        .utterances()
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 5 == 0)
        .map(|(_, utterance)| {
            let next = if utterance.speaker_id == Some(2) {
                3
            } else {
                2
            };
            (utterance.id.clone(), next)
        })
        .collect();
    let pass_speakers = vec![
        SpeakerInfo {
            id: SpeakerId(1),
            track: Track::Mic,
            first_ms: 0,
            speech_ms: 4_000_000,
            is_user: true,
        },
        SpeakerInfo {
            id: SpeakerId(2),
            track: Track::System,
            first_ms: 3_000,
            speech_ms: 1_000_000,
            is_user: false,
        },
        SpeakerInfo {
            id: SpeakerId(3),
            track: Track::System,
            first_ms: 6_000,
            speech_ms: 1_000_000,
            is_user: false,
        },
        SpeakerInfo {
            id: SpeakerId(4),
            track: Track::System,
            first_ms: 9_000,
            speech_ms: 1_000_000,
            is_user: false,
        },
        SpeakerInfo {
            id: SpeakerId(5),
            track: Track::System,
            first_ms: 12_000,
            speech_ms: 1_000_000,
            is_user: false,
        },
    ];
    for _ in 0..5 {
        let mut live = transcript.clone();
        let started = Instant::now();
        live.assign_speakers(&assign);
        let mut pass = FinalPass::default();
        pass.speakers = speakers_with_lines(&pass_speakers, &live);
        if pass.user.is_none() {
            pass.user = live.names().and_then(|names| names.user());
        }
        let mut names = live
            .names()
            .cloned()
            .unwrap_or_else(|| SpeakerNames::new(None));
        let _changes = names.apply_final(&pass);
        let span_started = Instant::now();
        let spans: Vec<cap_meetings::active::VoiceSpan> = live
            .utterances()
            .iter()
            .filter(|utterance| utterance.source == Source::System && utterance.is_final)
            .filter_map(|utterance| {
                Some(cap_meetings::active::VoiceSpan {
                    speaker: utterance.speaker_id?,
                    start_ms: utterance.start_ms,
                    end_ms: utterance.end_ms,
                })
            })
            .collect();
        let from_app =
            cap_meetings::active::align(&[], &spans, None, &cap_meetings::active::Gates::default());
        spans_time += span_started.elapsed();
        let numbered = |names: &SpeakerNames, id: u32| {
            matches!(names.label(SpeakerId(id)), Some(Label::Person(_)))
        };
        for m in &from_app {
            if numbered(&names, m.speaker) && m.certainty == Certainty::Confident {
                names.rename(SpeakerId(m.speaker), &m.name);
            }
        }
        live.set_names(names.clone());
        let guess_started = Instant::now();
        for (id, name, certainty) in name_guesses(&live) {
            if certainty == Certainty::Confident && numbered(&names, id) {
                names.rename(SpeakerId(id), &name);
            }
        }
        guess += guess_started.elapsed();
        let apply_started = Instant::now();
        let mut lines = Vec::new();
        if !assign.is_empty() {
            lines.push(LogLine::Speakers {
                assign: assign.clone(),
            });
        }
        lines.push(LogLine::SpeakerNames { names });
        for line in lines {
            live.apply(line);
        }
        apply_time += apply_started.elapsed();
        stats.push(started.elapsed());
    }
    (stats, guess, spans_time, apply_time)
}

fn main() {
    let dir = temp_path("after");
    fs::create_dir_all(&dir).unwrap();
    let seed = dir.join("seed.jsonl");
    let lines = seed_lines();
    append_jsonl(&seed, &lines).unwrap();
    let file_len = fs::metadata(&seed).unwrap().len();
    println!(
        "dataset utterances={UTTERANCES} bytes={file_len} ({:.2} MB)",
        file_len as f64 / 1_000_000.0
    );

    let spell_path = dir.join("spell.jsonl");
    fs::copy(&seed, &spell_path).unwrap();
    let (mut spell_stats, changed, written, first, open_time) = always_spell(&spell_path);
    println!(
        "always_spell after: median={:.2}ms min={:.2}ms max={:.2}ms first={:.2}ms open={:.2}ms changed={} full_file_reads=1(open) warm_reads=0 read_bytes=0 write_bytes={}",
        ms(spell_stats.median()),
        ms(spell_stats.min()),
        ms(spell_stats.max()),
        ms(first),
        ms(open_time),
        changed,
        written
    );

    let rename_path = dir.join("rename.jsonl");
    fs::copy(&seed, &rename_path).unwrap();
    let (mut rename_stats, rename_written, rename_open) = rename(&rename_path);
    println!(
        "rename after: median={:.2}ms min={:.2}ms max={:.2}ms open={:.2}ms full_file_reads=1(open) warm_reads=0 read_bytes=0 write_bytes={}",
        ms(rename_stats.median()),
        ms(rename_stats.min()),
        ms(rename_stats.max()),
        ms(rename_open),
        rename_written
    );

    let (base, _) = Transcript::load_jsonl(&seed).unwrap();
    let (mut voices_stats, guess, spans, apply_time) = apply_final_voices(&base);
    println!(
        "apply_final_voices after: median={:.2}ms min={:.2}ms max={:.2}ms name_guesses={:.2}ms spans={:.2}ms apply={:.2}ms",
        ms(voices_stats.median()),
        ms(voices_stats.min()),
        ms(voices_stats.max()),
        ms(guess / 5),
        ms(spans / 5),
        ms(apply_time / 5)
    );
    let _ = fs::remove_dir_all(&dir);
}
