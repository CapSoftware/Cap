use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cap_meetings::library::{DocKind, Library};
use chrono::Utc;
use serde_json::{Value, json};

fn generate(blocks: usize) -> Value {
    let words = [
        "the",
        "quiet",
        "notes",
        "editor",
        "keeps",
        "every",
        "block",
        "in",
        "its",
        "own",
        "layout",
        "so",
        "typing",
        "stays",
        "instant",
        "while",
        "scrolling",
        "through",
        "ten",
        "thousand",
        "lines",
        "of",
        "meeting",
        "minutes",
        "and",
        "decisions",
    ];
    let mut seed = 7u64;
    let mut out = Vec::with_capacity(blocks);
    for i in 0..blocks {
        let mut text = String::new();
        let count = 12 + (i * 7) % 24;
        for w in 0..count {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            if w > 0 {
                text.push(' ');
            }
            text.push_str(words[(seed >> 33) as usize % words.len()]);
        }
        out.push(json!({
            "id": i + 1,
            "kind": if i % 40 == 0 { json!({"type": "heading", "level": 1}) } else { json!({"type": "paragraph"}) },
            "text": text,
            "origin": "generated"
        }));
    }
    json!({"schema": 1, "kind": "note", "blocks": out})
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.;
    }
    let index = ((sorted.len() as f64 - 1.) * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

fn main() {
    let mut blocks = 10_000usize;
    let mut saves = 20usize;
    let mut mode = "full".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--blocks" => blocks = args.next().and_then(|v| v.parse().ok()).unwrap_or(blocks),
            "--saves" => saves = args.next().and_then(|v| v.parse().ok()).unwrap_or(saves),
            "--mode" => mode = args.next().unwrap_or(mode),
            other => eprintln!("unknown flag {other}"),
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "cap-notes-autosave-bench-{}-{stamp}",
        std::process::id()
    ));
    let library = Library::open(&root).expect("open library");
    let meta = library
        .create(DocKind::Note, Utc::now(), 1)
        .expect("create note");
    let mut doc = generate(blocks);
    let initial = serde_json::to_string(&doc).expect("json");
    library.write_notes(&meta.id, &initial).expect("seed notes");

    let mut serialize_ms = Vec::with_capacity(saves);
    let mut write_ms = Vec::with_capacity(saves);
    let mut total_ms = Vec::with_capacity(saves);
    let mut bytes = 0usize;
    let delta = mode == "delta";
    let trusted = mode == "trusted";
    for i in 0..saves {
        let block_count = doc["blocks"].as_array().expect("blocks").len();
        let last = doc["blocks"]
            .as_array_mut()
            .expect("blocks")
            .last_mut()
            .expect("last");
        let text = last["text"].as_str().unwrap_or_default().to_string();
        last["text"] = Value::String(format!("{text} streaming update {i} with a few more words"));
        let started = Instant::now();
        let (json, delta_json) = if delta {
            let arr = doc["blocks"].as_array().expect("blocks");
            let last_json =
                serde_json::to_string(&arr[block_count - 1..block_count]).expect("json");
            (String::new(), last_json)
        } else {
            (serde_json::to_string(&doc).expect("json"), String::new())
        };
        let serialized = started.elapsed();
        bytes = if delta { delta_json.len() } else { json.len() };
        let started = Instant::now();
        if delta {
            library
                .append_notes_patch(&meta.id, block_count - 1, 1, &delta_json)
                .expect("append notes patch");
        } else if trusted {
            library
                .write_notes_trusted(&meta.id, &json)
                .expect("write notes trusted");
        } else {
            library.write_notes(&meta.id, &json).expect("write notes");
        }
        let written = started.elapsed();
        serialize_ms.push(serialized.as_secs_f64() * 1000.);
        write_ms.push(written.as_secs_f64() * 1000.);
        total_ms.push((serialized + written).as_secs_f64() * 1000.);
    }
    let mut sorted = total_ms.clone();
    sorted.sort_by(f64::total_cmp);
    let mut sorted_write = write_ms.clone();
    sorted_write.sort_by(f64::total_cmp);
    let mut sorted_serialize = serialize_ms.clone();
    sorted_serialize.sort_by(f64::total_cmp);
    let read = library
        .read_notes(&meta.id)
        .expect("read notes")
        .expect("notes");
    let read_value: Value = serde_json::from_str(&read).expect("read json");
    assert_eq!(
        read_value, doc,
        "replayed or saved notes equal the document"
    );
    let checkpoint_started = Instant::now();
    library.checkpoint_notes(&meta.id).expect("checkpoint");
    let checkpoint = checkpoint_started.elapsed();
    let canonical = std::fs::metadata(library.doc_dir(&meta.id).expect("dir").join("notes.json"))
        .map_or(0, |meta| meta.len());
    println!(
        "autosave_bench mode={} blocks={blocks} saves={saves} json_bytes={bytes} canonical_bytes={canonical} serialize_mean_ms={:.3} serialize_p99_ms={:.3} write_mean_ms={:.3} write_p50_ms={:.3} write_p99_ms={:.3} total_mean_ms={:.3} total_p50_ms={:.3} total_p99_ms={:.3} checkpoint_ms={:.3}",
        mode,
        mean(&serialize_ms),
        percentile(&sorted_serialize, 0.99),
        mean(&write_ms),
        percentile(&sorted_write, 0.5),
        percentile(&sorted_write, 0.99),
        mean(&total_ms),
        percentile(&sorted, 0.5),
        percentile(&sorted, 0.99),
        checkpoint.as_secs_f64() * 1000.
    );
    let _ = std::fs::remove_dir_all(&root);
}
