use chrono::{Duration, TimeZone, Utc};
use std::time::{Duration as StdDuration, Instant};

use super::*;

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap()
}

fn make_meta(i: u64, kind: DocKind) -> DocMeta {
    let id = new_id(at() + Duration::seconds(i as i64), i);
    let mut meta = DocMeta::new(id, kind.clone(), at() + Duration::seconds(i as i64));
    meta.title = format!("Benchmark document number {i} with a reasonable title");
    meta.title_is_auto = false;
    meta.tags = vec!["bench".into(), format!("tag-{}", i % 17)];
    if kind == DocKind::Meeting {
        let m = meta.meeting.as_mut().unwrap();
        m.started_at = Some(at() + Duration::seconds(i as i64));
        m.ended_at = Some(at() + Duration::seconds(i as i64) + Duration::minutes(30));
        m.duration_ms = 30 * 60_000;
        m.app_name = Some("Zoom".into());
        m.app_id = Some("us.zoom.xos".into());
        m.participants = vec!["Alex".into(), "Sam".into(), "Dana".into()];
        m.transcript_chars = 12_345;
        m.audio = vec![AudioTrack {
            source: Source::Mic,
            file: "audio/you.ogg".into(),
            codec: "opus".into(),
            duration_ms: 1_800_000,
        }];
        m.set_speaker_count(3);
    }
    meta
}

fn write_doc_direct(root: &Path, meta: &DocMeta) {
    let dir = root.join(&meta.id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(DOC_FILE), serde_json::to_vec_pretty(meta).unwrap()).unwrap();
}

fn ms(d: StdDuration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn meta_bytes(root: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    if let Ok(entries) = fs::read_dir(root.join(".meta")) {
        for entry in entries.filter_map(|e| e.ok()) {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                files += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (files, bytes)
}

#[test]
#[ignore]
fn bench_storage_after() {
    let base = tempfile::tempdir().unwrap();
    let n = 5000u64;

    let list_root = base.path().join("list");
    fs::create_dir_all(&list_root).unwrap();
    let mut metas = Vec::new();
    for i in 0..n {
        let kind = if i % 3 == 0 {
            DocKind::Meeting
        } else {
            DocKind::Note
        };
        let meta = make_meta(i, kind);
        write_doc_direct(&list_root, &meta);
        metas.push(meta);
    }
    let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
    let started = Instant::now();
    let migrated = Library::open(&list_root).unwrap();
    let first_listing = migrated.list(&ListFilter::default()).unwrap();
    let migration = started.elapsed();
    assert_eq!(first_listing.docs.len(), 5000);
    println!(
        "AFTER first-open migration (legacy 5000 docs) + list: {:.3} ms",
        ms(migration)
    );
    drop(migrated);

    let started = Instant::now();
    let opened = Library::open(&list_root).unwrap();
    let open_ms = started.elapsed();
    let started = Instant::now();
    let listing = opened.list(&ListFilter::default()).unwrap();
    let first_list = started.elapsed();
    assert_eq!(listing.docs.len(), 5000);
    println!(
        "AFTER snapshot reopen 5000 docs: open={:.3} ms first_list={:.3} ms total={:.3} ms",
        ms(open_ms),
        ms(first_list),
        ms(open_ms + first_list)
    );
    let mut best = StdDuration::from_secs(999);
    let mut total = StdDuration::ZERO;
    let mut samples = Vec::new();
    for _ in 0..10 {
        let s = Instant::now();
        let l = opened.list(&ListFilter::default()).unwrap();
        let d = s.elapsed();
        assert_eq!(l.docs.len(), 5000);
        best = best.min(d);
        total += d;
        samples.push(ms(d));
    }
    println!(
        "AFTER warm list 5000 docs: best={:.3} ms avg={:.3} ms samples={samples:?}",
        ms(best),
        ms(total) / 10.0
    );
    let s = Instant::now();
    let mut c = 0usize;
    for id in ids.iter().step_by(5) {
        c += opened.load(id).unwrap().id.len();
    }
    println!("AFTER load 1000 docs: {:.3} ms ({c})", ms(s.elapsed()));
    let s = Instant::now();
    let hits = opened
        .search(
            "number 1234",
            &SearchOptions {
                limit: 20,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    println!(
        "AFTER search 5000 docs: {:.3} ms (hits={})",
        ms(s.elapsed()),
        hits.len()
    );
    let (meta_files, meta_size) = meta_bytes(&list_root);
    println!(
        "AFTER list layout: doc folders=5000 meta_files={meta_files} meta_bytes={meta_size} doc_json_bytes={}",
        metas
            .iter()
            .map(|m| serde_json::to_vec_pretty(m).unwrap().len() as u64)
            .sum::<u64>()
    );
    drop(opened);

    let ser_started = Instant::now();
    let mut ser_bytes = 0usize;
    for i in 0..1000u64 {
        let meta = make_meta(i, DocKind::Meeting);
        ser_bytes += serde_json::to_vec_pretty(&meta).unwrap().len();
    }
    println!(
        "AFTER 1000 pretty DocMeta serializations: {:.3} ms bytes={ser_bytes}",
        ms(ser_started.elapsed())
    );
    let save_root = base.path().join("save");
    fs::create_dir_all(&save_root).unwrap();
    let mut save_metas = Vec::new();
    for i in 0..1000u64 {
        let kind = if i % 3 == 0 {
            DocKind::Meeting
        } else {
            DocKind::Note
        };
        let meta = make_meta(i, kind);
        write_doc_direct(&save_root, &meta);
        save_metas.push(meta);
    }
    let library = Library::open(&save_root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let s = Instant::now();
    for (i, meta) in save_metas.iter_mut().enumerate() {
        meta.title = format!("Edited title {i}");
        meta.updated_at = at() + Duration::seconds(i as i64 + 1);
        library.save(meta).unwrap();
    }
    let save_1000_loop = s.elapsed();
    let s = Instant::now();
    library.store.flush_log().unwrap();
    let save_1000_flush = s.elapsed();
    let stats = storage::stats();
    println!(
        "AFTER 1000 distinct saves: loop={:.3} ms +flush_log={:.3} ms total={:.3} ms stats={stats:?}",
        ms(save_1000_loop),
        ms(save_1000_flush),
        ms(save_1000_loop + save_1000_flush)
    );
    let s = Instant::now();
    library.flush().unwrap();
    let save_1000_mirror = s.elapsed();
    let stats_m = storage::stats();
    println!(
        "AFTER 1000 title mirrors materialized: {:.3} ms stats={stats_m:?}",
        ms(save_1000_mirror)
    );
    let (meta_files, meta_size) = meta_bytes(&save_root);
    println!(
        "AFTER save layout: files=1000 meta_files={meta_files} meta_bytes={meta_size} doc_json_bytes={stats_bytes}",
        stats_bytes = stats_m.doc_bytes
    );

    library.store.set_paused(true);
    storage::reset_stats();
    let s = Instant::now();
    for (i, meta) in save_metas.iter().enumerate() {
        let mut loaded = library.load(&meta.id).unwrap();
        loaded.updated_at = at() + Duration::seconds(i as i64 + 100);
        loaded.tags = vec![format!("bulk-{i}")];
        library.save(&loaded).unwrap();
    }
    let meta_saves = s.elapsed();
    let s = Instant::now();
    library.store.flush_log().unwrap();
    let meta_saves_flush = s.elapsed();
    let stats_ms = storage::stats();
    println!(
        "AFTER 1000 meta-only saves (deferred mirror): loop={:.3} ms +flush_log={:.3} ms stats={stats_ms:?}",
        ms(meta_saves),
        ms(meta_saves_flush)
    );
    let s = Instant::now();
    library.flush().unwrap();
    let meta_saves_mirror = s.elapsed();
    let stats_msm = storage::stats();
    println!(
        "AFTER materialize 1000 doc mirrors: {:.3} ms stats={stats_msm:?}",
        ms(meta_saves_mirror)
    );

    let mut one = library.load(&save_metas[0].id).unwrap();
    storage::reset_stats();
    let s = Instant::now();
    for i in 0..100 {
        one.title = format!("Autosave {i}");
        one.updated_at = at() + Duration::seconds(i);
        library.save(&one).unwrap();
    }
    let one_loop = s.elapsed();
    library.store.flush_log().unwrap();
    let one_flush = s.elapsed() - one_loop;
    let stats = storage::stats();
    println!(
        "AFTER 100 saves same doc: loop={:.3} ms +flush_log={:.3} ms total={:.3} ms stats={stats:?}",
        ms(one_loop),
        ms(one_flush),
        ms(one_loop + one_flush)
    );
    library.flush().unwrap();
    library.store.set_paused(false);
    drop(library);

    let folder_root = base.path().join("folder");
    fs::create_dir_all(&folder_root).unwrap();
    let folder_id = "f-bench-folder";
    fs::write(
        folder_root.join(FOLDERS_FILE),
        format!(
            "{{\"folders\":[{{\"id\":\"{folder_id}\",\"name\":\"Bench\",\"parentId\":null,\"pinned\":false,\"createdAt\":\"2026-11-01T09:00:00Z\"}}]}}"
        ),
    )
    .unwrap();
    for i in 500..1000u64 {
        let mut meta = make_meta(i, DocKind::Note);
        meta.folder_id = Some(folder_id.into());
        write_doc_direct(&folder_root, &meta);
    }
    let library = Library::open(&folder_root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let s = Instant::now();
    let moved = library.delete_folder(folder_id).unwrap();
    let df = s.elapsed();
    let stats_df = storage::stats();
    let s = Instant::now();
    library.flush().unwrap();
    let df_flush = s.elapsed();
    let stats_df_flush = storage::stats();
    println!(
        "AFTER delete_folder k=500: {:.3} ms (moved={}) stats={stats_df:?} +flush {:.3} ms stats={stats_df_flush:?}",
        ms(df),
        moved.len(),
        ms(df_flush)
    );
    library.store.set_paused(false);
    drop(library);

    let purge_root = base.path().join("purge");
    fs::create_dir_all(&purge_root).unwrap();
    for i in 0..500u64 {
        let mut meta = make_meta(i, DocKind::Note);
        meta.trashed_at = Some(at());
        write_doc_direct(&purge_root, &meta);
        fs::write(
            purge_root.join(&meta.id).join(NOTES_FILE),
            r#"{"type":"doc"}"#,
        )
        .unwrap();
    }
    let library = Library::open(&purge_root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let s = Instant::now();
    let purged = library
        .purge_trash(at() + Duration::days(40), |_| false)
        .unwrap();
    let purge_call = s.elapsed();
    let stats_p = storage::stats();
    let s = Instant::now();
    library.flush().unwrap();
    let purge_drain = s.elapsed();
    println!(
        "AFTER purge_trash k=500: call={:.3} ms (done={}) stats={stats_p:?} +drain={:.3} ms total={:.3} ms",
        ms(purge_call),
        purged.done.len(),
        ms(purge_drain),
        ms(purge_call + purge_drain)
    );
    library.store.set_paused(false);
    drop(library);

    let sweep_root = base.path().join("sweep");
    fs::create_dir_all(&sweep_root).unwrap();
    for i in 0..100u64 {
        let mut meta = make_meta(i, DocKind::Meeting);
        meta.meeting.as_mut().unwrap().ended_at = Some(at());
        write_doc_direct(&sweep_root, &meta);
        let audio = sweep_root.join(&meta.id).join(AUDIO_DIR);
        fs::create_dir_all(&audio).unwrap();
        fs::write(audio.join("you.ogg"), b"ogg").unwrap();
    }
    let library = Library::open(&sweep_root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let s = Instant::now();
    let swept = library
        .sweep_audio(at() + Duration::days(30), 7, |_| false)
        .unwrap();
    let sweep_call = s.elapsed();
    let stats_s = storage::stats();
    let s = Instant::now();
    library.flush().unwrap();
    let sweep_flush = s.elapsed();
    let stats_sf = storage::stats();
    println!(
        "AFTER sweep_audio k=100: call={:.3} ms (done={}) stats={stats_s:?} +flush={:.3} ms stats={stats_sf:?}",
        ms(sweep_call),
        swept.done.len(),
        ms(sweep_flush)
    );
    library.store.set_paused(false);
    drop(library);

    let payload_root = base.path().join("payload");
    fs::create_dir_all(&payload_root).unwrap();
    let mut pids = Vec::new();
    for i in 0..100u64 {
        let meta = make_meta(i, DocKind::Note);
        write_doc_direct(&payload_root, &meta);
        pids.push(meta.id);
    }
    let library = Library::open(&payload_root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let body = format!(
        "{{\"type\":\"doc\",\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}]}}",
        "x".repeat(2000)
    );
    let s = Instant::now();
    for id in &pids {
        library.write_notes(id, &body).unwrap();
    }
    let payload_loop = s.elapsed();
    let s = Instant::now();
    library.store.flush_log().unwrap();
    let payload_flush = s.elapsed();
    let stats_pl = storage::stats();
    println!(
        "AFTER 100 write_notes: loop={:.3} ms +flush_log={:.3} ms total={:.3} ms stats={stats_pl:?}",
        ms(payload_loop),
        ms(payload_flush),
        ms(payload_loop + payload_flush)
    );
    let s = Instant::now();
    library.flush().unwrap();
    println!(
        "AFTER 100 notes mirrors materialized: {:.3} ms stats={:?}",
        ms(s.elapsed()),
        storage::stats()
    );
    library.store.set_paused(false);
    drop(library);
}
