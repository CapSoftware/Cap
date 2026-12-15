use chrono::{Duration, NaiveDate, TimeZone};

use super::*;
use crate::transcript::{LogLine, Utterance, append_jsonl};

fn t(day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap()
}

fn lib() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("docs")).unwrap();
    (dir, library)
}

#[test]
fn ids_are_time_sortable_and_validated() {
    let a = new_id(t(1, 9), 0);
    let b = new_id(t(1, 9) + Duration::milliseconds(1), u64::MAX);
    let c = new_id(t(2, 0), 12345);
    assert!(a < b && b < c, "{a} {b} {c}");
    assert!(is_valid_id(&a));
    assert!(a.starts_with("20261101T090000000Z-"));
    for bad in ["", "..", "../etc", "a/b", ".hidden", "a b", &"x".repeat(81)] {
        assert!(!is_valid_id(bad), "{bad:?}");
    }
}

#[test]
fn create_load_save_and_kind_defaults() {
    let (_dir, library) = lib();
    let meeting = library.create(DocKind::Meeting, t(3, 10), 1).unwrap();
    assert!(meeting.meeting.is_some());
    let note = library.create(DocKind::Note, t(3, 10), 1).unwrap();
    assert_ne!(meeting.id, note.id);
    assert!(note.meeting.is_none());
    let mut loaded = library.load(&meeting.id).unwrap();
    assert_eq!(loaded, meeting);
    loaded.title = "Planning".into();
    loaded.title_is_auto = false;
    loaded.meeting.as_mut().unwrap().stop_reason = Some(StopReason::CallEnded);
    library.save(&loaded).unwrap();
    assert_eq!(library.load(&meeting.id).unwrap(), loaded);
    assert!(matches!(
        library.load("missing"),
        Err(LibraryError::NotFound(_))
    ));
    assert!(matches!(
        library.load("../x"),
        Err(LibraryError::InvalidId(_))
    ));
    let json =
        std::fs::read_to_string(library.doc_dir(&meeting.id).unwrap().join(DOC_FILE)).unwrap();
    assert!(json.contains("\"kind\": \"meeting\""));
    assert!(json.contains("\"titleIsAuto\": false"));
    assert!(json.contains("\"stopReason\": \"callEnded\""));
}

#[test]
fn kind_inference_and_unknown_round_trips() {
    let (_dir, library) = lib();
    let write = |id: &str, json: &str| {
        let dir = library.root().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DOC_FILE), json).unwrap();
    };
    write(
        "legacy-meeting",
        r#"{"title":"Old","meeting":{"appId":"zoom"}}"#,
    );
    write("legacy-note", r#"{"title":"Plain"}"#);
    write(
        "future",
        r#"{"kind":"whiteboard","title":"New","shinyField":{"a":[1,2]},"meeting":{"appId":"zoom","stopReason":"alienAbduction","newMeetingField":7,"audio":[{"source":"satellite","file":"a.ogg"}]}}"#,
    );
    write("badkind", r#"{"kind":42,"title":"Number kind"}"#);
    assert_eq!(
        library.load("legacy-meeting").unwrap().kind,
        DocKind::Meeting
    );
    assert_eq!(library.load("legacy-note").unwrap().kind, DocKind::Note);
    assert_eq!(library.load("badkind").unwrap().kind, DocKind::Note);
    let future = library.load("future").unwrap();
    assert_eq!(future.kind, DocKind::Other("whiteboard".into()));
    assert_eq!(
        future.extra.get("shinyField"),
        Some(&serde_json::json!({"a": [1, 2]}))
    );
    let meeting = future.meeting.as_ref().unwrap();
    assert_eq!(meeting.stop_reason, None);
    assert_eq!(
        meeting.extra.get("newMeetingField"),
        Some(&serde_json::json!(7))
    );
    assert_eq!(meeting.audio[0].source, Source::Mic);
    library.save(&future).unwrap();
    let raw: Value = serde_json::from_slice(
        &std::fs::read(library.root().join("future").join(DOC_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(raw["kind"], "whiteboard");
    assert_eq!(raw["shinyField"]["a"][1], 2);
    assert_eq!(raw["meeting"]["newMeetingField"], 7);
    assert_eq!(library.load("future").unwrap(), future);
    for kind in ["meeting", "note", "plan", "script"] {
        assert_eq!(DocKind::parse(kind).as_str(), kind);
    }
}

#[test]
fn atomic_save_survives_leftover_temp_files() {
    let (_dir, library) = lib();
    let mut doc = library.create(DocKind::Note, t(4, 9), 7).unwrap();
    let dir = library.doc_dir(&doc.id).unwrap();
    std::fs::write(dir.join(".doc.json.999.0.tmp"), "{ half written").unwrap();
    std::fs::write(dir.join("doc.json.tmp"), "garbage").unwrap();
    assert_eq!(library.load(&doc.id).unwrap(), doc);
    doc.title = "After crash".into();
    library.save(&doc).unwrap();
    assert_eq!(library.load(&doc.id).unwrap().title, "After crash");
    let listing = library.list(&ListFilter::default()).unwrap();
    assert_eq!(listing.docs.len(), 1);
    assert!(listing.broken.is_empty());
    let temps: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| {
            n.ends_with(".tmp") && n.starts_with(".doc.json.") && n != ".doc.json.999.0.tmp"
        })
        .collect();
    assert!(temps.is_empty(), "{temps:?}");
}

#[test]
fn listing_skips_broken_folders_and_filters() {
    let (_dir, library) = lib();
    let m1 = library.create(DocKind::Meeting, t(5, 9), 1).unwrap();
    let m2 = library.create(DocKind::Meeting, t(6, 9), 2).unwrap();
    let n1 = library.create(DocKind::Note, t(7, 9), 3).unwrap();
    let p1 = library.create(DocKind::Plan, t(8, 9), 4).unwrap();
    library.trash(&m1.id, t(9, 9)).unwrap();
    std::fs::create_dir_all(library.root().join("broken-json")).unwrap();
    std::fs::write(library.root().join("broken-json").join(DOC_FILE), "{ nope").unwrap();
    std::fs::create_dir_all(library.root().join("empty-folder")).unwrap();
    std::fs::create_dir_all(library.root().join(".hidden")).unwrap();
    std::fs::write(library.root().join("stray-file.txt"), "x").unwrap();
    std::fs::write(library.root().join(FOLDERS_FILE), "{}").unwrap();

    let all = library.list(&ListFilter::default()).unwrap();
    let ids: Vec<&str> = all.docs.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec![p1.id.as_str(), n1.id.as_str(), m2.id.as_str()]);
    let mut broken: Vec<&str> = all.broken.iter().map(|b| b.name.as_str()).collect();
    broken.sort();
    assert_eq!(broken, vec!["broken-json", "empty-folder"]);

    let meetings = library
        .list(&ListFilter {
            kind: Some(DocKind::Meeting),
            trash: TrashFilter::Include,
            ..ListFilter::default()
        })
        .unwrap();
    assert_eq!(meetings.docs.len(), 2);
    let trashed = library
        .list(&ListFilter {
            trash: TrashFilter::Only,
            ..ListFilter::default()
        })
        .unwrap();
    assert_eq!(trashed.docs.len(), 1);
    assert_eq!(trashed.docs[0].id, m1.id);
    let plans = library
        .list(&ListFilter {
            kind: Some(DocKind::Plan),
            ..ListFilter::default()
        })
        .unwrap();
    assert_eq!(plans.docs.len(), 1);
}

#[test]
fn trash_lifecycle_and_purge() {
    let (_dir, library) = lib();
    let a = library.create(DocKind::Meeting, t(1, 9), 1).unwrap();
    let b = library.create(DocKind::Note, t(1, 9), 2).unwrap();
    library.trash(&a.id, t(1, 10)).unwrap();
    library.trash(&a.id, t(5, 10)).unwrap();
    assert_eq!(library.load(&a.id).unwrap().trashed_at, Some(t(1, 10)));
    library.trash(&b.id, t(20, 10)).unwrap();
    library.restore(&b.id).unwrap();
    assert!(library.load(&b.id).unwrap().trashed_at.is_none());
    library.trash(&b.id, t(20, 10)).unwrap();
    assert!(
        library
            .purge_trash(t(30, 9), |_| false)
            .unwrap()
            .done
            .is_empty()
    );
    assert!(
        library
            .purge_trash(t(1, 10) + Duration::days(30), |_| true)
            .unwrap()
            .done
            .is_empty(),
        "an item the caller keeps stays in the trash"
    );
    let purged = library
        .purge_trash(t(1, 10) + Duration::days(30), |_| false)
        .unwrap();
    assert_eq!(purged.done, vec![a.id.clone()]);
    assert!(!library.doc_dir(&a.id).unwrap().exists());
    assert!(library.load(&b.id).is_ok());
    library.delete_permanently(&b.id).unwrap();
    library.delete_permanently(&b.id).unwrap();
    assert!(matches!(
        library.load(&b.id),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn folders_and_moves() {
    let (_dir, library) = lib();
    assert!(library.folders().unwrap().is_empty());
    let work = library.create_folder("  Work  ", None, t(1, 9), 1).unwrap();
    assert_eq!(work.name, "Work");
    let clients = library
        .create_folder("Clients", Some(&work.id), t(1, 9), 1)
        .unwrap();
    assert_ne!(clients.id, work.id);
    assert!(matches!(
        library.create_folder("x", Some("nope"), t(1, 9), 2),
        Err(LibraryError::NotFound(_))
    ));
    library.rename_folder(&clients.id, "Customers").unwrap();
    library.set_folder_pinned(&work.id, true).unwrap();
    assert!(matches!(
        library.move_folder(&work.id, Some(&clients.id)),
        Err(LibraryError::NotAllowed(_))
    ));
    assert!(matches!(
        library.move_folder(&work.id, Some(&work.id)),
        Err(LibraryError::NotAllowed(_))
    ));
    let doc = library.create(DocKind::Meeting, t(2, 9), 1).unwrap();
    assert!(matches!(
        library.move_doc(&doc.id, Some("missing")),
        Err(LibraryError::NotFound(_))
    ));
    library.move_doc(&doc.id, Some(&clients.id)).unwrap();
    let in_clients = library
        .list(&ListFilter {
            folder_id: Some(clients.id.clone()),
            ..ListFilter::default()
        })
        .unwrap();
    assert_eq!(in_clients.docs.len(), 1);
    let moved = library.delete_folder(&clients.id).unwrap();
    assert_eq!(moved, vec![doc.id.clone()]);
    assert_eq!(
        library.load(&doc.id).unwrap().folder_id.as_deref(),
        Some(work.id.as_str())
    );
    let folders = library.folders().unwrap();
    assert_eq!(folders.len(), 1);
    assert!(folders[0].pinned);

    std::fs::write(
        library.root().join(FOLDERS_FILE),
        r#"{"folders":[{"id":"f1","name":"Kept","colour":"red"}],"version":3}"#,
    )
    .unwrap();
    library.rename_folder("f1", "Renamed").unwrap();
    let raw = std::fs::read_to_string(library.root().join(FOLDERS_FILE)).unwrap();
    assert!(
        raw.contains("\"colour\": \"red\"") && raw.contains("\"version\": 3"),
        "{raw}"
    );
}

#[test]
fn notes_enhanced_and_attachments() {
    let (_dir, library) = lib();
    let meeting = library.create(DocKind::Meeting, t(2, 9), 1).unwrap();
    let note = library.create(DocKind::Note, t(2, 9), 2).unwrap();
    assert_eq!(library.read_notes(&meeting.id).unwrap(), None);
    library
        .write_notes(&meeting.id, r#"{"type":"doc","content":[]}"#)
        .unwrap();
    assert!(
        library
            .read_notes(&meeting.id)
            .unwrap()
            .unwrap()
            .contains("doc")
    );
    assert!(matches!(
        library.write_notes(&meeting.id, "{ broken"),
        Err(LibraryError::Json(_))
    ));
    assert!(matches!(
        library.write_notes("missing", "{}"),
        Err(LibraryError::NotFound(_))
    ));
    library.write_enhanced(&meeting.id, "{}").unwrap();
    assert!(matches!(
        library.write_enhanced(&note.id, "{}"),
        Err(LibraryError::NotAllowed(_))
    ));

    let name = library
        .add_attachment(&note.id, "../../Screen Shot.PNG", b"png")
        .unwrap();
    assert_eq!(name, "Screen Shot.png");
    let second = library
        .add_attachment(&note.id, "Screen Shot.png", b"png")
        .unwrap();
    assert_eq!(second, "Screen Shot-1.png");
    assert!(matches!(
        library.add_attachment(&note.id, "script.sh", b"x"),
        Err(LibraryError::NotAllowed(_))
    ));
    assert!(matches!(
        library.add_attachment(&note.id, "noext", b"x"),
        Err(LibraryError::NotAllowed(_))
    ));
    assert!(matches!(
        library.add_attachment(&note.id, "big.jpg", &vec![0u8; MAX_ATTACHMENT_BYTES + 1]),
        Err(LibraryError::Limit(_))
    ));
    assert_eq!(
        library.list_attachments(&note.id).unwrap(),
        vec![second.clone(), name.clone()]
    );
    assert!(library.remove_attachment(&note.id, &name).unwrap());
    assert!(!library.remove_attachment(&note.id, &name).unwrap());
    assert!(library.remove_attachment(&note.id, "../doc.json").is_err());
    for i in 0..MAX_ATTACHMENTS - 1 {
        library
            .add_attachment(&note.id, &format!("i{i}.webp"), b"w")
            .unwrap();
    }
    assert!(matches!(
        library.add_attachment(&note.id, "one-too-many.gif", b"g"),
        Err(LibraryError::Limit(_))
    ));
}

#[test]
fn audio_retention_sweep() {
    let (_dir, library) = lib();
    let mut old = library.create(DocKind::Meeting, t(1, 9), 1).unwrap();
    old.meeting.as_mut().unwrap().ended_at = Some(t(1, 10));
    old.meeting.as_mut().unwrap().audio = vec![AudioTrack {
        source: Source::System,
        file: "audio/system.ogg".into(),
        codec: "opus".into(),
        duration_ms: 1_000,
    }];
    library.save(&old).unwrap();
    let audio = library.audio_dir(&old.id).unwrap();
    std::fs::create_dir_all(&audio).unwrap();
    std::fs::write(audio.join("system.ogg"), b"ogg").unwrap();
    let mut recent = library.create(DocKind::Meeting, t(20, 9), 2).unwrap();
    recent.meeting.as_mut().unwrap().ended_at = Some(t(20, 10));
    library.save(&recent).unwrap();
    std::fs::create_dir_all(library.audio_dir(&recent.id).unwrap()).unwrap();
    library.create(DocKind::Note, t(1, 9), 3).unwrap();
    let unfinished = library.create(DocKind::Meeting, t(1, 9), 4).unwrap();
    let unfinished_audio = library.audio_dir(&unfinished.id).unwrap();
    std::fs::create_dir_all(&unfinished_audio).unwrap();
    let mut held = library.create(DocKind::Meeting, t(1, 9), 5).unwrap();
    held.meeting.as_mut().unwrap().ended_at = Some(t(1, 10));
    library.save(&held).unwrap();
    let held_audio = library.audio_dir(&held.id).unwrap();
    std::fs::create_dir_all(&held_audio).unwrap();

    let swept = library
        .sweep_audio(t(10, 9), 7, |m| m.id == held.id)
        .unwrap();
    assert_eq!(swept.done, vec![old.id.clone()]);
    assert!(
        unfinished_audio.exists(),
        "a meeting that never ended keeps its audio"
    );
    assert!(
        held_audio.exists(),
        "a meeting the caller still needs keeps its audio"
    );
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
    assert!(library.audio_dir(&recent.id).unwrap().exists());
    assert!(
        library
            .sweep_audio(t(10, 9), 7, |m| m.id == held.id)
            .unwrap()
            .done
            .is_empty()
    );
}

/// Makes `dir` read-only so nothing in it can be deleted. False when the
/// test runs as a user that permissions do not stop (root).
#[cfg(unix)]
fn lock(dir: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::write(dir.join("probe"), b"").is_err()
}

#[cfg(unix)]
fn unlock(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
#[test]
fn one_document_that_cannot_be_cleaned_never_stops_the_rest() {
    let (_dir, library) = lib();
    let ended = |entropy: u64| {
        let mut meta = library.create(DocKind::Meeting, t(1, 9), entropy).unwrap();
        meta.meeting.as_mut().unwrap().ended_at = Some(t(1, 10));
        library.save(&meta).unwrap();
        let audio = library.audio_dir(&meta.id).unwrap();
        std::fs::create_dir_all(&audio).unwrap();
        std::fs::write(audio.join("you.ogg"), b"ogg").unwrap();
        (meta.id, audio)
    };
    let (stuck, stuck_audio) = ended(1);
    let (free, free_audio) = ended(2);
    if !lock(&stuck_audio) {
        unlock(&stuck_audio);
        return;
    }

    let swept = library.sweep_audio(t(20, 9), 7, |_| false).unwrap();
    assert_eq!(swept.done, vec![free.clone()]);
    assert_eq!(swept.failed.len(), 1);
    assert_eq!(swept.failed[0].0, stuck);
    assert!(!free_audio.exists());
    assert!(stuck_audio.join("you.ogg").exists());

    library.trash(&stuck, t(1, 11)).unwrap();
    library.trash(&free, t(1, 11)).unwrap();
    let purged = library
        .purge_trash(t(1, 11) + Duration::days(31), |_| false)
        .unwrap();
    assert_eq!(purged.done, vec![free.clone()]);
    assert_eq!(purged.failed.len(), 1);
    assert_eq!(purged.failed[0].0, stuck);
    assert!(library.load(&free).is_err());
    unlock(&stuck_audio);
}

#[test]
fn group_by_day_respects_timezone() {
    let mk = |id: &str, at: DateTime<Utc>| DocMeta::new(id.into(), DocKind::Note, at);
    let mut meeting = mk("m", t(3, 1));
    meeting.kind = DocKind::Meeting;
    meeting.meeting = Some(MeetingDetails {
        started_at: Some(t(4, 23)),
        ..MeetingDetails::default()
    });
    let docs = vec![
        mk("a", t(3, 23)),
        mk("b", t(4, 2)),
        meeting,
        mk("c", t(1, 12)),
    ];
    let utc = group_by_day(&docs, 0);
    let shape: Vec<(NaiveDate, Vec<&str>)> = utc
        .iter()
        .map(|g| (g.date, g.ids.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        shape,
        vec![
            (
                NaiveDate::from_ymd_opt(2026, 11, 4).unwrap(),
                vec!["m", "b"]
            ),
            (NaiveDate::from_ymd_opt(2026, 11, 3).unwrap(), vec!["a"]),
            (NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), vec!["c"]),
        ]
    );
    let tokyo = group_by_day(&docs, 9 * 60);
    assert_eq!(tokyo[0].date, NaiveDate::from_ymd_opt(2026, 11, 5).unwrap());
    assert_eq!(tokyo[0].ids, vec!["m"]);
    assert_eq!(tokyo[1].ids, vec!["b", "a"]);
    assert_eq!(
        group_by_day(&docs, i32::MAX).len(),
        group_by_day(&docs, 14 * 60).len()
    );
    assert!(group_by_day(&[], 0).is_empty());
}

#[test]
fn search_ranks_titles_notes_and_transcripts() {
    let (_dir, library) = lib();
    let mut titled = library.create(DocKind::Meeting, t(1, 9), 1).unwrap();
    titled.title = "Roadmap planning".into();
    library.save(&titled).unwrap();
    let noted = library.create(DocKind::Note, t(2, 9), 2).unwrap();
    library
        .write_notes(&noted.id, r#"{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Discuss the ROADMAP for Q1"}]}]}"#)
        .unwrap();
    let spoken = library.create(DocKind::Meeting, t(3, 9), 3).unwrap();
    append_jsonl(
        &library.transcript_path(&spoken.id).unwrap(),
        &[LogLine::Upsert {
            utterance: Utterance {
                id: "u1".into(),
                text: "we need a roadmap before launch".into(),
                is_final: true,
                ..Utterance::default()
            },
        }],
    )
    .unwrap();
    let mut trashed = library.create(DocKind::Note, t(4, 9), 4).unwrap();
    trashed.title = "Roadmap draft".into();
    library.save(&trashed).unwrap();
    library.trash(&trashed.id, t(5, 9)).unwrap();
    let mut tagged = library.create(DocKind::Script, t(4, 9), 5).unwrap();
    tagged.tags = vec!["roadmap".into()];
    library.save(&tagged).unwrap();

    let hits = library
        .search("roadmap", &SearchOptions::default())
        .unwrap();
    let order: Vec<(&str, SearchField)> = hits.iter().map(|h| (h.id.as_str(), h.field)).collect();
    assert_eq!(
        order,
        vec![
            (titled.id.as_str(), SearchField::Title),
            (tagged.id.as_str(), SearchField::Title),
            (noted.id.as_str(), SearchField::Notes),
            (spoken.id.as_str(), SearchField::Transcript),
        ]
    );
    assert!(hits[2].snippet.contains("ROADMAP"));
    assert!(hits[3].snippet.contains("roadmap before launch"));

    let meetings = library
        .search(
            "ROADMAP",
            &SearchOptions {
                kind: Some(DocKind::Meeting),
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(meetings.len(), 2);
    let with_trash = library
        .search(
            "roadmap",
            &SearchOptions {
                include_trashed: true,
                limit: 2,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(with_trash.len(), 2);
    assert!(
        library
            .search("  ", &SearchOptions::default())
            .unwrap()
            .is_empty()
    );
    assert!(
        library
            .search("absent", &SearchOptions::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn search_stays_fast_over_thousands() {
    let (_dir, library) = lib();
    for i in 0..2_000u64 {
        let mut doc = DocMeta::new(
            new_id(t(1, 0) + Duration::minutes(i as i64), i),
            if i % 2 == 0 {
                DocKind::Meeting
            } else {
                DocKind::Note
            },
            t(1, 0) + Duration::minutes(i as i64),
        );
        doc.title = format!("Meeting {i}");
        let dir = library.doc_dir(&doc.id).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DOC_FILE), serde_json::to_vec(&doc).unwrap()).unwrap();
    }
    let started = std::time::Instant::now();
    let hits = library
        .search(
            "meeting 1",
            &SearchOptions {
                limit: 20,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(hits.len(), 20);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn caller_supplied_names_are_single_safe_components() {
    let (_dir, library) = lib();
    let note = library.create(DocKind::Note, t(2, 9), 2).unwrap();
    std::fs::create_dir_all(library.attachments_dir(&note.id).unwrap()).unwrap();
    let hostile = [
        "",
        ".",
        "..",
        "../doc.json",
        "..\\doc.json",
        "a/b.png",
        "a\\b.png",
        "/etc/passwd",
        "C:evil.txt",
        "C:\\evil.txt",
        "\\\\server\\share\\x.png",
        "x.png:stream",
        "x.png::$DATA",
        "CON",
        "con.png",
        "Nul.txt",
        "aux",
        "COM1",
        "com9.jpg",
        "LPT1.tar.gz",
        "COM\u{b9}.png",
        "CONIN$",
        "con .png",
        "trailing.",
        "trailing ",
        "pipe|name.png",
        "quote\".png",
        "star*.png",
        "question?.png",
        "angle<.png",
        "tab\t.png",
        "nul\0byte.png",
        ".hidden.png",
    ];
    for name in hostile {
        assert!(
            matches!(
                library.attachment_path(&note.id, name),
                Err(LibraryError::InvalidId(_))
            ),
            "attachment_path accepted {name:?}"
        );
        assert!(
            library.remove_attachment(&note.id, name).is_err(),
            "remove_attachment accepted {name:?}"
        );
        assert!(
            library.audio_file_path(&note.id, name).is_err(),
            "audio_file_path accepted {name:?}"
        );
        assert!(
            library
                .audio_file_path(&note.id, &format!("audio/{name}"))
                .is_err(),
            "audio_file_path accepted audio/{name:?}"
        );
    }
    for name in [
        "photo.png",
        "Screen Shot 2.png",
        "console.png",
        "com10.png",
        "lpt.png",
        "a.b.c.jpg",
    ] {
        let path = library.attachment_path(&note.id, name).unwrap();
        assert_eq!(path, library.attachments_dir(&note.id).unwrap().join(name));
    }
    assert_eq!(
        library
            .audio_file_path(&note.id, "audio/mic-1.wav")
            .unwrap(),
        library.audio_dir(&note.id).unwrap().join("mic-1.wav")
    );
    assert_eq!(
        library
            .audio_file_path(&note.id, "audio\\system.wav")
            .unwrap(),
        library.audio_dir(&note.id).unwrap().join("system.wav")
    );
    assert!(
        library
            .audio_file_path(&note.id, "audio/../doc.json")
            .is_err()
    );
    assert!(library.audio_file_path(&note.id, "other/mic.wav").is_err());

    for id in ["CON", "nul", "com1", "LPT9", "..", "a:b", "C:x"] {
        assert!(!is_valid_id(id), "{id:?}");
        assert!(matches!(
            library.doc_dir(id),
            Err(LibraryError::InvalidId(_))
        ));
        assert!(matches!(library.load(id), Err(LibraryError::InvalidId(_))));
        assert!(library.delete_permanently(id).is_err());
    }

    let reserved = library.add_attachment(&note.id, "CON.png", b"p").unwrap();
    assert_eq!(reserved, "CON_.png");
    let streamed = library
        .add_attachment(&note.id, "C:\\Users\\me\\x.png:stream.png", b"p")
        .unwrap();
    assert_eq!(streamed, "x_png_stream.png");
    let dotted = library.add_attachment(&note.id, "...png", b"p").unwrap();
    assert_eq!(dotted, "image.png");
    for name in library.list_attachments(&note.id).unwrap() {
        assert!(is_plain_file_name(&name), "{name:?}");
    }
}

#[test]
fn search_ranks_every_hit_before_truncating() {
    let (_dir, library) = lib();
    let mut titled = library.create(DocKind::Note, t(1, 9), 1).unwrap();
    titled.title = "Budget review".into();
    library.save(&titled).unwrap();
    let mut newer = Vec::new();
    for i in 0..5u32 {
        let doc = library
            .create(DocKind::Note, t(2 + i, 9), 10 + u64::from(i))
            .unwrap();
        library
            .write_notes(&doc.id, r#"{"type":"text","text":"the budget is tight"}"#)
            .unwrap();
        newer.push(doc.id);
    }
    let hits = library
        .search(
            "budget",
            &SearchOptions {
                limit: 2,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    let got: Vec<(&str, SearchField)> = hits.iter().map(|h| (h.id.as_str(), h.field)).collect();
    assert_eq!(
        got,
        vec![
            (titled.id.as_str(), SearchField::Title),
            (newer[4].as_str(), SearchField::Notes),
        ]
    );

    for limit in 1..=7 {
        let all = library
            .search(
                "budget",
                &SearchOptions {
                    limit: 100,
                    ..SearchOptions::default()
                },
            )
            .unwrap();
        let cut = library
            .search(
                "budget",
                &SearchOptions {
                    limit,
                    ..SearchOptions::default()
                },
            )
            .unwrap();
        assert_eq!(cut, all[..limit.min(all.len())].to_vec(), "limit {limit}");
    }
}

#[test]
fn auto_titles() {
    assert_eq!(
        auto_title_from(&TitleHint {
            event_title: Some("  Weekly   sync "),
            app_name: Some("Zoom"),
            ..TitleHint::default()
        }),
        "Weekly sync"
    );
    assert_eq!(
        auto_title_from(&TitleHint {
            event_title: Some("  "),
            notes_markdown: Some("some text\n\n## Launch plan ##\n# Later"),
            ..TitleHint::default()
        }),
        "Launch plan"
    );
    let start = NaiveDate::from_ymd_opt(2026, 11, 12)
        .unwrap()
        .and_hms_opt(14, 5, 0)
        .unwrap();
    assert_eq!(
        auto_title_from(&TitleHint {
            notes_markdown: Some("#no space\nplain"),
            app_name: Some("Zoom"),
            local_start: Some(start),
            ..TitleHint::default()
        }),
        "Zoom at 14:05"
    );
    assert_eq!(
        auto_title_from(&TitleHint {
            local_start: Some(start),
            ..TitleHint::default()
        }),
        "Meeting at 14:05"
    );
    assert_eq!(auto_title_from(&TitleHint::default()), "Untitled");
    assert_eq!(first_markdown_heading("####### too deep"), None);
}

#[cfg(unix)]
#[test]
fn the_library_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    Library::open(&root).unwrap();
    let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o700,
        "an existing library folder is closed to other users"
    );
}

#[test]
fn a_trash_waits_for_a_meta_update_in_progress_and_both_changes_stay() {
    let (_dir, library) = lib();
    let id = library.create(DocKind::Meeting, t(3, 9), 1).unwrap().id;

    let engine = lock_meta();
    let mut meta = library.load(&id).unwrap();
    let (done_tx, done) = std::sync::mpsc::channel();
    let trash = std::thread::spawn({
        let (library, id) = (library.clone(), id.clone());
        move || {
            library.trash(&id, t(3, 10)).unwrap();
            done_tx.send(()).unwrap();
        }
    });
    assert!(
        done.recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "the trash landed inside another writer's load and save"
    );
    meta.title = "Weekly sync".into();
    library.save(&meta).unwrap();
    drop(engine);
    trash.join().unwrap();

    let meta = library.load(&id).unwrap();
    assert_eq!(meta.title, "Weekly sync");
    assert_eq!(meta.trashed_at, Some(t(3, 10)));
}

/// Records, when the cleanup lets go of its claim on a note, whether that
/// note's audio was already gone and saved as gone.
struct Claim<'a> {
    library: &'a Library,
    id: String,
    seen: &'a std::cell::RefCell<Vec<bool>>,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let gone = !self.library.audio_dir(&self.id).unwrap().exists()
            && self
                .library
                .load(&self.id)
                .unwrap()
                .meeting
                .unwrap()
                .audio
                .is_empty();
        self.seen.borrow_mut().push(gone);
    }
}

#[test]
fn a_cleanup_claim_is_held_until_the_audio_is_gone_and_saved() {
    let (_dir, library) = lib();
    let mut old = library.create(DocKind::Meeting, t(1, 9), 1).unwrap();
    old.meeting.as_mut().unwrap().ended_at = Some(t(1, 10));
    old.meeting.as_mut().unwrap().audio = vec![AudioTrack {
        source: Source::System,
        file: "audio/system.ogg".into(),
        codec: "opus".into(),
        duration_ms: 1_000,
    }];
    library.save(&old).unwrap();
    let audio = library.audio_dir(&old.id).unwrap();
    std::fs::create_dir_all(&audio).unwrap();
    std::fs::write(audio.join("system.ogg"), b"ogg").unwrap();

    let seen = std::cell::RefCell::new(Vec::new());
    let swept = library
        .sweep_audio_claimed(t(10, 9), 7, |meta| {
            Some(Claim {
                library: &library,
                id: meta.id.clone(),
                seen: &seen,
            })
        })
        .unwrap();
    assert_eq!(swept.done, vec![old.id.clone()]);
    assert_eq!(*seen.borrow(), vec![true]);
}

#[test]
fn local_days_follow_each_dates_own_offset() {
    // A zone at UTC+1 in summer and UTC+0 in winter: 23:30 UTC on 9 July is
    // 00:30 on 10 July there, whatever the offset is today.
    let summer_start = Utc.with_ymd_and_hms(2026, 3, 29, 1, 0, 0).unwrap();
    let summer_end = Utc.with_ymd_and_hms(2026, 10, 25, 1, 0, 0).unwrap();
    let day_of = |at: DateTime<Utc>| {
        let offset = if at >= summer_start && at < summer_end {
            60
        } else {
            0
        };
        (at + chrono::Duration::minutes(offset)).date_naive()
    };
    let mk = |id: &str, at: DateTime<Utc>| DocMeta::new(id.into(), DocKind::Note, at);
    let docs = vec![
        mk("july", Utc.with_ymd_and_hms(2026, 7, 9, 23, 30, 0).unwrap()),
        mk("nov", Utc.with_ymd_and_hms(2026, 11, 9, 23, 30, 0).unwrap()),
    ];
    let groups = group_by_local_day(&docs, day_of);
    let shape: Vec<(NaiveDate, Vec<&str>)> = groups
        .iter()
        .map(|g| (g.date, g.ids.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        shape,
        vec![
            (NaiveDate::from_ymd_opt(2026, 11, 9).unwrap(), vec!["nov"]),
            (NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(), vec!["july"]),
        ]
    );
}

#[test]
fn an_unreadable_doc_json_is_recovered_from_its_folder_and_kept_on_save() {
    let (_dir, lib) = lib();
    let made = Utc.with_ymd_and_hms(2026, 11, 18, 21, 54, 2).unwrap() + Duration::milliseconds(519);
    let id = "20261118T215402519Z-0y136b";
    let mut meta = DocMeta::new(id.into(), DocKind::Meeting, made);
    meta.title = "Weekly sync".into();
    lib.save(&meta).unwrap();
    let dir = lib.doc_dir(id).unwrap();
    fs::write(lib.transcript_path(id).unwrap(), "{\"op\":\"upsert\"}\n").unwrap();
    fs::create_dir_all(dir.join(AUDIO_DIR)).unwrap();
    fs::write(dir.join(AUDIO_DIR).join("you.ogg"), b"x").unwrap();
    fs::write(dir.join(AUDIO_DIR).join("others.ogg"), b"x").unwrap();

    for damage in [
        b"{\"id\": \"2026".to_vec(),
        Vec::new(),
        vec![0xff, 0xfe, 0x00, 0x13],
    ] {
        fs::write(dir.join(DOC_FILE), &damage).unwrap();
        assert!(matches!(lib.load(id), Err(LibraryError::Json(_))));
        let recovered = lib.load_or_recover(id).unwrap();
        assert_eq!(recovered.kind, DocKind::Meeting);
        assert_eq!(recovered.created_at, made);
        assert_eq!(recovered.extra.get(DAMAGED_KEY), Some(&Value::Bool(true)));
        let meeting = recovered.meeting.as_ref().unwrap();
        assert_eq!(meeting.started_at, Some(made));
        assert!(meeting.transcript_chars > 0);
        let files: Vec<(&str, Source)> = meeting
            .audio
            .iter()
            .map(|a| (a.file.as_str(), a.source))
            .collect();
        assert_eq!(
            files,
            vec![
                ("audio/others.ogg", Source::System),
                ("audio/you.ogg", Source::Mic)
            ]
        );
    }

    // The first save keeps what could not be read and writes clean details.
    let mut recovered = lib.load_or_recover(id).unwrap();
    recovered.title = "Renamed".into();
    lib.save(&recovered).unwrap();
    assert_eq!(
        fs::read(dir.join(DAMAGED_DOC_FILE)).unwrap(),
        vec![0xff, 0xfe, 0x00, 0x13]
    );
    let saved = lib.load(id).unwrap();
    assert_eq!(saved.title, "Renamed");
    assert!(!saved.extra.contains_key(DAMAGED_KEY));
}

#[test]
fn a_recovered_meeting_keeps_its_summary() {
    let (_dir, lib) = lib();
    let made = Utc.with_ymd_and_hms(2026, 11, 18, 21, 54, 2).unwrap();
    let id = "20261118T215402000Z-0y136c";
    let mut meta = DocMeta::new(id.into(), DocKind::Meeting, made);
    meta.meeting.as_mut().unwrap().has_enhanced = true;
    lib.save(&meta).unwrap();
    fs::write(lib.transcript_path(id).unwrap(), "{\"op\":\"upsert\"}\n").unwrap();
    lib.write_enhanced(id, "{\"blocks\":[]}").unwrap();
    let dir = lib.doc_dir(id).unwrap();
    fs::write(dir.join(DOC_FILE), b"{\"id\": \"2026").unwrap();

    let mut recovered = lib.load_or_recover(id).unwrap();
    assert!(recovered.meeting.as_ref().unwrap().has_enhanced);
    recovered.title = "Renamed".into();
    lib.save(&recovered).unwrap();
    assert!(
        lib.load(id).unwrap().meeting.unwrap().has_enhanced,
        "the clean details written on save still show the summary"
    );

    // A summary but no speech or kept audio is still a meeting with a summary.
    fs::remove_file(lib.transcript_path(id).unwrap()).unwrap();
    fs::write(dir.join(DOC_FILE), b"").unwrap();
    let summary_only = lib.load_or_recover(id).unwrap();
    assert_eq!(summary_only.kind, DocKind::Meeting);
    assert!(summary_only.meeting.unwrap().has_enhanced);

    fs::write(lib.transcript_path(id).unwrap(), "{\"op\":\"upsert\"}\n").unwrap();
    fs::remove_file(dir.join(ENHANCED_FILE)).unwrap();
    fs::write(dir.join(DOC_FILE), b"").unwrap();
    let without = lib.load_or_recover(id).unwrap();
    assert!(!without.meeting.unwrap().has_enhanced);
}

#[test]
fn a_missing_or_unrecoverable_doc_is_still_not_found() {
    let (_dir, lib) = lib();
    let id = "20261118T215402519Z-0y136b";
    fs::create_dir_all(lib.doc_dir(id).unwrap()).unwrap();
    assert!(matches!(
        lib.load_or_recover(id),
        Err(LibraryError::NotFound(_))
    ));
    // A folder without a time in its name still recovers, as a note.
    let odd = "imported-note";
    let dir = lib.doc_dir(odd).unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(DOC_FILE), "nope").unwrap();
    let recovered = lib.load_or_recover(odd).unwrap();
    assert_eq!(recovered.kind, DocKind::Note);
    assert!(recovered.meeting.is_none());
}

struct TestRng(u64);

impl TestRng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next() >> 16) as usize % bound
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    fn words(&mut self, base: usize, extra: usize) -> String {
        let count = base + self.below(extra);
        random_text(self, count)
    }
}

const VOCAB: &[&str] = &[
    "roadmap",
    "Roadmap",
    "ROADMAP",
    "José",
    "jose",
    "Straße",
    "strasse",
    "STRASSE",
    "Cafe\u{301}",
    "café",
    "Łódź",
    "lodz",
    "İstanbul",
    "istanbul",
    "budget",
    "Q1",
    "launch",
    "planning",
    "meeting",
    "weekly",
    "sync",
    "東京",
    "ミーティング",
    "naïve",
    "naive",
    "über",
    "uber",
    "action item",
    "\"quoted\"",
    "under_score",
    "hyphen-word",
    "the",
    "and",
    "of",
    "x",
    "z",
    "ß",
    "ss",
];

fn random_text(rng: &mut TestRng, words: usize) -> String {
    let mut out = String::new();
    for index in 0..words {
        if index > 0 {
            out.push(if rng.below(7) == 0 { '\n' } else { ' ' });
        }
        out.push_str(rng.pick(VOCAB));
    }
    out
}

fn random_notes(rng: &mut TestRng) -> String {
    let mut paragraphs = Vec::new();
    for _ in 0..(2 + rng.below(6)) {
        let mut content = Vec::new();
        for _ in 0..(1 + rng.below(4)) {
            match rng.below(5) {
                0 => content.push(serde_json::json!({"type":"text","text": rng.words(2, 8)})),
                1 => content.push(serde_json::json!({"type":"paragraph","content":[{"type":"text","text": rng.words(3, 10)}]})),
                2 => content.push(serde_json::json!({"markdown": rng.words(2, 6), "ignore": random_text(rng, 3)})),
                3 => content.push(serde_json::json!({"title": rng.words(1, 4), "plain": random_text(rng, 2)})),
                _ => content.push(serde_json::json!({"nested": [random_text(rng, 2), {"content": random_text(rng, 3)}]})),
            }
        }
        paragraphs.push(content);
    }
    if rng.below(6) == 0 {
        serde_json::json!(random_text(rng, 4)).to_string()
    } else {
        serde_json::json!({"type": "doc", "content": paragraphs, "md": random_text(rng, 3)})
            .to_string()
    }
}

fn raw_transcript(rng: &mut TestRng) -> String {
    let mut out = String::new();
    for line_index in 0..(3 + rng.below(10)) {
        let line = match rng.below(9) {
            0 => "{ not json".to_string(),
            1 => serde_json::json!({"op": "delete", "ids": ["u"]}).to_string(),
            2 => serde_json::json!({"text": rng.words(2, 5)}).to_string(),
            3 => serde_json::json!({"utterance": {"id": "u", "text": 7}}).to_string(),
            _ => serde_json::json!({
                "op": "upsert",
                "utterance": {
                    "id": format!("u{line_index}"),
                    "text": rng.words(2, 8)
                }
            })
            .to_string(),
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn reference_search(library: &Library, query: &str, options: &SearchOptions) -> Vec<SearchHit> {
    let needle = crate::text::fold_query(query);
    library
        .search_scan(&needle, options, &|| false, &mut SearchMetrics::default())
        .unwrap()
}

fn assert_matches_reference(
    library: &Library,
    query: &str,
    options: &SearchOptions,
    context: &str,
) -> SearchMetrics {
    let (indexed, metrics) = library
        .search_with_metrics(query, options)
        .unwrap_or_else(|error| panic!("{context}: indexed search failed: {error}"));
    let reference = reference_search(library, query, options);
    assert_eq!(
        indexed, reference,
        "{context}: query={query:?} options={options:?}"
    );
    metrics
}

fn assert_indexed_matches_reference(
    library: &Library,
    query: &str,
    options: &SearchOptions,
    context: &str,
) {
    let metrics = assert_matches_reference(library, query, options, context);
    assert!(
        !crate::text::fold_query(query).is_empty() && options.limit > 0,
        "unexpected empty indexed check"
    );
    assert!(
        metrics.indexed,
        "{context}: expected indexed path for query={query:?}"
    );
}

fn random_queries(rng: &mut TestRng) -> Vec<String> {
    let mut queries = vec![
        String::new(),
        "   ".to_string(),
        "roadmap".to_string(),
        "ROADMAP".to_string(),
        "Road".to_string(),
        "s".to_string(),
        "ss".to_string(),
        "ß".to_string(),
        "strasse".to_string(),
        "Straße".to_string(),
        "jose alvarez".to_string(),
        "josé".to_string(),
        "Cafe".to_string(),
        "cafe\u{301}".to_string(),
        "istanbul".to_string(),
        "İstanbul".to_string(),
        "lodz".to_string(),
        "Łódź".to_string(),
        "\"quoted\"".to_string(),
        "quoted".to_string(),
        "Q1".to_string(),
        "q1".to_string(),
        "z".to_string(),
        "zzzz".to_string(),
        "東京".to_string(),
        "ミーティング".to_string(),
        "meeting 1".to_string(),
        "under_score".to_string(),
        "hyphen-word".to_string(),
        "action item".to_string(),
        "absent-token".to_string(),
        "  roadmap  ".to_string(),
    ];
    for _ in 0..110 {
        let kind = rng.below(8);
        let query = match kind {
            0 => (*rng.pick(VOCAB)).to_string(),
            1 => {
                let word = *rng.pick(VOCAB);
                let chars: Vec<char> = word.chars().collect();
                let len = 1 + rng.below(chars.len().min(5));
                let start = rng.below(chars.len().saturating_sub(len) + 1);
                chars[start..start + len].iter().collect()
            }
            2 => format!("{} {}", rng.pick(VOCAB), rng.pick(VOCAB)),
            3 => {
                let word = *rng.pick(VOCAB);
                word.to_uppercase()
            }
            4 => {
                let word = *rng.pick(VOCAB);
                word.chars().take(1).collect::<String>()
                    + &word.chars().skip(1).collect::<String>().to_lowercase()
            }
            5 => format!("{}:{}", rng.pick(VOCAB), rng.below(10)),
            6 => {
                let len = 1 + rng.below(4);
                (0..len)
                    .map(|_| char::from(b'a' + rng.below(26) as u8))
                    .collect()
            }
            _ => {
                let word = *rng.pick(VOCAB);
                format!("{} {}", word, rng.below(100))
            }
        };
        queries.push(query);
    }
    queries
}

#[test]
fn differential_search_matches_reference_across_random_corpus() {
    let (_dir, library) = lib();
    let mut rng = TestRng(0x5eed_1234_abcd_9876);
    let mut docs = Vec::new();
    for index in 0..48u64 {
        let kind = match rng.below(3) {
            0 => DocKind::Meeting,
            1 => DocKind::Note,
            _ => DocKind::Plan,
        };
        let created =
            t(1, 0) + Duration::minutes(index as i64) + Duration::seconds(rng.below(50) as i64);
        let mut meta = library.create(kind, created, 100 + index).unwrap();
        meta.title = match rng.below(8) {
            0 => String::new(),
            1 => format!("{} {}", rng.pick(VOCAB), rng.pick(VOCAB)),
            2 => format!("{} Planning", rng.pick(VOCAB)),
            _ => rng.words(1, 4),
        };
        meta.tags = (0..rng.below(4))
            .map(|_| (*rng.pick(VOCAB)).to_string())
            .collect();
        meta.pinned = rng.below(5) == 0;
        library.save(&meta).unwrap();
        if rng.below(7) != 0 {
            let notes = random_notes(&mut rng);
            library.write_notes(&meta.id, &notes).unwrap();
        }
        if meta.kind == DocKind::Meeting && rng.below(8) != 0 {
            std::fs::write(
                library.transcript_path(&meta.id).unwrap(),
                raw_transcript(&mut rng),
            )
            .unwrap();
        }
        if rng.below(9) == 0 {
            library.trash(&meta.id, t(20, 1)).unwrap();
        }
        docs.push(meta);
    }
    library.refresh().unwrap();
    assert!(library.wait_for_index(std::time::Duration::from_secs(30)));
    let mut options = vec![
        SearchOptions::default(),
        SearchOptions {
            kind: Some(DocKind::Meeting),
            include_trashed: true,
            limit: 7,
        },
        SearchOptions {
            include_trashed: true,
            limit: 2,
            ..SearchOptions::default()
        },
        SearchOptions {
            kind: Some(DocKind::Note),
            include_trashed: false,
            limit: 100,
        },
        SearchOptions {
            include_trashed: true,
            limit: 1,
            ..SearchOptions::default()
        },
    ];
    let queries = random_queries(&mut rng);
    for query in &queries {
        if rng.below(4) == 0 {
            let kind = match rng.below(4) {
                0 => Some(DocKind::Meeting),
                1 => Some(DocKind::Note),
                2 => Some(DocKind::Plan),
                _ => None,
            };
            options.push(SearchOptions {
                kind,
                include_trashed: rng.below(2) == 0,
                limit: 1 + rng.below(60),
            });
        }
        for options in &options {
            if crate::text::fold_query(query).is_empty() {
                assert_matches_reference(&library, query, options, "differential");
            } else {
                assert_indexed_matches_reference(&library, query, options, "differential");
            }
        }
    }
    let _ = docs;
}

#[test]
fn cached_fold_matches_find_ci_exactly() {
    let mut texts = vec![
        String::new(),
        "plain text".to_string(),
        "Straße".to_string(),
        "STRASSE".to_string(),
        "Treffen in der Straße".to_string(),
        "Cafe\u{301} au lait".to_string(),
        "Cafe\u{301}\u{302}b".to_string(),
        "Notes from İstanbul".to_string(),
        "Łódź office".to_string(),
        "週次 ミーティング".to_string(),
        "a\u{301}\u{302}b".to_string(),
        "\u{130}x".to_string(),
        "🚀 launch é".to_string(),
        "ß\u{301}ss".to_string(),
    ];
    let mut rng = TestRng(0xface_b00c_1234_5678);
    let alphabet = [
        'a', 'A', 'e', 'E', 'é', '\u{301}', '\u{302}', 'ß', 'ẞ', 'İ', 'ı', 'Ł', 'ł', 'Σ', 'ς', 'ﬁ',
        '日', ' ', '-', 'x',
    ];
    for _ in 0..80 {
        let len = rng.below(18);
        let text: String = (0..len).map(|_| *rng.pick(&alphabet)).collect();
        texts.push(text);
    }
    for text in &texts {
        let cache = cache::TextCache::from_text(text);
        let mut needles: Vec<Vec<char>> = Vec::new();
        for query in [
            "", "a", "s", "ss", "strasse", "straße", "cafe", "e", "i", "l", "x", " ", "日", "Σ",
            "ﬁ", "a\u{301}",
        ] {
            needles.push(crate::text::fold_query(query));
        }
        let chars: Vec<char> = text.chars().collect();
        for start in 0..chars.len() {
            for len in 1..=(chars.len() - start).min(4) {
                let sub: String = chars[start..start + len].iter().collect();
                needles.push(crate::text::fold_query(&sub));
                needles.push(chars[start..start + len].to_vec());
            }
        }
        for _ in 0..12 {
            let len = rng.below(4);
            needles.push(
                (0..len)
                    .map(|_| *rng.pick(&alphabet))
                    .collect::<Vec<char>>(),
            );
        }
        for needle in needles {
            assert_eq!(
                cache.find(&needle),
                crate::text::find_ci(text, &needle),
                "text={text:?} needle={needle:?}"
            );
        }
    }
}

#[test]
fn incremental_updates_and_external_sweep_keep_search_exact() {
    let (dir, library) = lib();
    let root = library.root().to_path_buf();
    let mut note = library.create(DocKind::Note, t(1, 9), 1).unwrap();
    note.title = "Quarterly roadmap".into();
    note.tags = vec!["planning".into()];
    library.save(&note).unwrap();
    library
        .write_notes(
            &note.id,
            r#"{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"First budget draft"}]}]}"#,
        )
        .unwrap();
    let mut meeting = library.create(DocKind::Meeting, t(2, 9), 2).unwrap();
    meeting.title = "Weekly sync".into();
    library.save(&meeting).unwrap();
    append_jsonl(
        &library.transcript_path(&meeting.id).unwrap(),
        &[LogLine::Upsert {
            utterance: Utterance {
                id: "u1".into(),
                text: "we discussed the launch timeline".into(),
                is_final: true,
                ..Utterance::default()
            },
        }],
    )
    .unwrap();
    assert!(library.wait_for_index(std::time::Duration::from_secs(30)));
    let default = SearchOptions::default();
    assert_indexed_matches_reference(&library, "roadmap", &default, "baseline");
    assert_indexed_matches_reference(&library, "budget", &default, "baseline notes");
    assert_indexed_matches_reference(&library, "launch", &default, "baseline transcript");

    library
        .write_notes(
            &note.id,
            r#"{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Second capital allocation"}]}]}"#,
        )
        .unwrap();
    assert_indexed_matches_reference(&library, "capital", &default, "notes edit new term");
    assert_indexed_matches_reference(&library, "budget", &default, "notes edit old term");
    assert_indexed_matches_reference(&library, "roadmap", &default, "notes edit title");

    append_jsonl(
        &library.transcript_path(&meeting.id).unwrap(),
        &[LogLine::Upsert {
            utterance: Utterance {
                id: "u2".into(),
                text: "josé will own the Straße migration".into(),
                is_final: true,
                ..Utterance::default()
            },
        }],
    )
    .unwrap();
    assert_indexed_matches_reference(&library, "migration", &default, "transcript append");
    assert_indexed_matches_reference(&library, "strasse", &default, "transcript append folded");
    assert_indexed_matches_reference(&library, "launch", &default, "transcript old line");

    note.title = "Capital review".into();
    note.tags = vec!["finance".into(), "roadmap".into()];
    library.save(&note).unwrap();
    assert_indexed_matches_reference(&library, "capital review", &default, "rename");
    assert_indexed_matches_reference(&library, "finance", &default, "tag change");

    library.trash(&meeting.id, t(3, 9)).unwrap();
    assert_indexed_matches_reference(&library, "weekly", &default, "trash excludes");
    let with_trash = SearchOptions {
        include_trashed: true,
        ..SearchOptions::default()
    };
    assert_indexed_matches_reference(&library, "weekly", &with_trash, "trash includes");
    let meetings = SearchOptions {
        kind: Some(DocKind::Meeting),
        include_trashed: true,
        ..SearchOptions::default()
    };
    assert_indexed_matches_reference(&library, "launch", &meetings, "kind filter");
    library.restore(&meeting.id).unwrap();
    assert_indexed_matches_reference(&library, "weekly", &default, "restore");

    std::fs::write(
        library.doc_dir(&note.id).unwrap().join(NOTES_FILE),
        r#"{"type":"doc","content":[{"type":"text","text":"External zebra addendum"}]}"#,
    )
    .unwrap();
    library.refresh().unwrap();
    assert_indexed_matches_reference(&library, "zebra", &default, "external notes edit");

    std::fs::write(
        library.transcript_path(&meeting.id).unwrap(),
        "{\"utterance\":{\"text\":\"external nebula mention\"}}\n",
    )
    .unwrap();
    library.refresh().unwrap();
    assert_indexed_matches_reference(&library, "nebula", &default, "external transcript rewrite");
    assert_indexed_matches_reference(&library, "launch", &default, "external transcript removed");

    let mut meta = library.load(&note.id).unwrap();
    meta.title = "External comet title".into();
    std::fs::write(
        library.doc_dir(&note.id).unwrap().join(DOC_FILE),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    library.refresh().unwrap();
    assert_indexed_matches_reference(&library, "comet", &default, "external doc.json edit");
    assert_indexed_matches_reference(&library, "roadmap", &default, "external doc.json old title");

    let external_id = "20261120T100000000Z-ext001";
    let external_dir = root.join(external_id);
    std::fs::create_dir_all(&external_dir).unwrap();
    let external = DocMeta::new(external_id.to_string(), DocKind::Note, t(20, 10));
    let mut external = external;
    external.title = "External quasar document".into();
    std::fs::write(
        external_dir.join(DOC_FILE),
        serde_json::to_vec_pretty(&external).unwrap(),
    )
    .unwrap();
    assert_indexed_matches_reference(&library, "quasar", &default, "external new dir");
    std::fs::remove_dir_all(&external_dir).unwrap();
    assert_indexed_matches_reference(&library, "quasar", &default, "external deleted dir");

    let cache_path = library
        .doc_dir(&note.id)
        .unwrap()
        .join(".search/notes.cache");
    assert!(cache_path.exists());
    std::fs::write(&cache_path, b"corrupted sidecar").unwrap();
    assert_indexed_matches_reference(&library, "external zebra", &default, "corrupt sidecar");
    assert_ne!(std::fs::read(&cache_path).unwrap(), b"corrupted sidecar");

    library.delete_permanently(&meeting.id).unwrap();
    assert_indexed_matches_reference(&library, "weekly", &default, "delete");
    assert_indexed_matches_reference(&library, "nebula", &default, "delete transcript");
    assert_indexed_matches_reference(&library, "roadmap", &default, "delete keeps others");
    let listed = library.list(&ListFilter::default()).unwrap();
    assert_eq!(listed.docs.len(), 1);
    assert_eq!(listed.docs[0].id, note.id);

    drop(library);
    std::fs::write(root.join(".search-index"), b"not an index at all").unwrap();
    let reopened = Library::open(&root).unwrap();
    let fallback_metrics =
        assert_matches_reference(&reopened, "roadmap", &default, "corrupt index fallback");
    assert!(!fallback_metrics.indexed || reopened.index_ready());
    assert!(reopened.wait_for_index(std::time::Duration::from_secs(30)));
    assert_indexed_matches_reference(&reopened, "roadmap", &default, "corrupt index rebuilt");
    assert_indexed_matches_reference(
        &reopened,
        "capital",
        &default,
        "corrupt index rebuilt notes",
    );
    drop(reopened);

    std::fs::write(root.join(".search-catalog"), b"corrupt catalog").unwrap();
    let recovered = Library::open(&root).unwrap();
    let listed = recovered.list(&ListFilter::default()).unwrap();
    assert_eq!(listed.docs.len(), 1);
    assert_eq!(listed.docs[0].id, note.id);
    assert!(recovered.wait_for_index(std::time::Duration::from_secs(30)));
    assert_indexed_matches_reference(&recovered, "capital review", &default, "rebuilt catalog");
    let _ = dir;
}

#[test]
fn listing_persists_broken_entries_and_reopen_matches_scan() {
    let (dir, library) = lib();
    let note = library.create(DocKind::Note, t(1, 9), 1).unwrap();
    let root = library.root().to_path_buf();
    std::fs::create_dir_all(root.join("broken-json")).unwrap();
    std::fs::write(root.join("broken-json").join(DOC_FILE), "{ nope").unwrap();
    std::fs::create_dir_all(root.join("empty-folder")).unwrap();
    let listing = library.list(&ListFilter::default()).unwrap();
    assert_eq!(listing.docs.len(), 1);
    assert_eq!(listing.docs[0].id, note.id);
    let broken: Vec<&str> = listing.broken.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(broken, vec!["broken-json", "empty-folder"]);
    drop(library);
    let reopened = Library::open(&root).unwrap();
    let again = reopened.list(&ListFilter::default()).unwrap();
    assert_eq!(again.docs, listing.docs);
    assert_eq!(again.broken, listing.broken);
    let _ = dir;
}

#[test]
fn search_cancellation_stops_loops() {
    let (_dir, library) = lib();
    for i in 0..30u64 {
        let mut meta = library
            .create(DocKind::Note, t(1, 0) + Duration::minutes(i as i64), i)
            .unwrap();
        meta.title = format!("Cancellation document {i}");
        library.save(&meta).unwrap();
        library
            .write_notes(&meta.id, r#"{"type":"text","text":"needle in every note"}"#)
            .unwrap();
    }
    assert!(library.wait_for_index(std::time::Duration::from_secs(30)));
    let options = SearchOptions::default();
    assert!(
        library
            .search_with_cancel("needle", &options, || true)
            .unwrap()
            .is_empty()
    );
    let calls = std::cell::Cell::new(0usize);
    let result = library
        .search_with_cancel("needle", &options, || {
            let next = calls.get() + 1;
            calls.set(next);
            next > 2
        })
        .unwrap();
    assert!(result.is_empty());
    assert!(
        calls.get() < 10,
        "cancellation stopped early: {}",
        calls.get()
    );
    let scan_calls = std::cell::Cell::new(0usize);
    let needle = crate::text::fold_query("needle");
    let scan = library
        .search_scan(
            &needle,
            &options,
            &|| {
                let next = scan_calls.get() + 1;
                scan_calls.set(next);
                next > 2
            },
            &mut SearchMetrics::default(),
        )
        .unwrap();
    assert!(scan.is_empty());
    assert!(
        scan_calls.get() < 10,
        "scan cancellation stopped early: {}",
        scan_calls.get()
    );
    let ready = library.search("needle", &options).unwrap();
    assert!(!ready.is_empty());
}

#[derive(Default)]
struct LegacyMetrics {
    doc_json_parsed: usize,
    notes_parsed: usize,
    transcript_lines_parsed: usize,
    bytes_read: u64,
}

fn legacy_search_doc(
    root: &std::path::Path,
    meta: &DocMeta,
    needle: &[char],
    floor: Option<u32>,
    metrics: &mut LegacyMetrics,
) -> Option<SearchHit> {
    let wanted = |score: u32| floor.is_none_or(|floor| score > floor);
    let hit = |field, score, text: &str, (start, end): (usize, usize)| SearchHit {
        id: meta.id.clone(),
        kind: meta.kind.clone(),
        title: meta.title.clone(),
        field,
        snippet: snippet(text, start, end, 40),
        score,
        sort_time: meta.sort_time(),
    };
    if wanted(TITLE_SCORE)
        && let Some(range) = find_ci(&meta.title, needle)
    {
        let score = if range.0 == 0 {
            BEST_SCORE
        } else {
            TITLE_SCORE
        };
        if wanted(score) {
            return Some(hit(SearchField::Title, score, &meta.title, range));
        }
    }
    if wanted(TAG_SCORE) {
        for tag in &meta.tags {
            if let Some(range) = find_ci(tag, needle) {
                return Some(hit(SearchField::Title, TAG_SCORE, tag, range));
            }
        }
    }
    if wanted(NOTES_SCORE) {
        let path = root.join(&meta.id).join(NOTES_FILE);
        if let Ok(notes) = std::fs::read_to_string(&path) {
            metrics.bytes_read += notes.len() as u64;
            metrics.notes_parsed += 1;
            let text = notes_text(&notes);
            if let Some(range) = find_ci(&text, needle) {
                return Some(hit(SearchField::Notes, NOTES_SCORE, &text, range));
            }
        }
    }
    if wanted(TRANSCRIPT_SCORE) && meta.kind == DocKind::Meeting {
        let path = root.join(&meta.id).join(TRANSCRIPT_FILE);
        let Ok(file) = std::fs::File::open(path) else {
            return None;
        };
        for chunk in std::io::BufReader::new(file)
            .split(b'\n')
            .map_while(|chunk| chunk.ok())
        {
            metrics.bytes_read += chunk.len() as u64 + 1;
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&chunk) else {
                continue;
            };
            metrics.transcript_lines_parsed += 1;
            let text = value
                .pointer("/utterance/text")
                .or_else(|| value.get("text"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if let Some(range) = find_ci(text, needle) {
                return Some(hit(SearchField::Transcript, TRANSCRIPT_SCORE, text, range));
            }
        }
    }
    None
}

fn legacy_search(
    root: &std::path::Path,
    query: &str,
    options: &SearchOptions,
) -> (Vec<SearchHit>, LegacyMetrics) {
    let needle = crate::text::fold_query(query);
    let mut metrics = LegacyMetrics::default();
    if needle.is_empty() || options.limit == 0 {
        return (Vec::new(), metrics);
    }
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_valid_id(name))
        .collect();
    names.sort();
    let mut docs: Vec<DocMeta> = Vec::new();
    for name in names {
        let Ok(bytes) = std::fs::read(root.join(&name).join(DOC_FILE)) else {
            continue;
        };
        metrics.bytes_read += bytes.len() as u64;
        metrics.doc_json_parsed += 1;
        let Ok(mut meta) = serde_json::from_slice::<DocMeta>(&bytes) else {
            continue;
        };
        meta.id = name;
        if options.kind.as_ref().is_some_and(|kind| *kind != meta.kind) {
            continue;
        }
        if !options.include_trashed && meta.is_trashed() {
            continue;
        }
        docs.push(meta);
    }
    docs.sort_by(|a, b| b.sort_time().cmp(&a.sort_time()).then(b.id.cmp(&a.id)));
    let mut kept: std::collections::BinaryHeap<Reverse<Ranked>> =
        std::collections::BinaryHeap::new();
    for meta in docs {
        let floor = (kept.len() >= options.limit)
            .then(|| kept.peek().map(|worst| worst.0.0.score))
            .flatten();
        if floor.is_some_and(|floor| floor >= BEST_SCORE) {
            break;
        }
        if let Some(hit) = legacy_search_doc(root, &meta, &needle, floor, &mut metrics) {
            kept.push(Reverse(Ranked(hit)));
            if kept.len() > options.limit {
                kept.pop();
            }
        }
    }
    let mut hits: Vec<SearchHit> = kept.into_iter().map(|ranked| ranked.0.0).collect();
    hits.sort_by(|a, b| rank(b, a));
    (hits, metrics)
}

fn bench_vocab() -> Vec<String> {
    let mut words: Vec<String> = [
        "the",
        "and",
        "of",
        "to",
        "in",
        "for",
        "with",
        "on",
        "that",
        "we",
        "roadmap",
        "budget",
        "launch",
        "meeting",
        "notes",
        "action",
        "item",
        "review",
        "weekly",
        "status",
        "owner",
        "decision",
        "deadline",
        "customer",
        "product",
        "team",
        "release",
        "design",
        "engineer",
        "research",
        "feedback",
        "market",
        "growth",
        "pricing",
        "metrics",
        "revenue",
        "cost",
        "hire",
        "schedule",
        "demo",
        "prototype",
        "testing",
        "rollout",
        "support",
        "incident",
        "quality",
        "scope",
        "risk",
        "draft",
        "proposal",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let onsets = [
        "b", "c", "d", "f", "g", "h", "j", "k", "l", "m", "n", "p", "r", "s", "t", "v", "w", "z",
        "st", "tr", "br", "ch", "sh", "gr", "fl", "dr", "cl", "pl", "sp", "cr",
    ];
    let vowels = ["a", "e", "i", "o", "u", "ai", "ea", "io", "ou", "ia", "au"];
    let codas = [
        "", "n", "r", "t", "s", "l", "m", "d", "ck", "nt", "st", "ng", "le", "er", "al", "en",
    ];
    let mut rng = TestRng(0x0bad_c0de_1357_9bdf);
    while words.len() < 1_600 {
        let syllables = 1 + rng.below(2);
        let mut word = String::new();
        for _ in 0..syllables {
            word.push_str(rng.pick(&onsets));
            word.push_str(rng.pick(&vowels));
        }
        word.push_str(rng.pick(&codas));
        if word.len() >= 4 && !words.contains(&word) {
            words.push(word);
        }
    }
    words
}

fn bench_pick_word<'a>(rng: &mut TestRng, vocab: &'a [String]) -> &'a str {
    let bucket = rng.below(100);
    let index = if bucket < 45 {
        rng.below(40)
    } else if bucket < 75 {
        rng.below(350)
    } else {
        rng.below(vocab.len())
    };
    &vocab[index]
}

fn bench_text(
    rng: &mut TestRng,
    target_bytes: usize,
    special: &[&str],
    vocab: &[String],
) -> String {
    let mut out = String::with_capacity(target_bytes + 64);
    for token in special {
        out.push_str(token);
        out.push(' ');
    }
    let mut word_index = 0usize;
    while out.len() < target_bytes {
        out.push_str(bench_pick_word(rng, vocab));
        word_index += 1;
        if word_index.is_multiple_of(17) {
            out.push_str(". ");
        } else {
            out.push(' ');
        }
    }
    out
}

fn bench_transcript(
    rng: &mut TestRng,
    target_bytes: usize,
    special: &[&str],
    vocab: &[String],
) -> String {
    let mut out = String::with_capacity(target_bytes + 256);
    let mut line = 0usize;
    let mut special_index = 0usize;
    while out.len() < target_bytes {
        let text = if let Some(token) = special.get(special_index).filter(|_| line % 5 == 2) {
            special_index += 1;
            let split = rng.below(3);
            if split == 0 && token.len() > 3 {
                format!(
                    "{} {} {}",
                    token.get(..3).unwrap_or(token),
                    token.get(3..).unwrap_or(""),
                    bench_text(rng, 80, &[], vocab)
                )
            } else {
                format!("{} {}", token, bench_text(rng, 80, &[], vocab))
            }
        } else {
            let size = 70 + rng.below(90);
            bench_text(rng, size, &[], vocab)
        };
        out.push_str(
            &serde_json::json!({
                "op": "upsert",
                "utterance": {"id": format!("u{line}"), "text": text}
            })
            .to_string(),
        );
        out.push('\n');
        line += 1;
    }
    out
}

#[test]
#[ignore = "benchmark: 5000-doc search index"]
fn search_index_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("documents");
    std::fs::create_dir_all(&root).unwrap();
    let generation_start = std::time::Instant::now();
    let mut rng = TestRng(0x1234_5678_9abc_def0);
    let vocab = bench_vocab();
    let mut corpus_bytes = 0u64;
    for i in 0..5_000u64 {
        let is_note = i % 2 == 0;
        let kind = if is_note {
            DocKind::Note
        } else {
            DocKind::Meeting
        };
        let created = t(1, 0) + Duration::minutes(i as i64);
        let mut meta = DocMeta::new(new_id(created, i), kind, created);
        let first_word = bench_pick_word(&mut rng, &vocab).to_string();
        let second_word = bench_pick_word(&mut rng, &vocab).to_string();
        meta.title = if i == 4_998 {
            "Quasar follow-up".to_string()
        } else {
            format!("{first_word} {second_word} {i}")
        };
        meta.tags = if i % 31 == 0 {
            vec!["planning".to_string(), "roadmap".to_string()]
        } else {
            vec![first_word]
        };
        let doc_dir = root.join(&meta.id);
        std::fs::create_dir_all(&doc_dir).unwrap();
        let doc_bytes = serde_json::to_vec(&meta).unwrap();
        corpus_bytes += doc_bytes.len() as u64;
        std::fs::write(doc_dir.join(DOC_FILE), doc_bytes).unwrap();
        if is_note {
            let target = 10_000 + ((i as usize * 7919) % 50_001);
            let mut specials: Vec<&str> = Vec::new();
            if i == 18 || i == 2_400 {
                specials.push("quasar");
            }
            if i == 42 || i == 1_200 || i == 3_600 {
                specials.push("José Álvarez");
            }
            if i == 78 || i == 1_600 || i == 3_400 {
                specials.push("Straße");
            }
            if i == 300 || i == 1_500 || i == 3_200 || i == 4_200 {
                specials.push("quarterly planning sync");
            }
            if i == 500 || i == 1_100 || i == 2_200 {
                specials.push("Q1");
            }
            let text = bench_text(&mut rng, target, &specials, &vocab);
            let encoded = serde_json::to_string(&text).unwrap();
            let notes = format!(
                r#"{{"type":"doc","content":[{{"type":"paragraph","content":[{{"type":"text","text":{encoded}}}]}}]}}"#
            );
            corpus_bytes += notes.len() as u64;
            std::fs::write(doc_dir.join(NOTES_FILE), notes).unwrap();
        } else {
            let target = 20_000 + ((i as usize * 6151) % 20_001);
            let mut specials: Vec<&str> = Vec::new();
            if i == 23 || i == 2_099 {
                specials.push("zephyr");
            }
            if i == 777 || i == 1_501 || i == 3_501 {
                specials.push("José Álvarez");
            }
            if i == 1_001 || i == 1_701 || i == 3_301 {
                specials.push("Straße");
            }
            if i == 301 || i == 1_201 || i == 2_001 || i == 4_001 {
                specials.push("quarterly planning sync");
            }
            if i == 401 || i == 901 || i == 2_501 {
                specials.push("Q1");
            }
            let transcript = bench_transcript(&mut rng, target, &specials, &vocab);
            corpus_bytes += transcript.len() as u64;
            std::fs::write(doc_dir.join(TRANSCRIPT_FILE), transcript).unwrap();
        }
    }
    let generation_ms = generation_start.elapsed().as_secs_f64() * 1000.0;

    let cold_start = std::time::Instant::now();
    let library = Library::open(&root).unwrap();
    let open_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
    assert!(library.wait_for_index(std::time::Duration::from_secs(240)));
    let cold_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
    let catalog_bytes = std::fs::metadata(root.join(".search-catalog")).map_or(0, |m| m.len());
    let index_bytes = std::fs::metadata(root.join(".search-index")).map_or(0, |m| m.len());
    let mut sidecar_bytes = 0u64;
    for entry in std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok())
    {
        let side = entry.path().join(".search");
        if let Ok(files) = std::fs::read_dir(&side) {
            for file in files.filter_map(|file| file.ok()) {
                sidecar_bytes += file.metadata().map_or(0, |meta| meta.len());
            }
        }
    }
    println!(
        "BENCH corpus docs=5000 corpus_bytes={corpus_bytes} ({:.1} MiB) generation_ms={generation_ms:.1}",
        corpus_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "BENCH cold open_ms={open_ms:.1} index_ready_ms={cold_ms:.1} catalog_bytes={catalog_bytes} index_bytes={index_bytes} sidecars_bytes={sidecar_bytes}"
    );

    let queries = [
        ("rare-note", "quasar"),
        ("rare-transcript", "zephyr"),
        ("accented", "jose alvarez"),
        ("folded-sharp-s", "strasse"),
        ("phrase", "quarterly planning sync"),
        ("prefix", "quarterly pl"),
        ("short-bigram", "q1"),
        ("common-word", "the"),
        ("single-char", "q"),
        ("absent", "xylophoniczzz"),
    ];
    let options = SearchOptions {
        limit: 50,
        ..SearchOptions::default()
    };
    let mut total_before_ms = 0.0f64;
    let mut total_after_first_us = 0.0f64;
    let mut total_after_median_us = 0.0f64;
    for (label, query) in queries {
        let before_start = std::time::Instant::now();
        let (legacy_hits, legacy_metrics) = legacy_search(&root, query, &options);
        let before_ms = before_start.elapsed().as_secs_f64() * 1000.0;

        let after_first_start = std::time::Instant::now();
        let (after_hits, after_metrics) = library.search_with_metrics(query, &options).unwrap();
        let after_first_us = after_first_start.elapsed().as_secs_f64() * 1_000_000.0;
        assert_eq!(after_hits, legacy_hits, "mismatch for {label} {query:?}");
        assert!(after_metrics.indexed);

        let mut samples = Vec::with_capacity(25);
        for _ in 0..25 {
            let start = std::time::Instant::now();
            let (hits, metrics) = library.search_with_metrics(query, &options).unwrap();
            samples.push(start.elapsed().as_nanos() as u64);
            assert_eq!(hits, legacy_hits);
            assert!(metrics.indexed);
        }
        samples.sort_unstable();
        let median_ns = samples[samples.len() / 2];
        println!(
            "BENCH query={label:<17} q={query:<21} hits={:<3} before_ms={before_ms:8.2} after_first_us={after_first_us:10.1} after_warm_us={:7.1} first_speedup={:10.1}x warm_speedup={:12.1}x legacy_docs={} legacy_bytes={} after_docs_parsed={} after_source_bytes={} after_sidecar_bytes={} after_postings={} candidates={}",
            after_hits.len(),
            median_ns as f64 / 1000.0,
            before_ms * 1000.0 / after_first_us,
            before_ms * 1000.0 / (median_ns as f64 / 1000.0),
            legacy_metrics.doc_json_parsed + legacy_metrics.notes_parsed,
            legacy_metrics.bytes_read,
            after_metrics.docs_parsed,
            after_metrics.source_bytes_read,
            after_metrics.sidecar_bytes_read,
            after_metrics.postings_decoded,
            after_metrics.candidates_verified,
        );
        total_before_ms += before_ms;
        total_after_first_us += after_first_us;
        total_after_median_us += median_ns as f64 / 1000.0;
    }
    println!(
        "BENCH total before_ms={total_before_ms:.1} after_first_sum_us={total_after_first_us:.1} after_warm_sum_us={total_after_median_us:.1} aggregate_first_speedup={:.1}x aggregate_warm_speedup={:.1}x",
        total_before_ms * 1000.0 / total_after_first_us,
        total_before_ms * 1000.0 / total_after_median_us
    );
}
