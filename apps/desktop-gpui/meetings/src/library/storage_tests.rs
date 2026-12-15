use chrono::{Duration, TimeZone, Utc};
use serde_json::json;

use super::*;

fn t() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap()
}

fn make_meta(i: u64, kind: DocKind) -> DocMeta {
    let at = t() + Duration::seconds(i as i64);
    let id = new_id(at, i);
    let mut meta = DocMeta::new(id, kind.clone(), at);
    meta.title = format!("Benchmark document number {i}");
    meta.title_is_auto = false;
    if kind == DocKind::Meeting {
        let meeting = meta.meeting.as_mut().unwrap();
        meeting.started_at = Some(at);
        meeting.ended_at = Some(at + Duration::minutes(30));
        meeting.app_name = Some("Zoom".into());
        meeting.participants = vec!["Alex".into(), "Sam".into()];
        meeting.transcript_chars = 100;
    }
    meta
}

fn write_doc_direct(root: &Path, meta: &DocMeta) {
    let dir = root.join(&meta.id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(DOC_FILE), serde_json::to_vec_pretty(meta).unwrap()).unwrap();
}

fn meta_paths(root: &Path) -> (PathBuf, PathBuf) {
    (
        root.join(".meta").join("snapshot"),
        root.join(".meta").join("log"),
    )
}

fn ids(listing: &Listing) -> BTreeMap<String, DocMeta> {
    listing
        .docs
        .iter()
        .map(|d| (d.id.clone(), d.clone()))
        .collect()
}

#[test]
fn snapshot_log_replay_matches_across_compaction_crashes_and_corrupt_tails() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let (a_id, b_id);
    {
        let library = Library::open(&root).unwrap();
        let mut a = library.create(DocKind::Meeting, t(), 1).unwrap();
        let mut b = library.create(DocKind::Note, t(), 2).unwrap();
        a.title = "Alpha".into();
        a.meeting.as_mut().unwrap().transcript_chars = 42;
        a.meeting
            .as_mut()
            .unwrap()
            .extra
            .insert("custom".into(), json!({"k": [1, 2]}));
        library.save(&a).unwrap();
        b.title = "Beta".into();
        b.folder_id = Some("folder-1".into());
        library.save(&b).unwrap();
        library.flush().unwrap();
        library.store.compact_now().unwrap();
        a_id = a.id.clone();
        b_id = b.id.clone();

        let mut a2 = library.load(&a_id).unwrap();
        a2.title = "Gamma".into();
        a2.meeting.as_mut().unwrap().transcript_chars = 99;
        library.save(&a2).unwrap();
        library
            .write_notes(&a_id, r#"{"type":"doc","content":[{"text":"hello"}]}"#)
            .unwrap();
        library.flush().unwrap();
        fs::remove_file(library.doc_dir(&a_id).unwrap().join(NOTES_FILE)).unwrap();
    }

    let library = Library::open_isolated(&root).unwrap();
    let a = library.load(&a_id).unwrap();
    assert_eq!(a.title, "Gamma");
    assert_eq!(a.meeting.as_ref().unwrap().transcript_chars, 99);
    assert_eq!(
        a.meeting.as_ref().unwrap().extra.get("custom"),
        Some(&json!({"k": [1, 2]}))
    );
    let b = library.load(&b_id).unwrap();
    assert_eq!(b.title, "Beta");
    assert_eq!(b.folder_id.as_deref(), Some("folder-1"));
    assert!(
        library
            .read_notes(&a_id)
            .unwrap()
            .unwrap()
            .contains("hello"),
        "payload from the log tail is materialized after its mirror is lost"
    );

    let (_, log_path) = meta_paths(&root);
    let mut bytes = fs::read(&log_path).unwrap();
    bytes.extend_from_slice(&[0x7f, 0x01, 0x02, 0x03, 0x04]);
    fs::write(&log_path, &bytes).unwrap();
    drop(library);

    let before = ids(&Library::open_isolated(&root)
        .unwrap()
        .list(&ListFilter {
            trash: TrashFilter::Include,
            ..ListFilter::default()
        })
        .unwrap());
    assert_eq!(before[&a_id].title, "Gamma");

    let library = Library::open_isolated(&root).unwrap();
    let mut repaired = library.load(&a_id).unwrap();
    repaired.title = "Delta".into();
    library.save(&repaired).unwrap();
    library.flush().unwrap();
    let on_disk = ids(&library
        .list(&ListFilter {
            trash: TrashFilter::Include,
            ..ListFilter::default()
        })
        .unwrap());
    drop(library);
    let reopened = ids(&Library::open_isolated(&root)
        .unwrap()
        .list(&ListFilter {
            trash: TrashFilter::Include,
            ..ListFilter::default()
        })
        .unwrap());
    assert_eq!(on_disk, reopened);
    assert_eq!(reopened[&a_id].title, "Delta");
    assert_eq!(reopened[&b_id].title, "Beta");
}

#[test]
fn torn_log_frame_and_stale_snapshot_are_ignored_then_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let id;
    {
        let library = Library::open(&root).unwrap();
        let mut doc = library.create(DocKind::Note, t(), 7).unwrap();
        library.flush().unwrap();
        library.store.compact_now().unwrap();
        doc.title = "Durable".into();
        library.save(&doc).unwrap();
        library.flush().unwrap();
        id = doc.id.clone();
    }
    let (snapshot_path, log_path) = meta_paths(&root);
    let snapshot_bytes = fs::read(&snapshot_path).unwrap();
    let log_bytes = fs::read(&log_path).unwrap();
    assert!(!snapshot_bytes.is_empty());
    assert!(!log_bytes.is_empty());

    {
        let library = Library::open_isolated(&root).unwrap();
        assert_eq!(library.load(&id).unwrap().title, "Durable");
        library.store.set_paused(true);
        let mut doc = library.load(&id).unwrap();
        doc.updated_at = t() + Duration::days(2);
        doc.extra.insert("deferred".into(), json!(true));
        library.save(&doc).unwrap();
        library.store.flush_log().unwrap();
        library.store.simulate_crash();
    }
    let full_log = fs::read(&log_path).unwrap();
    let truncated = full_log.len().saturating_sub(5);
    fs::write(&log_path, &full_log[..truncated]).unwrap();

    {
        let library = Library::open_isolated(&root).unwrap();
        let doc = library.load(&id).unwrap();
        assert_eq!(doc.title, "Durable");
        assert!(!doc.extra.contains_key("deferred"));
        let mut doc = doc;
        doc.title = "AfterRepair".into();
        library.save(&doc).unwrap();
        library.flush().unwrap();
    }
    let library = Library::open_isolated(&root).unwrap();
    let doc = library.load(&id).unwrap();
    assert_eq!(doc.title, "AfterRepair");
    assert!(!doc.extra.contains_key("deferred"));

    fs::write(&snapshot_path, b"not a snapshot").unwrap();
    let repaired = Library::open_isolated(&root).unwrap();
    assert_eq!(repaired.load(&id).unwrap().title, "AfterRepair");
}

#[test]
fn external_edits_missing_and_new_docs_fall_back_and_are_honoured() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let library = Library::open(&root).unwrap();
    let doc = library.create(DocKind::Note, t(), 11).unwrap();
    library.flush().unwrap();
    let doc_path = library.doc_dir(&doc.id).unwrap().join(DOC_FILE);

    let mut edited = doc.clone();
    edited.title = "Edited elsewhere".into();
    fs::write(&doc_path, serde_json::to_vec_pretty(&edited).unwrap()).unwrap();
    assert_eq!(library.load(&doc.id).unwrap().title, "Edited elsewhere");
    assert_eq!(
        library.list(&ListFilter::default()).unwrap().docs[0].title,
        "Edited elsewhere"
    );

    fs::write(&doc_path, b"{ damaged").unwrap();
    assert!(matches!(library.load(&doc.id), Err(LibraryError::Json(_))));
    let listing = library.list(&ListFilter::default()).unwrap();
    assert_eq!(listing.broken.len(), 1);
    assert_eq!(listing.broken[0].name, doc.id);
    let recovered = library.load_or_recover(&doc.id).unwrap();
    assert_eq!(recovered.extra.get(DAMAGED_KEY), Some(&Value::Bool(true)));

    fs::remove_file(&doc_path).unwrap();
    assert!(matches!(
        library.load(&doc.id),
        Err(LibraryError::NotFound(_))
    ));
    let listing = library.list(&ListFilter::default()).unwrap();
    assert_eq!(listing.broken.len(), 1);

    let fresh = make_meta(500, DocKind::Meeting);
    write_doc_direct(&root, &fresh);
    let listing = library.list(&ListFilter::default()).unwrap();
    assert!(listing.docs.iter().any(|d| d.id == fresh.id));

    fs::remove_dir_all(root.join(&fresh.id)).unwrap();
    let listing = library.list(&ListFilter::default()).unwrap();
    assert!(!listing.docs.iter().any(|d| d.id == fresh.id));
}

#[test]
fn multi_handle_appends_replay_and_keep_last_writer_per_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let a = Library::open(&root).unwrap();
    let b = Library::open_isolated(&root).unwrap();
    let doc = a.create(DocKind::Note, t(), 21).unwrap();
    a.flush().unwrap();
    assert!(
        b.list(&ListFilter::default())
            .unwrap()
            .docs
            .iter()
            .any(|d| d.id == doc.id)
    );

    let mut from_b = b.load(&doc.id).unwrap();
    from_b.title = "From B".into();
    b.save(&from_b).unwrap();
    b.flush().unwrap();
    let seen = a.list(&ListFilter::default()).unwrap();
    assert_eq!(seen.docs[0].title, "From B");

    let mut a_copy = a.load(&doc.id).unwrap();
    a_copy.title = "From A, later".into();
    let mut b_copy = b.load(&doc.id).unwrap();
    b_copy.title = "From B, earlier".into();
    b.save(&b_copy).unwrap();
    b.flush().unwrap();
    a.save(&a_copy).unwrap();
    a.flush().unwrap();
    let waiter = Library::open_isolated(&root).unwrap();
    let final_doc = waiter.load(&doc.id).unwrap();
    assert_eq!(final_doc.title, "From A, later");

    let shared = Library::open(&root).unwrap();
    let mut tags = shared.load(&doc.id).unwrap();
    tags.tags = vec!["shared".into()];
    shared.save(&tags).unwrap();
    shared.flush().unwrap();
    drop(shared);
    drop(waiter);
    let reopened = Library::open_isolated(&root).unwrap();
    assert_eq!(
        reopened.load(&doc.id).unwrap().tags,
        vec!["shared".to_string()]
    );
}

#[test]
fn a_thousand_meta_saves_share_one_log_append_and_fsync() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let mut metas = Vec::new();
    for i in 0..1000u64 {
        let meta = make_meta(
            i,
            if i % 2 == 0 {
                DocKind::Meeting
            } else {
                DocKind::Note
            },
        );
        write_doc_direct(&root, &meta);
        metas.push(meta);
    }
    let library = Library::open(&root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    for (i, meta) in metas.iter().enumerate() {
        let mut loaded = library.load(&meta.id).unwrap();
        loaded.updated_at = t() + Duration::seconds(i as i64 + 10);
        loaded.tags = vec![format!("batch-{i}")];
        library.save(&loaded).unwrap();
    }
    library.flush().unwrap();
    let stats = storage::stats();
    assert_eq!(stats.log_appends, 1, "{stats:?}");
    assert_eq!(stats.log_fsyncs, 1, "{stats:?}");
    assert_eq!(stats.fsyncs, 1, "{stats:?}");
    assert_eq!(stats.doc_reads, 0, "{stats:?}");
    assert_eq!(stats.doc_writes, 1000, "{stats:?}");
    assert!(stats.log_bytes > 0);
    library.store.set_paused(false);
    drop(library);
    let reopened = Library::open_isolated(&root).unwrap();
    let doc = reopened.load(&metas[0].id).unwrap();
    assert_eq!(doc.tags, vec!["batch-0".to_string()]);
    let on_disk: DocMeta =
        serde_json::from_slice(&fs::read(root.join(&metas[0].id).join(DOC_FILE)).unwrap()).unwrap();
    assert_eq!(on_disk.tags, vec!["batch-0".to_string()]);
}

#[test]
fn delete_folder_batches_five_hundred_docs_into_one_log_frame() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    fs::create_dir_all(&root).unwrap();
    let folder_id = "f-batch";
    fs::write(
        root.join(FOLDERS_FILE),
        format!(
            "{{\"folders\":[{{\"id\":\"{folder_id}\",\"name\":\"Batch\",\"pinned\":false,\"createdAt\":\"2026-11-01T09:00:00Z\"}}]}}"
        ),
    )
    .unwrap();
    let mut metas = Vec::new();
    for i in 0..500u64 {
        let mut meta = make_meta(i, DocKind::Note);
        meta.folder_id = Some(folder_id.into());
        write_doc_direct(&root, &meta);
        metas.push(meta);
    }
    let library = Library::open(&root).unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let moved = library.delete_folder(folder_id).unwrap();
    assert_eq!(moved.len(), 500);
    let stats = storage::stats();
    assert_eq!(stats.log_appends, 1, "{stats:?}");
    assert_eq!(stats.log_fsyncs, 1, "{stats:?}");
    assert_eq!(stats.doc_writes, 0, "{stats:?}");
    assert_eq!(stats.doc_reads, 0, "{stats:?}");
    for meta in &metas[..10] {
        assert!(library.load(&meta.id).unwrap().folder_id.is_none());
    }
    library.flush().unwrap();
    let stats = storage::stats();
    assert_eq!(stats.doc_writes, 500, "{stats:?}");
    assert_eq!(stats.fsyncs, 1, "{stats:?}");
    let on_disk: DocMeta =
        serde_json::from_slice(&fs::read(root.join(&metas[0].id).join(DOC_FILE)).unwrap()).unwrap();
    assert!(on_disk.folder_id.is_none());
}

#[test]
fn many_docs_list_and_search_without_reading_individual_docs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    fs::create_dir_all(&root).unwrap();
    let mut metas = Vec::with_capacity(5000);
    for i in 0..5000u64 {
        let kind = if i % 3 == 0 {
            DocKind::Meeting
        } else {
            DocKind::Note
        };
        let meta = make_meta(i, kind);
        write_doc_direct(&root, &meta);
        metas.push(meta);
    }
    let library = Library::open(&root).unwrap();
    let first = library.list(&ListFilter::default()).unwrap();
    assert_eq!(first.docs.len(), 5000);
    storage::reset_stats();
    let second = library.list(&ListFilter::default()).unwrap();
    assert_eq!(second.docs.len(), 5000);
    let stats = storage::stats();
    assert_eq!(
        stats.doc_reads, 0,
        "warm list must not open doc.json: {stats:?}"
    );
    assert_eq!(stats.fsyncs, 0, "{stats:?}");
    let hits = library
        .search(
            "number 4321",
            &SearchOptions {
                limit: 5,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert!(hits.iter().any(|h| h.id == metas[4321].id));
}

#[test]
fn purge_trash_stages_and_sweep_batches_meta_updates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let library = Library::open(&root).unwrap();
    let mut old = library.create(DocKind::Meeting, t(), 1).unwrap();
    old.meeting.as_mut().unwrap().ended_at = Some(t());
    old.meeting.as_mut().unwrap().audio = vec![AudioTrack {
        source: Source::System,
        file: "audio/system.ogg".into(),
        codec: "opus".into(),
        duration_ms: 1_000,
    }];
    library.save(&old).unwrap();
    let audio = library.audio_dir(&old.id).unwrap();
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("system.ogg"), b"ogg").unwrap();
    let mut trashed = Vec::new();
    for i in 0..100u64 {
        let mut meta = library.create(DocKind::Note, t(), i + 10).unwrap();
        meta.trashed_at = Some(t());
        library.save(&meta).unwrap();
        trashed.push(meta.id);
    }
    library.flush().unwrap();
    library.store.set_paused(true);
    storage::reset_stats();
    let swept = library
        .sweep_audio(t() + Duration::days(30), 7, |_| false)
        .unwrap();
    assert_eq!(swept.done, vec![old.id.clone()]);
    assert!(!audio.exists());
    assert!(
        library
            .load(&old.id)
            .unwrap()
            .meeting
            .unwrap()
            .audio
            .is_empty()
    );
    let stats = storage::stats();
    assert_eq!(stats.log_fsyncs, 1, "{stats:?}");
    assert_eq!(stats.doc_writes, 0, "{stats:?}");

    storage::reset_stats();
    let purged = library
        .purge_trash(t() + Duration::days(40), |_| false)
        .unwrap();
    assert_eq!(purged.done.len(), 100);
    for id in &trashed {
        assert!(!library.doc_dir(id).unwrap().exists());
        assert!(matches!(library.load(id), Err(LibraryError::NotFound(_))));
    }
    let stats = storage::stats();
    assert_eq!(stats.log_appends, 1, "{stats:?}");
    assert_eq!(stats.doc_writes, 0, "{stats:?}");
    library.store.set_paused(false);
    library.flush().unwrap();
}

#[test]
fn deferred_notes_are_readable_immediately_and_replayed_after_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let id;
    {
        let library = Library::open(&root).unwrap();
        let doc = library.create(DocKind::Note, t(), 31).unwrap();
        library.flush().unwrap();
        library.store.compact_now().unwrap();
        id = doc.id.clone();
        library.store.set_paused(true);
        library
            .write_notes(&id, r#"{"type":"doc","content":[{"text":"first draft"}]}"#)
            .unwrap();
        assert!(
            library
                .read_notes(&id)
                .unwrap()
                .unwrap()
                .contains("first draft")
        );
        library.store.flush_log().unwrap();
        library.store.simulate_crash();
    }
    let library = Library::open_isolated(&root).unwrap();
    let notes = library.read_notes(&id).unwrap().unwrap();
    assert!(notes.contains("first draft"));
    assert!(
        fs::read_to_string(root.join(&id).join(NOTES_FILE))
            .unwrap()
            .contains("first draft")
    );
    library.store.set_paused(true);
    library
        .write_notes(&id, r#"{"type":"doc","content":[{"text":"second draft"}]}"#)
        .unwrap();
    library.flush().unwrap();
    let fresh = Library::open_isolated(&root).unwrap();
    assert!(
        fresh
            .read_notes(&id)
            .unwrap()
            .unwrap()
            .contains("second draft")
    );
}

#[test]
fn a_newer_snapshot_version_leaves_the_layout_untouched_and_uses_doc_json() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    let meta = make_meta(77, DocKind::Note);
    write_doc_direct(&root, &meta);
    let meta_dir = root.join(".meta");
    fs::create_dir_all(&meta_dir).unwrap();
    let newer_snapshot = [
        b"CAPSNAP\0".as_slice(),
        &2u32.to_le_bytes(),
        b"future layout",
    ]
    .concat();
    fs::write(meta_dir.join("snapshot"), &newer_snapshot).unwrap();

    let library = Library::open(&root).unwrap();
    assert_eq!(library.load(&meta.id).unwrap().title, meta.title);
    let mut edited = library.load(&meta.id).unwrap();
    edited.title = "Still editable".into();
    library.save(&edited).unwrap();
    library.flush().unwrap();
    assert_eq!(
        fs::read(meta_dir.join("snapshot")).unwrap(),
        newer_snapshot,
        "a snapshot written by a newer build is never overwritten"
    );
    let on_disk: DocMeta =
        serde_json::from_slice(&fs::read(root.join(&meta.id).join(DOC_FILE)).unwrap()).unwrap();
    assert_eq!(on_disk.title, "Still editable");
    assert!(!meta_dir.join("log").exists());
}

#[test]
fn large_libraries_fall_back_per_doc_and_verify_on_demand() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    fs::create_dir_all(&root).unwrap();
    let mut metas = Vec::new();
    for i in 0..300u64 {
        let meta = make_meta(i, DocKind::Note);
        write_doc_direct(&root, &meta);
        metas.push(meta);
    }
    let library = Library::open(&root).unwrap();
    let target = &metas[123];
    let mut edited = target.clone();
    edited.title = "External change".into();
    fs::write(
        root.join(&target.id).join(DOC_FILE),
        serde_json::to_vec_pretty(&edited).unwrap(),
    )
    .unwrap();
    assert_eq!(library.load(&target.id).unwrap().title, "External change");
    library.verify_disk().unwrap();
    let listing = library.list(&ListFilter::default()).unwrap();
    assert_eq!(
        listing
            .docs
            .iter()
            .find(|d| d.id == target.id)
            .unwrap()
            .title,
        "External change"
    );
}
