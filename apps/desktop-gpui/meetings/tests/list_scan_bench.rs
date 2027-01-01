use std::time::Instant;

use cap_meetings::library::{AudioTrack, DOC_FILE, DocKind, DocMeta, Library, ListFilter, new_id};
use cap_meetings::transcript::Source;
use chrono::{DateTime, Duration, TimeZone, Utc};

const GOOD: u64 = 5000;
const TRASHED: u64 = 10;
const RUNS: usize = 15;

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + Duration::minutes(minutes)
}

fn write_doc(root: &std::path::Path, id: &str, bytes: &[u8]) {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(DOC_FILE), bytes).unwrap();
}

#[test]
#[ignore]
fn bench_list_scan_5000() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    let mut good_ids = Vec::new();
    for i in 0..GOOD {
        let created = at(i as i64);
        let id = new_id(created, i.wrapping_mul(2_654_435_761));
        let kind = if i % 2 == 0 {
            DocKind::Meeting
        } else {
            DocKind::Note
        };
        let mut meta = DocMeta::new(id.clone(), kind, created);
        meta.title = format!("Doc {i}");
        if let Some(meeting) = meta.meeting.as_mut() {
            meeting.started_at = Some(created);
            meeting.ended_at = Some(created + Duration::minutes(30));
            meeting.duration_ms = 1_800_000;
            meeting.transcript_chars = 1234;
            meeting.audio = vec![AudioTrack {
                source: Source::System,
                file: "audio/others.ogg".into(),
                codec: "opus".into(),
                duration_ms: 1000,
            }];
        }
        if i < TRASHED {
            meta.trashed_at = Some(created + Duration::days(1));
        }
        write_doc(&root, &id, &serde_json::to_vec(&meta).unwrap());
        good_ids.push(id);
    }
    for (n, damage) in ["{ nope", "", "{\"id\": "].iter().enumerate() {
        let id = new_id(at(9_000 + n as i64), 777 + n as u64);
        write_doc(&root, &id, damage.as_bytes());
    }
    let missing_id = new_id(at(9_500), 4242);
    std::fs::create_dir_all(root.join(&missing_id)).unwrap();

    let warmup = Library::open(&root)
        .unwrap()
        .list(&ListFilter::default())
        .unwrap();
    assert_eq!(warmup.docs.len() as u64, GOOD - TRASHED);
    assert_eq!(warmup.broken.len(), 4);

    let mut times = Vec::new();
    let mut reference: Option<(Vec<String>, Vec<String>)> = None;
    for _ in 0..RUNS {
        let started = Instant::now();
        let listing = Library::open(&root)
            .unwrap()
            .list(&ListFilter::default())
            .unwrap();
        times.push(started.elapsed());
        let ids: Vec<String> = listing.docs.iter().map(|doc| doc.id.clone()).collect();
        let broken: Vec<String> = listing
            .broken
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        match &reference {
            None => reference = Some((ids, broken)),
            Some((want_ids, want_broken)) => {
                assert_eq!(ids, *want_ids, "doc order changed between runs");
                assert_eq!(broken, *want_broken, "broken entries changed between runs");
            }
        }
    }
    times.sort();
    let median = times[RUNS / 2];
    let millis = |during: std::time::Duration| during.as_secs_f64() * 1000.0;
    println!(
        "BENCH_LIST docs={} broken={} runs={} median_ms={:.3} min_ms={:.3} max_ms={:.3}",
        GOOD - TRASHED,
        4,
        RUNS,
        millis(median),
        millis(times[0]),
        millis(times[RUNS - 1]),
    );
    println!(
        "BENCH_LIST launch_x4_ms={:.3} launch_x2_ms={:.3}",
        millis(median) * 4.0,
        millis(median) * 2.0,
    );

    let deleted = good_ids[(TRASHED + 1) as usize].clone();
    std::fs::remove_dir_all(root.join(&deleted)).unwrap();
    let after = Library::open(&root)
        .unwrap()
        .list(&ListFilter::default())
        .unwrap();
    assert_eq!(after.docs.len() as u64, GOOD - TRASHED - 1);
    assert_eq!(after.broken.len(), 4);
    assert!(after.docs.iter().all(|doc| doc.id != deleted));
    println!("BENCH_LIST deleted_mid_scan=PASS docs={}", after.docs.len());

    let empty_dir = dir.path().join("empty");
    let empty = Library::open(&empty_dir)
        .unwrap()
        .list(&ListFilter::default())
        .unwrap();
    assert!(empty.docs.is_empty());
    assert!(empty.broken.is_empty());
    println!("BENCH_LIST empty_dir=PASS");
}
