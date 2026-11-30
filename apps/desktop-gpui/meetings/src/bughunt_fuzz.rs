//! File fuzzing at the note's own files: transcript.jsonl (damaged lines and
//! odd but valid values through every view the app draws), doc.json and
//! settings.json (each field swapped for a value of the wrong kind: what
//! else is lost). BH_SEEDS sets the transcript walks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use chrono::{TimeZone, Utc};
use serde_json::Value;

use crate::library::{DocKind, Library};
use crate::settings::MeetingSettings;
use crate::test_rng::Rng;
use crate::transcript::{EchoConfig, Header, LogLine, Source, Transcript, Utterance, Word, append_jsonl};

const TEXTS: &[&str] = &[
    "",
    " ",
    "hello there",
    "e\u{301}e\u{301}e\u{301} combining",
    "日本語のテキストです。とても長い",
    "👩‍👩‍👧‍👦🎉 emoji family",
    "\u{200b}\u{200b}",
    "a\nb\r\nc\td",
    "ŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞŞ",
    "the the the the the the the the the",
    "مرحبا بالعالم",
];

fn ms(rng: &mut Rng) -> u64 {
    match rng.below(8) {
        0 => 0,
        1 => u64::MAX,
        2 => u64::MAX - rng.below(1000),
        3 => 1u64 << 63,
        _ => rng.below(7_200_000),
    }
}

fn random_utterance(rng: &mut Rng) -> Utterance {
    let mut text = (*rng.pick(TEXTS)).to_string();
    if rng.chance(10) {
        text = text.repeat(1 + rng.below(400) as usize);
    }
    let words = (0..rng.below(4))
        .map(|_| Word {
            text: (*rng.pick(TEXTS)).to_string(),
            start_ms: ms(rng),
            end_ms: ms(rng),
        })
        .collect();
    Utterance {
        id: if rng.chance(5) {
            String::new()
        } else {
            format!("u{}", rng.below(40))
        },
        source: if rng.chance(50) { Source::Mic } else { Source::System },
        speaker: rng.chance(40).then(|| (*rng.pick(TEXTS)).to_string()),
        speaker_id: rng.chance(60).then(|| match rng.below(4) {
            0 => u32::MAX,
            _ => rng.below(6) as u32,
        }),
        start_ms: ms(rng),
        end_ms: ms(rng),
        text,
        is_final: rng.chance(80),
        words,
    }
}

fn mutate_bytes(rng: &mut Rng, bytes: &mut Vec<u8>) {
    for _ in 0..rng.below(6) {
        if bytes.is_empty() {
            return;
        }
        let i = rng.below(bytes.len() as u64) as usize;
        match rng.below(5) {
            0 => bytes[i] = rng.below(256) as u8,
            1 => bytes.truncate(i),
            2 => {
                bytes.remove(i);
            }
            3 => bytes.insert(i, *rng.pick(b"{}[]\",:\\\n0e-")),
            _ => bytes.splice(i..i, b"\xff\xfe".iter().copied()).for_each(drop),
        }
    }
}

fn views(t: &mut Transcript) {
    let _ = t.turns();
    let _ = t.minute_groups();
    let _ = t.stats();
    let _ = t.speaker_count();
    let _ = t.named_speakers(None);
    let _ = t.named_speakers(Some("Sam"));
    let _ = t.to_plain_text(&Header {
        title: "Weekly".into(),
        date: Some("today".into()),
        participants: vec!["Sam".into()],
        self_name: Some("Sam".into()),
    });
    let _ = t.labelled_for_prompt(rngless_len(), None);
    let _ = t.labelled_for_prompt(7, Some("Sam"));
    for q in ["the", "e\u{301}", "日本", "ŞŞ", "", "👩"] {
        let _ = t.search(q);
    }
    let _ = t.utterance_at(1_000);
    let _ = t.range(0, u64::MAX).count();
    let _ = t.to_log_lines();
    let _ = t.suppress_echo(&EchoConfig::default());
    let _ = t.suppress_echo(&EchoConfig {
        short_echoes: true,
        ..EchoConfig::default()
    });
    let _ = t.retract_partials(Source::Mic);
}

fn rngless_len() -> usize {
    200
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default()
}

#[test]
fn bughunt_transcript_files_never_panic() {
    let seeds: u64 = std::env::var("BH_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(300);
    let dir = tempfile::tempdir().unwrap();
    let mut failures: Vec<(u64, String)> = Vec::new();
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for seed in 0..seeds {
        let mut rng = Rng::new(seed);
        let path = dir.path().join(format!("t{seed}.jsonl"));
        let mut lines: Vec<LogLine> = (0..1 + rng.below(30))
            .map(|_| LogLine::Upsert {
                utterance: random_utterance(&mut rng),
            })
            .collect();
        if rng.chance(30) {
            lines.push(LogLine::RenameSpeaker {
                from: (*rng.pick(TEXTS)).into(),
                to: (*rng.pick(TEXTS)).into(),
            });
        }
        if rng.chance(30) {
            lines.push(LogLine::Speakers {
                assign: vec![(format!("u{}", rng.below(40)), rng.below(5) as u32)],
            });
        }
        append_jsonl(&path, &lines).unwrap();
        if rng.chance(40) {
            let mut bytes = std::fs::read(&path).unwrap();
            mutate_bytes(&mut rng, &mut bytes);
            std::fs::write(&path, bytes).unwrap();
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            let (mut t, _) = Transcript::load_jsonl(&path).unwrap();
            views(&mut t);
        }));
        if let Err(e) = result {
            failures.push((seed, panic_text(e)));
        }
    }
    std::panic::set_hook(quiet);
    let mut kinds: Vec<String> = failures.iter().map(|(_, e)| e.clone()).collect();
    kinds.sort();
    kinds.dedup();
    for kind in &kinds {
        let seeds: Vec<u64> = failures
            .iter()
            .filter(|(_, e)| e == kind)
            .map(|(s, _)| *s)
            .take(8)
            .collect();
        eprintln!("PANIC {kind:?} seeds {seeds:?}");
    }
    eprintln!("{} of {seeds} transcript files panicked", failures.len());
    assert!(failures.is_empty());
}

fn leaves(value: &Value, path: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                path.push(k.clone());
                out.push(path.clone());
                leaves(v, path, out);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                path.push(i.to_string());
                out.push(path.clone());
                leaves(v, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn set_at(root: &mut Value, path: &[String], to: Value) {
    let mut at = root;
    for (i, key) in path.iter().enumerate() {
        let next = match at {
            Value::Object(map) => map.get_mut(key),
            Value::Array(items) => key.parse::<usize>().ok().and_then(|n| items.get_mut(n)),
            _ => None,
        };
        let Some(next) = next else { return };
        if i + 1 == path.len() {
            *next = to;
            return;
        }
        at = next;
    }
}

fn wrong_values() -> Vec<Value> {
    vec![
        Value::Null,
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!("x"),
        serde_json::json!(true),
        serde_json::json!([]),
        serde_json::json!({}),
        serde_json::json!(u64::MAX),
    ]
}

/// A meeting note with every field filled, the way the app saves one.
fn full_doc(library: &Library) -> (String, Value) {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 14, 0, 0).unwrap();
    let mut meta = library.create(DocKind::Meeting, now, 7).unwrap();
    meta.title = "Planning with Ana".into();
    meta.title_is_auto = false;
    meta.folder_id = Some("f-1".into());
    meta.tags = vec!["plan".into()];
    meta.template_id = Some("standup".into());
    meta.pinned = true;
    let meeting = meta.meeting.get_or_insert_with(Default::default);
    meeting.started_at = Some(now);
    meeting.ended_at = Some(now);
    meeting.duration_ms = 60_000;
    meeting.app_id = Some("zoom".into());
    meeting.app_name = Some("Zoom".into());
    meeting.participants = vec!["Ana".into()];
    meeting.engine = Some("local".into());
    meeting.language = Some("en".into());
    meeting.stop_reason = Some(crate::session::StopReason::User);
    meeting.transcript_chars = 1200;
    meeting.has_enhanced = true;
    meeting.event = Some(crate::library::EventSnapshot {
        id: "e1".into(),
        title: "Planning".into(),
        start: Some(now),
        end: Some(now),
        link: Some("https://meet.google.com/abc".into()),
        attendees: vec![crate::library::Attendee {
            name: Some("Ana".into()),
            email: Some("ana@example.com".into()),
            is_self: false,
        }],
        calendar_name: Some("Work".into()),
    });
    meeting.audio = vec![crate::library::AudioTrack {
        source: Source::Mic,
        file: "audio/mic.ogg".into(),
        codec: "opus".into(),
        duration_ms: 60_000,
    }];
    meeting.set_speaker_count(2);
    library.save(&meta).unwrap();
    let id = meta.id.clone();
    let json: Value =
        serde_json::from_slice(&std::fs::read(library.doc_dir(&id).unwrap().join("doc.json")).unwrap())
            .unwrap();
    (id, json)
}

#[test]
fn bughunt_doc_json_one_bad_field() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path()).unwrap();
    let (id, json) = full_doc(&library);
    let path = library.doc_dir(&id).unwrap().join("doc.json");
    let mut paths = Vec::new();
    leaves(&json, &mut Vec::new(), &mut paths);
    let mut whole_doc_lost: Vec<String> = Vec::new();
    let mut panics: Vec<String> = Vec::new();
    for p in &paths {
        for bad in wrong_values() {
            let mut doc = json.clone();
            set_at(&mut doc, p, bad.clone());
            if doc == json {
                continue;
            }
            std::fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
            let got = catch_unwind(AssertUnwindSafe(|| library.load_or_recover(&id)));
            match got {
                Err(e) => panics.push(format!("{} = {bad}: {}", p.join("."), panic_text(e))),
                Ok(Err(e)) => whole_doc_lost.push(format!("{} = {bad}: error {e}", p.join("."))),
                Ok(Ok(meta)) => {
                    if meta.title != "Planning with Ana" {
                        whole_doc_lost.push(format!(
                            "{} = {bad}: recovered as damaged, title {:?}, folder {:?}, event {}",
                            p.join("."),
                            meta.title,
                            meta.folder_id,
                            meta.meeting.as_ref().is_some_and(|m| m.event.is_some())
                        ));
                    }
                }
            }
        }
    }
    // Byte damage: never a panic, never an Err that hides the note.
    let original = serde_json::to_vec_pretty(&json).unwrap();
    let mut hidden = 0;
    for seed in 0..3000u64 {
        let mut rng = Rng::new(seed);
        let mut bytes = original.clone();
        mutate_bytes(&mut rng, &mut bytes);
        std::fs::write(&path, &bytes).unwrap();
        match catch_unwind(AssertUnwindSafe(|| library.load_or_recover(&id))) {
            Err(e) => panics.push(format!("bytes seed {seed}: {}", panic_text(e))),
            Ok(Err(e)) => {
                hidden += 1;
                if hidden < 5 {
                    eprintln!("bytes seed {seed}: the note can't be opened: {e}");
                }
            }
            Ok(Ok(_)) => {}
        }
    }
    eprintln!(
        "doc.json: {} leaf paths; {} single bad values lose the note's details; {hidden} of 3000 byte-damaged files can't be opened; {} panics",
        paths.len(),
        whole_doc_lost.len(),
        panics.len()
    );
    let mut by_field: Vec<String> = whole_doc_lost
        .iter()
        .map(|l| l.split(" = ").next().unwrap_or("").to_string())
        .collect();
    by_field.dedup();
    eprintln!("fields whose one bad value loses the whole doc: {by_field:?}");
    for line in whole_doc_lost.iter().take(10) {
        eprintln!("  {line}");
    }
    for line in panics.iter().take(10) {
        eprintln!("  PANIC {line}");
    }
    assert!(panics.is_empty() && hidden == 0);
}

#[test]
fn bughunt_settings_one_bad_field() {
    let mut full = MeetingSettings::default();
    full.enabled = true;
    full.setup_completed = true;
    full.recording.microphone = crate::settings::Microphone::Named("USB Mic".into());
    full.recording.keep_audio = false;
    full.recording.inactivity_minutes = Some(15);
    full.transcription.language = crate::settings::Language::Code("de".into());
    full.notifications.muted_app_ids = vec!["slack".into()];
    let json: Value = serde_json::to_value(&full).unwrap();
    let mut paths = Vec::new();
    leaves(&json, &mut Vec::new(), &mut paths);
    let watched: &[&[&str]] = &[
        &["enabled"],
        &["setupCompleted"],
        &["recording", "microphone"],
        &["recording", "keepAudio"],
        &["transcription", "language"],
        &["notifications", "mutedAppIds"],
    ];
    let mut lost: Vec<String> = Vec::new();
    for p in &paths {
        for bad in wrong_values() {
            let mut doc = json.clone();
            set_at(&mut doc, p, bad.clone());
            if doc == json {
                continue;
            }
            let text = serde_json::to_string(&doc).unwrap();
            let back = match catch_unwind(|| MeetingSettings::from_json(&text)) {
                Ok(back) => back,
                Err(e) => {
                    lost.push(format!("{} = {bad}: PANIC {}", p.join("."), panic_text(e)));
                    continue;
                }
            };
            let back = serde_json::to_value(&back).unwrap();
            for w in watched {
                let w: Vec<String> = w.iter().map(|s| s.to_string()).collect();
                if w.starts_with(p) || p.starts_with(&w) {
                    continue;
                }
                let get = |v: &Value| w.iter().try_fold(v.clone(), |v, k| v.get(k).cloned());
                if get(&back) != get(&json) {
                    lost.push(format!(
                        "{} = {bad}: also lost {} ({:?} -> {:?})",
                        p.join("."),
                        w.join("."),
                        get(&json),
                        get(&back)
                    ));
                }
            }
        }
    }
    let mut fields: Vec<String> = lost
        .iter()
        .map(|l| l.split(" = ").next().unwrap_or("").to_string())
        .collect();
    fields.dedup();
    eprintln!(
        "settings.json: {} leaf paths; {} single bad values lose other settings; fields: {fields:?}",
        paths.len(),
        lost.len()
    );
    for line in lost.iter().take(12) {
        eprintln!("  {line}");
    }
    assert!(lost.is_empty());
}
