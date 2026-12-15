use std::collections::HashSet;

use cap_meetings::{
    library::{DocKind, DocMeta, Library, MeetingDetails},
    transcript::{LogLine, Source, Transcript, Utterance},
};
use cap_notes::Document;
use chrono::{Duration as ChronoDuration, NaiveDate, TimeZone, Utc};
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{
    bar::{
        Banner, EndedItem, Issue, RECORD_MORE_GUARD, banner_for, ended_item, issue_actions,
        keeps_check_answer, level_to_height, linux_tools_line, record_more_open,
    },
    pane::{Pane, View},
    store::{DocStore, Row, Scope, Snapshot, build_rows},
    style::Palette,
    transcript::{TRow, TurnRow, build_rows as transcript_rows, common_prefix, word_at},
};
use crate::theme::Theme;

fn utc_day(at: chrono::DateTime<Utc>) -> NaiveDate {
    at.date_naive()
}

fn meta(id: &str, kind: DocKind, at: chrono::DateTime<Utc>) -> DocMeta {
    let mut meta = DocMeta::new(id.to_string(), kind, at);
    meta.title = id.to_string();
    meta
}

#[test]
fn folders_are_listed_with_their_numbers_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path()).unwrap();
    let at = Utc.with_ymd_and_hms(2026, 11, 20, 9, 0, 0).unwrap();
    for (i, name) in ["Folder 10", "Folder 2", "folder 1", "Ébauche"]
        .iter()
        .enumerate()
    {
        library.create_folder(name, None, at, i as u64 + 1).unwrap();
    }
    let snapshot = super::store::load_snapshot(&library);
    let names: Vec<&str> = snapshot.folders.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["Ébauche", "folder 1", "Folder 2", "Folder 10"]);
}

#[test]
fn a_meeting_with_unreadable_details_stays_listed() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path()).unwrap();
    let at = Utc.with_ymd_and_hms(2026, 11, 20, 9, 0, 0).unwrap();
    let healthy = library.create(DocKind::Meeting, at, 1).unwrap();
    let damaged = library
        .create(DocKind::Meeting, at + ChronoDuration::hours(1), 2)
        .unwrap();
    std::fs::write(library.transcript_path(&damaged.id).unwrap(), "{}\n").unwrap();
    let doc_json = library.doc_dir(&damaged.id).unwrap().join("doc.json");
    let bytes = std::fs::read(&doc_json).unwrap();
    std::fs::write(&doc_json, &bytes[..bytes.len() / 2]).unwrap();

    let snapshot = super::store::load_snapshot(&library);
    let ids: Vec<&str> = snapshot.docs.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec![damaged.id.as_str(), healthy.id.as_str()]);
    let recovered = &snapshot.docs[0];
    assert_eq!(recovered.kind, DocKind::Meeting);
    assert!(
        recovered
            .extra
            .contains_key(cap_meetings::library::DAMAGED_KEY)
    );
}

#[test]
fn a_summer_meeting_after_midnight_keeps_its_own_day_in_winter() {
    // London, read in November (GMT): 23:30 UTC on 9 July was 00:30 on
    // 10 July (BST), the day the Library and the row's time show.
    let london = |at: chrono::DateTime<Utc>| {
        at.with_timezone(&cap_calendar::Tz::Europe__London)
            .date_naive()
    };
    let today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
    let snapshot = Snapshot {
        docs: vec![
            meta(
                "a",
                DocKind::Meeting,
                Utc.with_ymd_and_hms(2026, 7, 10, 9, 0, 0).unwrap(),
            ),
            meta(
                "b",
                DocKind::Meeting,
                Utc.with_ymd_and_hms(2026, 7, 9, 23, 30, 0).unwrap(),
            ),
        ],
        trashed: Vec::new(),
        folders: Vec::new(),
    };
    let rows = build_rows(&snapshot, &Scope::All, today, &london);
    let july_10 = super::format::day_label(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(), today);
    assert_eq!(
        rows,
        vec![
            Row::Head,
            Row::Header(july_10),
            Row::Doc(0),
            Row::Doc(1),
            Row::Foot,
        ]
    );
}

#[test]
fn rows_put_pinned_first_then_group_by_day() {
    let today = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
    let noon = |d: NaiveDate| Utc.from_utc_datetime(&d.and_hms_opt(12, 0, 0).unwrap());
    let yesterday = today.pred_opt().unwrap();
    let mut pinned = meta("p", DocKind::Note, noon(yesterday));
    pinned.pinned = true;
    let snapshot = Snapshot {
        docs: vec![
            meta("a", DocKind::Meeting, noon(today)),
            pinned,
            meta("b", DocKind::Note, noon(yesterday)),
        ],
        trashed: Vec::new(),
        folders: Vec::new(),
    };
    let rows = build_rows(&snapshot, &Scope::All, today, &utc_day);
    assert_eq!(
        rows,
        vec![
            Row::Head,
            Row::Header("Pinned".into()),
            Row::Doc(1),
            Row::Header("Today".into()),
            Row::Doc(0),
            Row::Header("Yesterday".into()),
            Row::Doc(2),
            Row::Foot,
        ]
    );
    let pinned = build_rows(&snapshot, &Scope::Pinned, today, &utc_day);
    assert_eq!(
        pinned,
        vec![
            Row::Head,
            Row::Header("Yesterday".into()),
            Row::Doc(1),
            Row::Foot
        ]
    );
}

#[test]
fn an_empty_library_still_has_a_home_page() {
    let today = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
    let rows = build_rows(&Snapshot::default(), &Scope::All, today, &utc_day);
    assert_eq!(rows, vec![Row::Head, Row::Empty, Row::Foot]);
}

#[test]
fn folder_scope_hides_coming_up_and_other_folders() {
    let today = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
    let at = Utc.from_utc_datetime(&today.and_hms_opt(9, 0, 0).unwrap());
    let mut inside = meta("in", DocKind::Note, at);
    inside.folder_id = Some("f-1".into());
    let snapshot = Snapshot {
        docs: vec![inside, meta("out", DocKind::Note, at)],
        trashed: vec![meta("gone", DocKind::Note, at)],
        folders: Vec::new(),
    };
    let rows = build_rows(&snapshot, &Scope::Folder("f-1".into()), today, &utc_day);
    assert_eq!(
        rows,
        vec![
            Row::Head,
            Row::Header("Today".into()),
            Row::Doc(0),
            Row::Foot
        ]
    );
    let trash = build_rows(&snapshot, &Scope::Trash, today, &utc_day);
    assert_eq!(trash, vec![Row::Head, Row::Trashed(0), Row::Foot]);
}

fn utterance(id: &str, source: Source, start_ms: u64, text: &str, is_final: bool) -> LogLine {
    LogLine::Upsert {
        utterance: Utterance {
            id: id.into(),
            source,
            start_ms,
            end_ms: start_ms + 1_500,
            text: text.into(),
            is_final,
            ..Utterance::default()
        },
    }
}

fn voice(
    id: u32,
    track: cap_diarize::Track,
    first_ms: u64,
    is_user: bool,
) -> cap_diarize::SpeakerInfo {
    cap_diarize::SpeakerInfo {
        id: cap_diarize::SpeakerId(id),
        track,
        first_ms,
        speech_ms: 10_000,
        is_user,
    }
}

fn voiced(id: &str, source: Source, start_ms: u64, text: &str, speaker: u32) -> LogLine {
    let LogLine::Upsert { mut utterance } = utterance(id, source, start_ms, text, true) else {
        unreachable!()
    };
    utterance.speaker_id = Some(speaker);
    LogLine::Upsert { utterance }
}

fn named_line(
    id: &str,
    source: Source,
    start_ms: u64,
    name: &str,
    speaker: Option<u32>,
) -> LogLine {
    let LogLine::Upsert { mut utterance } = utterance(id, source, start_ms, "Words.", true) else {
        unreachable!()
    };
    utterance.speaker = Some(name.into());
    utterance.speaker_id = speaker;
    LogLine::Upsert { utterance }
}

/// Each speaker the transcript shows, by label, with their colour.
fn speaker_colours(t: &Transcript, self_name: Option<&str>) -> Vec<(String, Option<usize>)> {
    let mut out: Vec<(String, Option<usize>)> = Vec::new();
    for row in transcript_rows(t, None, self_name, &HashSet::new()) {
        if let TRow::Turn(turn) = row
            && !out.iter().any(|(label, _)| *label == turn.label)
        {
            out.push((turn.label, turn.color));
        }
    }
    out
}

/// How many different colours the coloured speakers have.
fn distinct_colours(speakers: &[(String, Option<usize>)]) -> (usize, usize) {
    let slots: Vec<usize> = speakers
        .iter()
        .filter_map(|(_, colour)| colour.map(|c| c % super::style::SPEAKER_COLOURS))
        .collect();
    let mut distinct = slots.clone();
    distinct.sort();
    distinct.dedup();
    (slots.len(), distinct.len())
}

#[test]
fn transcript_rows_mark_you_partial_lines_and_stable_colours() {
    let mut t = Transcript::new();
    t.apply(utterance("a", Source::Mic, 0, "Hello", true));
    t.apply(utterance("b", Source::System, 5_000, "Hi there", true));
    t.apply(utterance("c", Source::System, 65_000, "Next minute", false));
    let rows = transcript_rows(&t, None, None, &HashSet::new());
    assert!(matches!(&rows[0], TRow::Minute { minute: 0, .. }));
    let TRow::Turn(you) = &rows[1] else {
        panic!("expected a turn")
    };
    assert_eq!(you.label, "Me");
    assert_eq!(you.color, None);
    assert!(
        you.placeholder,
        "no name yet: renaming starts with it selected"
    );
    let TRow::Turn(others) = &rows[2] else {
        panic!("expected a turn")
    };
    assert_eq!(others.label, "Others");
    assert_eq!(others.color, Some(0));
    assert!(others.placeholder);
    assert!(matches!(&rows[3], TRow::Minute { minute: 1, .. }));
    let TRow::Turn(partial) = &rows[4] else {
        panic!("expected a turn")
    };
    assert!(partial.partial);
    assert_eq!(partial.color, Some(0));

    let mut hidden = HashSet::new();
    hidden.insert("b".to_string());
    let rows = transcript_rows(&t, None, None, &hidden);
    assert!(
        !rows
            .iter()
            .any(|r| matches!(r, TRow::Turn(turn) if turn.text == "Hi there"))
    );
}

/// Person 1 was one colour live and another after a relaunch: the colour
/// came from the order lines first appeared in, and live the computer's
/// audio arrives as "Others" before its voices are told apart. A speaker's
/// colour must be the same live, through a rename, after Stop and after the
/// note is loaded from disk again.
#[test]
fn speaker_colours_are_the_same_live_and_after_a_relaunch() {
    use cap_diarize::{SpeakerId, SpeakerNames, Track};
    let info = voice;
    let colours = |t: &Transcript| -> Vec<(Option<u32>, String, Option<usize>)> {
        transcript_rows(t, None, None, &HashSet::new())
            .into_iter()
            .filter_map(|row| match row {
                TRow::Turn(turn) => Some((turn.speaker_id, turn.label, turn.color)),
                _ => None,
            })
            .collect()
    };
    let colour_of = |rows: &[(Option<u32>, String, Option<usize>)], id: u32| {
        rows.iter()
            .find(|(speaker, ..)| *speaker == Some(id))
            .map(|(.., colour)| *colour)
            .unwrap()
    };

    let mut live = Transcript::new();
    let mut log: Vec<LogLine> = Vec::new();
    let mut say = |live: &mut Transcript, line: LogLine| {
        live.apply(line.clone());
        log.push(line);
    };
    // Live, before the voices are told apart.
    say(&mut live, utterance("m1", Source::Mic, 0, "Morning.", true));
    say(
        &mut live,
        utterance("s1", Source::System, 5_000, "Hi, Dana here.", true),
    );
    say(
        &mut live,
        utterance("s2", Source::System, 10_000, "And Sam", false),
    );
    let early = colours(&live);
    assert_eq!(early[0].2, None, "the user is the accent");
    // The voices arrive.
    say(&mut live, voiced("m1", Source::Mic, 0, "Morning.", 1));
    say(
        &mut live,
        voiced("s1", Source::System, 5_000, "Hi, Dana here.", 2),
    );
    say(
        &mut live,
        voiced("s2", Source::System, 10_000, "And Sam.", 3),
    );
    say(
        &mut live,
        voiced("s3", Source::System, 15_000, "Back to Dana.", 2),
    );
    let mut names = SpeakerNames::new(None);
    names.observe(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 5_000, false),
        info(3, Track::System, 10_000, false),
    ]);
    say(
        &mut live,
        LogLine::SpeakerNames {
            names: names.clone(),
        },
    );
    let voices = colours(&live);
    assert_eq!(voices[1].1, "Person 1");
    let person_1 = colour_of(&voices, 2);
    let person_2 = colour_of(&voices, 3);
    assert!(person_1.is_some() && person_2.is_some());
    assert_ne!(person_1, person_2);
    assert_eq!(colour_of(&voices, 1), None, "the user is the accent");
    // Renamed mid-call: the voice keeps its colour.
    names.rename(SpeakerId(2), "Dana");
    say(&mut live, LogLine::SpeakerNames { names });
    let renamed = colours(&live);
    assert_eq!(renamed[1].1, "Dana");
    assert_eq!(
        colour_of(&renamed, 2),
        person_1,
        "a rename keeps the colour"
    );
    assert_eq!(colour_of(&renamed, 3), person_2);

    // Relaunch: the same note read back from disk, as the live log was
    // written and as a compacted log.
    let dir = tempfile::tempdir().unwrap();
    for (name, lines) in [
        ("live.jsonl", log.clone()),
        ("compact.jsonl", live.to_log_lines()),
    ] {
        let path = dir.path().join(name);
        let text: String = lines
            .iter()
            .map(|line| serde_json::to_string(line).unwrap() + "\n")
            .collect();
        std::fs::write(&path, text).unwrap();
        let (reloaded, report) = Transcript::load_jsonl(&path).unwrap();
        assert_eq!(report.skipped, 0);
        assert_eq!(
            colours(&reloaded),
            renamed,
            "{name}: every speaker has the colour they had live"
        );
    }
}

#[test]
fn no_two_speakers_share_a_colour_until_the_palette_runs_out() {
    use super::style::SPEAKER_COLOURS;
    use cap_diarize::{FinalPass, SpeakerId, SpeakerNames, Track};

    // Live: the computer's audio arrives as "Others" first, then one to
    // eight told-apart voices.
    for count in 1..=8u32 {
        let mut t = Transcript::new();
        t.apply(utterance("m0", Source::Mic, 0, "Hi all.", true));
        t.apply(utterance("o0", Source::System, 1_000, "Hello.", true));
        let mut voices = vec![voice(1, Track::Mic, 0, true)];
        for n in 0..count {
            let id = n + 2;
            let at = 5_000 + u64::from(n) * 5_000;
            t.apply(voiced(&format!("s{id}"), Source::System, at, "Words.", id));
            voices.push(voice(id, Track::System, at, false));
        }
        let mut names = SpeakerNames::new(None);
        names.observe(&voices);
        t.apply(LogLine::SpeakerNames { names });
        let speakers = speaker_colours(&t, None);
        assert_eq!(speakers[0], ("Me".to_string(), None));
        let (coloured, distinct) = distinct_colours(&speakers);
        assert_eq!(coloured, count as usize + 1, "{speakers:?}");
        assert_eq!(
            distinct,
            coloured.min(SPEAKER_COLOURS),
            "{count} voices and Others: {speakers:?}"
        );
    }

    // A correction after the meeting merges two voices away and finds two
    // new ones: the numbers have gaps (1, 4, 5, 6, 7), the colours don't.
    let mut names = SpeakerNames::new(None);
    let live: Vec<_> = (2..=6)
        .map(|id| voice(id, Track::System, u64::from(id) * 1_000, false))
        .collect();
    names.observe(&live);
    let mut speakers = vec![voice(2, Track::System, 2_000, false)];
    speakers.extend((5..=8).map(|id| voice(id, Track::System, u64::from(id) * 1_000, false)));
    names.apply_late(&FinalPass {
        merged: vec![(SpeakerId(3), SpeakerId(2)), (SpeakerId(4), SpeakerId(2))],
        speakers,
        ..FinalPass::default()
    });
    let mut t = Transcript::new();
    for id in [2u32, 5, 6, 7, 8] {
        t.apply(voiced(
            &format!("s{id}"),
            Source::System,
            u64::from(id) * 1_000,
            "Words.",
            id,
        ));
    }
    t.apply(LogLine::SpeakerNames { names });
    let after = speaker_colours(&t, None);
    assert_eq!(
        after
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<Vec<_>>(),
        ["Person 1", "Person 4", "Person 5", "Person 6", "Person 7"]
    );
    assert_eq!(distinct_colours(&after), (5, 5), "{after:?}");

    // Lines moved to a name: to a renamed voice they take its colour, to
    // the user they are the user's, and new names get colours of their own.
    let mut t = Transcript::new();
    t.apply(voiced("a", Source::System, 0, "Words.", 2));
    t.apply(voiced("b", Source::System, 5_000, "Words.", 3));
    t.apply(voiced("c", Source::System, 10_000, "Words.", 4));
    let mut names = SpeakerNames::new(None);
    names.observe(&[
        voice(2, Track::System, 0, false),
        voice(3, Track::System, 5_000, false),
        voice(4, Track::System, 10_000, false),
    ]);
    names.rename(SpeakerId(2), "Dana");
    t.apply(LogLine::SpeakerNames { names });
    t.apply(named_line("d", Source::System, 15_000, "dana", Some(3)));
    t.apply(named_line("e", Source::System, 20_000, "Sam", Some(3)));
    t.apply(named_line("f", Source::System, 25_000, "Lee", None));
    t.apply(named_line("g", Source::Mic, 30_000, "Richie", None));
    let moved = speaker_colours(&t, Some("Richie"));
    let colour = |label: &str| {
        moved
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, c)| *c)
            .unwrap_or_else(|| panic!("no {label} in {moved:?}"))
    };
    assert_eq!(colour("dana"), colour("Dana"), "{moved:?}");
    assert_eq!(colour("Richie"), None, "{moved:?}");
    let (coloured, distinct) = distinct_colours(
        &moved
            .iter()
            .filter(|(label, _)| label != "dana")
            .cloned()
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        coloured, distinct,
        "Dana, Person 2, Person 3, Sam, Lee: {moved:?}"
    );
}

#[test]
fn transcript_updates_keep_the_unchanged_prefix() {
    let mut t = Transcript::new();
    t.apply(utterance("a", Source::Mic, 0, "One", true));
    t.apply(utterance("b", Source::System, 5_000, "Two", false));
    let before = transcript_rows(&t, None, None, &HashSet::new());
    t.apply(utterance("b", Source::System, 5_000, "Two words", true));
    t.apply(utterance("c", Source::Mic, 9_000, "Three", true));
    let after = transcript_rows(&t, None, None, &HashSet::new());
    assert_eq!(common_prefix(&before, &after), 2);
    assert_eq!(after.len(), 4);
}

#[test]
fn meter_draws_nothing_for_silence() {
    assert_eq!(level_to_height(0.), 0.);
    assert!(level_to_height(0.01) > 0.);
    assert!((level_to_height(1.) - 1.).abs() < f32::EPSILON);
    assert!(level_to_height(0.1) < level_to_height(0.5));
}

#[test]
fn search_emphasis_is_case_insensitive() {
    let ranges = super::home::char_ranges_ci("Roadmap and ROADS", "road");
    assert_eq!(ranges, vec![0..4, 12..16]);
    assert!(super::home::char_ranges_ci("abc", "  ").is_empty());
}

struct Fixture {
    _dir: tempfile::TempDir,
    library: Library,
    store: Entity<DocStore>,
    pane: Entity<Pane>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    for (i, kind) in [DocKind::Note, DocKind::Meeting, DocKind::Note]
        .into_iter()
        .enumerate()
    {
        let mut meta = library
            .create(
                kind.clone(),
                now - ChronoDuration::hours(i as i64),
                i as u64,
            )
            .unwrap();
        meta.title = format!("Doc {i}");
        meta.title_is_auto = false;
        if kind == DocKind::Meeting {
            meta.meeting = Some(MeetingDetails {
                started_at: Some(now - ChronoDuration::hours(i as i64)),
                duration_ms: 30 * 60_000,
                ..MeetingDetails::default()
            });
        }
        library.save(&meta).unwrap();
        library
            .write_notes(
                &meta.id,
                &Document::from_markdown(&format!("Note body {i}")).to_json(),
            )
            .unwrap();
    }
    let cx = cx.add_empty_window();
    let lib = library.clone();
    let store = cx.update(|_, cx| cx.new(|cx| DocStore::with_library(Some(lib), cx)));
    let theme = Theme::light();
    let pane = cx.update(|window, cx| {
        cx.new(|cx| {
            Pane::new(
                store.clone(),
                gpui::WeakEntity::new_invalid(),
                &theme,
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();
    let first = store.read_with(cx, |s, _| s.snapshot.docs.first().map(|d| d.id.clone()));
    store.update(cx, |s, cx| s.open(first, cx));
    cx.run_until_parked();
    (
        Fixture {
            _dir: dir,
            library,
            store,
            pane,
        },
        cx,
    )
}

fn notes_markdown(library: &Library, id: &str) -> String {
    library
        .read_notes(id)
        .unwrap()
        .and_then(|json| Document::from_json(&json).ok())
        .map(|d| d.to_markdown())
        .unwrap_or_default()
}

fn open_empty_meeting(f: &Fixture, cx: &mut VisualTestContext) -> String {
    let id = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .unwrap()
            .id
            .clone()
    });
    f.library
        .write_notes(&id, &Document::new().to_json())
        .unwrap();
    f.store.update(cx, |s, cx| {
        s.update_meta(
            &id,
            |meta| {
                meta.title_is_auto = true;
                meta.meeting.as_mut().unwrap().ended_at = Some(Utc::now());
            },
            cx,
        );
        s.open(Some(id.clone()), cx);
    });
    cx.run_until_parked();
    id
}

#[gpui::test]
fn manual_recording_requires_setup_but_not_call_detection(cx: &mut TestAppContext) {
    use crate::{meetings::Meetings, meetings_ui::live};
    use cap_meetings::settings::MeetingSettings;

    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        for (enabled, setup_completed) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let settings = MeetingSettings {
                enabled,
                setup_completed,
                ..Default::default()
            };
            Meetings::install_for_tests(settings, dir.path().join("calendar"), cx);
            assert_eq!(live::can_record(cx), setup_completed);
            assert_eq!(live::ready(cx), enabled && setup_completed);
        }
    });
}

#[gpui::test]
fn first_manual_and_scheduled_starts_pass_the_request_to_setup(cx: &mut TestAppContext) {
    use crate::{
        meetings::{Meetings, StartSource},
        meetings_ui::{live, setup::RECORDING_REQUEST},
    };

    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        let meetings =
            Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx);
        super::start_listening(StartSource::Manual, cx);
        assert_eq!(RECORDING_REQUEST.take(), Some(StartSource::Manual));
        let event = StartSource::Event("work|standup".into());
        live::start_or_set_up(event.clone(), cx);
        assert_eq!(RECORDING_REQUEST.take(), Some(event));
        assert!(meetings.read(cx).active().is_none());
        assert!(!meetings.read(cx).settings().setup_completed);
    });
}

#[gpui::test]
fn first_recording_in_an_open_note_keeps_the_note_and_event_through_setup(cx: &mut TestAppContext) {
    use crate::{
        meetings::{Meetings, StartSource},
        meetings_ui::setup::RECORDING_REQUEST,
    };

    let (f, cx) = fixture(cx);
    let meetings = cx.update(|_, cx| {
        Meetings::install_for_tests(Default::default(), f._dir.path().join("calendar"), cx)
    });
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    let before = notes_markdown(&f.library, &id);
    f.pane.update(cx, |pane, cx| pane.toggle_recording(cx));
    cx.run_until_parked();
    assert_eq!(
        RECORDING_REQUEST.take(),
        Some(StartSource::Into {
            doc_id: id.clone(),
            event_id: None,
            new_plain_note: false,
        })
    );
    assert_eq!(
        f.store.read_with(cx, |s, _| s.open.clone()),
        Some(id.clone())
    );
    assert_eq!(notes_markdown(&f.library, &id), before);

    f.store
        .update(cx, |s, cx| s.create(DocKind::Note, None, cx));
    cx.run_until_parked();
    let blank = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    let scheduled = StartSource::Into {
        doc_id: blank.clone(),
        event_id: Some("work|standup".into()),
        new_plain_note: true,
    };
    f.pane
        .update(cx, |pane, cx| pane.start_recording(scheduled.clone(), cx));
    cx.run_until_parked();
    assert_eq!(RECORDING_REQUEST.take(), Some(scheduled));
    assert_eq!(f.store.read_with(cx, |s, _| s.open.clone()), Some(blank));

    let meeting = open_empty_meeting(&f, cx);
    let resume = StartSource::Resume(meeting.clone());
    f.pane
        .update(cx, |pane, cx| pane.start_recording(resume.clone(), cx));
    cx.run_until_parked();
    assert_eq!(RECORDING_REQUEST.take(), Some(resume));
    assert_eq!(f.store.read_with(cx, |s, _| s.open.clone()), Some(meeting));
    assert!(meetings.read_with(cx, |m, _| m.active().is_none()));
}

#[gpui::test]
fn a_recording_request_sees_trash_and_deletion_before_the_writer_catches_up(
    cx: &mut TestAppContext,
) {
    use crate::meetings::StartSource;

    let (f, cx) = fixture(cx);
    let id = f
        .store
        .read_with(cx, |store, _| store.open.clone().unwrap());
    let sources = [
        StartSource::Resume(id.clone()),
        StartSource::Into {
            doc_id: id.clone(),
            event_id: None,
            new_plain_note: false,
        },
    ];
    let missing = |cx: &mut VisualTestContext| {
        f.store.read_with(cx, |store, _| {
            sources
                .each_ref()
                .map(|source| super::recording_note_missing(source, store))
        })
    };
    assert_eq!(missing(cx), [false, false]);
    super::writer::hold();
    f.store
        .update(cx, |store, cx| store.trash(vec![id.clone()], cx));
    assert_eq!(missing(cx), [true, true]);
    f.store.update(cx, |store, cx| {
        store.delete_permanently(vec![id.clone()], cx)
    });
    assert_eq!(missing(cx), [true, true]);
    assert!(!f.library.load(&id).unwrap().is_trashed());
    super::writer::release();
    assert!(f.library.load(&id).is_err());
}

#[gpui::test]
fn switching_notes_rechecks_pending_repairs_after_queued_saves(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let id = open_empty_meeting(&f, cx);
    let mut meta = f.library.load(&id).unwrap();
    meta.meeting
        .as_mut()
        .unwrap()
        .extra
        .insert("repairPending".into(), true.into());
    let library = f.library.clone();
    super::writer::hold();
    super::writer::submit(move || library.save(&meta).unwrap());
    f.store.update(cx, |s, cx| s.open(None, cx));
    cx.run_until_parked();
    super::writer::release();
    cx.run_until_parked();
    assert!(!f.library.load(&id).unwrap().is_trashed());
    f.store
        .read_with(cx, |s, _| assert!(!s.get(&id).unwrap().is_trashed()));
}

#[gpui::test]
fn closing_a_meeting_with_only_a_gap_keeps_it(cx: &mut TestAppContext) {
    use cap_meetings::transcript::{Gap, append_jsonl};

    let (f, cx) = fixture(cx);
    let id = open_empty_meeting(&f, cx);
    append_jsonl(
        &f.library.transcript_path(&id).unwrap(),
        &[LogLine::Gap {
            gap: Gap {
                id: Gap::id_for(Source::Mic, 0),
                source: Source::Mic,
                end_sample: 8_000,
                ..Gap::default()
            },
        }],
    )
    .unwrap();
    f.pane.update_in(cx, |pane, _, cx| pane.closing(cx));
    cx.run_until_parked();
    assert!(!f.library.load(&id).unwrap().is_trashed());
}

#[gpui::test]
fn closing_an_empty_meeting_still_trashes_it(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let id = open_empty_meeting(&f, cx);
    f.pane.update_in(cx, |pane, _, cx| pane.closing(cx));
    cx.run_until_parked();
    assert!(f.library.load(&id).unwrap().is_trashed());
}

#[gpui::test]
fn switching_notes_keeps_a_meeting_with_a_saved_title_or_body(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let id = open_empty_meeting(&f, cx);
    let mut meta = f.library.load(&id).unwrap();
    meta.title_is_auto = false;
    f.library.save(&meta).unwrap();
    f.store.update(cx, |s, cx| s.open(None, cx));
    cx.run_until_parked();
    assert!(!f.library.load(&id).unwrap().is_trashed());

    let id = open_empty_meeting(&f, cx);
    let library = f.library.clone();
    let saved = id.clone();
    super::writer::hold();
    super::writer::submit(move || {
        library
            .write_notes(&saved, &Document::from_markdown("Typed").to_json())
            .unwrap();
    });
    f.store.update(cx, |s, cx| s.open(None, cx));
    cx.run_until_parked();
    super::writer::release();
    cx.run_until_parked();
    assert!(!f.library.load(&id).unwrap().is_trashed());
}

#[gpui::test]
fn listing_lands_on_home_and_never_opens_a_note_by_itself(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    library.create(DocKind::Note, Utc::now(), 1).unwrap();
    let cx = cx.add_empty_window();
    let store = cx.update(|_, cx| cx.new(|cx| DocStore::with_library(Some(library), cx)));
    cx.run_until_parked();
    store.read_with(cx, |store, _| {
        assert!(store.listed);
        assert_eq!(store.snapshot.docs.len(), 1);
        assert_eq!(store.open, None);
    });
}

#[gpui::test]
fn opening_a_note_loads_its_body(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let (open, first) = f.store.read_with(cx, |store, _| {
        (
            store.open.clone(),
            store.snapshot.docs.first().map(|d| d.id.clone()),
        )
    });
    assert!(open.is_some());
    assert_eq!(open, first);
    f.pane.read_with(cx, |pane, cx| {
        assert_eq!(
            pane.notes.read(cx).document().to_markdown().trim(),
            "Note body 0"
        );
    });
}

#[gpui::test]
fn automatic_notes_require_an_untouched_note_after_a_list_refresh(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let other = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.store
        .update(cx, |s, cx| s.create(DocKind::Note, None, cx));
    cx.run_until_parked();
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    assert!(f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));

    let mut changed = f.library.load(&other).unwrap();
    changed.title = "Renamed".into();
    f.library.save(&changed).unwrap();
    f.store.update(cx, |s, cx| s.refresh(cx));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    f.store.read_with(cx, |s, _| {
        assert_eq!(s.get(&other).unwrap().title, "Renamed");
    });
    assert!(f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));

    for title in ["First draft", ""] {
        f.store.update(cx, |s, cx| s.rename(&id, title, None, cx));
        cx.run_until_parked();
        assert!(!f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
    }
    f.store
        .update(cx, |s, cx| s.create(DocKind::Note, None, cx));
    cx.run_until_parked();
    assert!(f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
    f.store.update(cx, |s, cx| s.open(Some(other), cx));
    cx.run_until_parked();
    assert!(!f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
}

#[gpui::test]
fn automatic_notes_require_a_new_plain_note_with_no_queued_edits(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    assert!(!f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
    f.store
        .update(cx, |s, cx| s.create(DocKind::Note, None, cx));
    cx.run_until_parked();
    assert!(f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes
            .update(cx, |e, cx| e.apply(|ed| ed.insert_text("Private"), cx));
    });
    cx.run_until_parked();
    assert!(!f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
    super::writer::hold();
    f.pane.update_in(cx, |pane, _, cx| pane.flush_saves(cx));
    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes.update(cx, |e, cx| {
            e.apply(
                |ed| {
                    ed.select_all();
                    ed.delete_selection()
                },
                cx,
            )
        });
    });
    cx.run_until_parked();
    f.pane.update_in(cx, |pane, _, cx| pane.flush_saves(cx));
    let fresh = f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx));
    super::writer::release();
    assert!(!fresh);

    f.store
        .update(cx, |s, cx| s.create(DocKind::Note, None, cx));
    cx.run_until_parked();
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.store.update(cx, |s, cx| s.duplicate(&id, cx));
    cx.run_until_parked();
    assert!(!f.pane.read_with(cx, |pane, cx| pane.new_plain_note(cx)));
}

#[gpui::test]
fn edits_save_after_the_debounce_and_on_switch(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let first = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes.update(cx, |e, cx| {
            e.apply(
                |ed| {
                    ed.select_all();
                    ed.insert_text("Rewritten")
                },
                cx,
            )
        });
    });
    cx.run_until_parked();
    assert_eq!(notes_markdown(&f.library, &first).trim(), "Note body 0");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(900));
    cx.run_until_parked();
    assert_eq!(notes_markdown(&f.library, &first).trim(), "Rewritten");

    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes
            .update(cx, |e, cx| e.apply(|ed| ed.insert_text(" again"), cx));
    });
    let second = f.store.read_with(cx, |s, _| s.snapshot.docs[1].id.clone());
    f.store.update(cx, |s, cx| s.open(Some(second.clone()), cx));
    cx.run_until_parked();
    assert_eq!(notes_markdown(&f.library, &first).trim(), "Rewritten again");
    f.pane.read_with(cx, |pane, cx| {
        assert_eq!(
            pane.notes.read(cx).document().to_markdown().trim(),
            "Note body 1"
        );
    });
    assert_eq!(notes_markdown(&f.library, &second).trim(), "Note body 1");
}

#[gpui::test]
fn renaming_trashing_and_restoring_update_the_library(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.store
        .update(cx, |s, cx| s.rename(&id, "  Planning  ", None, cx));
    assert_eq!(f.library.load(&id).unwrap().title, "Planning");
    f.store.update(cx, |s, cx| s.trash(vec![id.clone()], cx));
    cx.run_until_parked();
    assert!(f.library.load(&id).unwrap().is_trashed());
    f.store.read_with(cx, |s, _| {
        assert!(s.snapshot.trashed.iter().any(|d| d.id == id));
        assert_eq!(s.open, None, "trashing the open note goes back home");
    });
    f.store.update(cx, |s, cx| s.restore(vec![id.clone()], cx));
    assert!(!f.library.load(&id).unwrap().is_trashed());
    f.store
        .update(cx, |s, cx| s.delete_permanently(vec![id.clone()], cx));
    assert!(f.library.load(&id).is_err());
}

#[gpui::test]
fn folders_and_new_notes(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.store.update(cx, |s, cx| {
        s.create_folder("Work".into(), vec![id.clone()], cx)
    });
    cx.run_until_parked();
    let folder = f.library.folders().unwrap()[0].id.clone();
    assert_eq!(
        f.library.load(&id).unwrap().folder_id.as_deref(),
        Some(folder.as_str())
    );
    f.store.update(cx, |s, cx| s.delete_folder(&folder, cx));
    assert!(f.library.load(&id).unwrap().folder_id.is_none());

    f.store
        .update(cx, |s, cx| s.create(DocKind::Note, None, cx));
    cx.run_until_parked();
    let (open, count) = f
        .store
        .read_with(cx, |s, _| (s.open.clone().unwrap(), s.snapshot.docs.len()));
    assert_eq!(count, 4);
    assert_eq!(f.library.load(&open).unwrap().kind, DocKind::Note);
}

#[gpui::test]
fn transcript_is_a_panel_only_meetings_have(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    f.pane.update_in(cx, |pane, window, cx| {
        pane.set_panel(true, cx);
        assert!(!pane.panel_open, "a plain note has no transcript");
        pane.show_view(View::Generated, window, cx);
        assert_eq!(pane.view, View::Mine);
    });
    let meeting = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .map(|d| d.id.clone())
            .unwrap()
    });
    f.store.update(cx, |s, cx| s.open(Some(meeting), cx));
    cx.run_until_parked();
    f.pane.update_in(cx, |pane, window, cx| {
        pane.show_view(View::Generated, window, cx);
        assert_eq!(pane.view, View::Mine, "no switch until notes exist");
        pane.toggle_transcript(window, cx);
        assert!(pane.panel_open);
        assert!(pane.dismiss(window, cx));
        assert!(
            !pane.panel_open,
            "escape folds the panel back into the pill"
        );
    });
    let other = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Note)
            .map(|d| d.id.clone())
            .unwrap()
    });
    f.pane.update(cx, |pane, cx| pane.set_panel(true, cx));
    f.store.update(cx, |s, cx| s.open(Some(other), cx));
    cx.run_until_parked();
    f.pane.read_with(cx, |pane, _| {
        assert!(!pane.panel_open, "switching notes closes it")
    });
}

fn active(state: crate::meetings::ActiveState) -> crate::meetings::ActiveMeeting {
    crate::meetings::ActiveMeeting {
        doc_id: "d".into(),
        title: String::new(),
        started_at: Utc::now(),
        started: std::time::Instant::now(),
        state,
        mic: crate::meetings::SourceState::default(),
        system: crate::meetings::SourceState::default(),
        engine: crate::meetings::EngineStatus::default(),
        warning: None,
        resume_offer_until: None,
        slept: false,
        resumed_after_sleep: false,
        app_name: None,
        event_id: None,
        health: Vec::new(),
        not_hearing: false,
        audio_failed: false,
        low_disk: false,
        lid_closed: false,
    }
}

#[test]
fn missing_call_audio_on_linux_names_the_package_and_offers_a_check() {
    use crate::i18n::tr;
    let message = Issue::TapUnsupported.message();
    let actions = issue_actions(&Issue::TapUnsupported);
    if cfg!(target_os = "linux") {
        assert_eq!(message, tr::documents::health::tap_unsupported_linux());
        assert!(message.contains("pulseaudio-utils"), "{message}");
        assert_eq!(
            actions,
            vec![(tr::documents::health::check_again(), true, 3)]
        );
        assert!(
            tr::meeting_setup::permissions::audio_linux().contains("pulseaudio-utils"),
            "the setup card names the package"
        );
    } else {
        assert_eq!(message, tr::documents::health::tap_unsupported());
        assert!(actions.is_empty());
    }
    assert_eq!(
        linux_tools_line(true),
        tr::documents::health::linux_tools_found()
    );
    assert_eq!(
        linux_tools_line(false),
        tr::documents::health::linux_tools_missing()
    );
    assert_ne!(
        linux_tools_line(false),
        tr::documents::health::still_denied()
    );
    assert_eq!(
        issue_actions(&Issue::SystemPermission),
        vec![(tr::documents::health::allow(), true, 3)]
    );
}

#[test]
fn a_linux_check_answer_ends_with_the_recording() {
    use crate::meetings::ActiveState;
    let linux = cfg!(target_os = "linux");
    assert!(keeps_check_answer(Some(ActiveState::Recording)));
    for state in [
        None,
        Some(ActiveState::Starting),
        Some(ActiveState::Stopping),
        Some(ActiveState::ResumeOffered),
    ] {
        assert_eq!(keeps_check_answer(state), !linux, "{state:?}");
    }
}

#[test]
fn the_banner_raises_one_problem_at_a_time_most_urgent_first() {
    use crate::meetings::{ActiveState, HealthIssue, MeetingWarning, SourceHealth};
    let now = std::time::Instant::now();
    let none = HashSet::new();
    assert_eq!(banner_for(None, &none, None, now), None);
    let mut live = active(ActiveState::Recording);
    assert_eq!(banner_for(Some(&live), &none, None, now), None);
    live.mic.health = SourceHealth::Silent;
    live.system.health = SourceHealth::Error(HealthIssue::MissingPermission);
    live.health = crate::meetings::health::concerns(&live);
    assert_eq!(
        banner_for(Some(&live), &none, None, now),
        Some(Banner::Issue(Issue::SystemPermission))
    );
    let mut dismissed = HashSet::new();
    dismissed.insert(Issue::SystemPermission);
    assert_eq!(
        banner_for(Some(&live), &dismissed, None, now),
        Some(Banner::Issue(Issue::MicSilent))
    );
    live.warning = Some(MeetingWarning::Inactivity {
        stop_at: now + std::time::Duration::from_secs(30),
    });
    assert!(matches!(
        banner_for(Some(&live), &none, None, now),
        Some(Banner::Inactive(29 | 30))
    ));
    let mut offered = active(ActiveState::ResumeOffered);
    assert_eq!(
        banner_for(Some(&offered), &none, None, now),
        Some(Banner::ResumeOffer { slept: false })
    );
    offered.slept = true;
    assert_eq!(
        banner_for(Some(&offered), &none, None, now),
        Some(Banner::ResumeOffer { slept: true })
    );
}

#[test]
fn a_meeting_that_resumed_after_a_sleep_says_so_until_a_warning_matters_more() {
    use crate::meetings::{ActiveState, MeetingWarning, StopReason};
    let now = std::time::Instant::now();
    let none = HashSet::new();
    let mut live = active(ActiveState::Recording);
    live.resumed_after_sleep = true;
    assert_eq!(
        banner_for(Some(&live), &none, Some("permission"), now),
        Some(Banner::ResumedAfterSleep)
    );
    live.warning = Some(MeetingWarning::Ending {
        stop_at: now + std::time::Duration::from_secs(10),
        reason: StopReason::CallEnded,
    });
    assert!(matches!(
        banner_for(Some(&live), &none, None, now),
        Some(Banner::Ending(_))
    ));
    live.warning = None;
    live.resumed_after_sleep = false;
    assert_eq!(banner_for(Some(&live), &none, None, now), None);
}

#[test]
fn palette_speakers_are_distinct() {
    let palette = Palette::new(&Theme::light());
    assert_ne!(palette.speaker(0), palette.speaker(1));
    assert_eq!(palette.speaker(0), palette.speaker(6));
}

#[test]
fn leaving_an_empty_note_removes_it_and_keeps_everything_else() {
    use super::pane::{LeaveAction, leave_action};
    // (meeting, titled, body_empty, heard_or_written, recording)
    assert_eq!(
        leave_action(false, false, true, false, false),
        LeaveAction::Delete
    );
    assert_eq!(
        leave_action(false, true, true, false, false),
        LeaveAction::Keep
    );
    assert_eq!(
        leave_action(false, false, false, false, false),
        LeaveAction::Keep
    );
    assert_eq!(
        leave_action(true, true, true, false, false),
        LeaveAction::Trash
    );
    assert_eq!(
        leave_action(true, false, true, false, false),
        LeaveAction::Trash
    );
    assert_eq!(
        leave_action(true, true, true, true, false),
        LeaveAction::Keep
    );
    assert_eq!(
        leave_action(true, true, false, false, false),
        LeaveAction::Keep
    );
    assert_eq!(
        leave_action(true, false, true, false, true),
        LeaveAction::Keep
    );
    assert_eq!(
        leave_action(false, false, true, false, true),
        LeaveAction::Keep
    );
}

#[test]
fn the_note_folder_menu_always_offers_a_new_folder() {
    let no_folder = crate::i18n::tr::documents::menu::no_folder().to_string();
    let new_folder = crate::i18n::tr::documents::menu::new_folder_with().to_string();
    assert_eq!(
        Pane::folder_menu_labels(&[], None),
        vec![(no_folder, true), (new_folder.clone(), false)],
        "with no folders yet the menu still leads somewhere"
    );

    let work = cap_meetings::library::Folder {
        id: "f1".into(),
        name: "Work".into(),
        ..Default::default()
    };
    let some = Pane::folder_menu_labels(std::slice::from_ref(&work), Some("f1"));
    assert_eq!(some.len(), 3);
    assert_eq!(some[1], ("Work".to_string(), true));
    assert!(!some[0].1, "No folder is not ticked for a note in a folder");
    assert_eq!(some[2].0, new_folder);
}

#[test]
fn a_narrow_window_keeps_the_sidebar_while_a_folder_is_named() {
    use super::window::too_narrow_for_sidebar;
    assert!(too_narrow_for_sidebar(700., false));
    assert!(
        !too_narrow_for_sidebar(700., true),
        "the name field is in the sidebar"
    );
    assert!(!too_narrow_for_sidebar(1120., false));
    assert!(!too_narrow_for_sidebar(1120., true));
}

#[gpui::test]
fn a_folder_named_in_the_sidebar_takes_the_note_with_it(cx: &mut TestAppContext) {
    let (f, _) = fixture(cx);
    let store = f.store.clone();
    let (sidebar, cx) =
        cx.add_window_view(|_, cx| super::sidebar::Sidebar::new(store, &Theme::light(), cx));
    cx.simulate_resize(gpui::size(gpui::px(260.), gpui::px(700.)));
    cx.run_until_parked();
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    assert!(f.library.folders().unwrap().is_empty());
    assert!(!sidebar.read_with(cx, |s, _| s.naming()));

    cx.update(|window, cx| {
        sidebar.update(cx, |s, cx| s.start_new_folder(vec![id.clone()], window, cx))
    });
    cx.run_until_parked();
    assert!(sidebar.read_with(cx, |s, _| s.naming()));

    cx.simulate_input("Work");
    cx.run_until_parked();
    cx.dispatch_action(crate::ui::text_input::Confirm);
    cx.run_until_parked();

    assert!(!sidebar.read_with(cx, |s, _| s.naming()));
    let folders = f.library.folders().unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].name, "Work");
    assert_eq!(
        f.library.load(&id).unwrap().folder_id.as_deref(),
        Some(folders[0].id.as_str())
    );
}

#[test]
fn the_sidebar_is_shown_until_the_person_hides_it() {
    use super::window::sidebar_default;
    assert!(sidebar_default(None), "a new person sees the sidebar");
    assert!(
        !sidebar_default(Some(false)),
        "a hidden sidebar stays hidden"
    );
    assert!(sidebar_default(Some(true)));
}

#[test]
fn an_ended_bar_shows_one_thing_never_a_status_line() {
    let now = std::time::Instant::now();
    assert_eq!(ended_item(true, Some(now), now), EndedItem::Writing);
    assert_eq!(
        ended_item(false, Some(now), now),
        EndedItem::RecordMore { open: false },
        "right after Stop, Record more waits out a double click"
    );
    assert_eq!(
        ended_item(false, Some(now), now + RECORD_MORE_GUARD),
        EndedItem::RecordMore { open: true }
    );
    assert_eq!(
        ended_item(false, None, now),
        EndedItem::RecordMore { open: true }
    );
}

#[test]
fn notes_follow_stop_only_when_they_will_really_be_written() {
    use super::pane::notes_follow_stop;
    use crate::meetings::AiAccess;
    assert!(notes_follow_stop(AiAccess::Ready, true, false, true));
    assert!(notes_follow_stop(
        AiAccess::Trial { remaining: 2 },
        true,
        false,
        true
    ));
    assert!(
        !notes_follow_stop(AiAccess::Ready, false, false, true),
        "automatic notes off"
    );
    assert!(
        !notes_follow_stop(AiAccess::Ready, true, true, true),
        "notes already there"
    );
    assert!(
        !notes_follow_stop(AiAccess::Ready, true, false, false),
        "too short"
    );
    for access in [
        AiAccess::NeedsSignIn,
        AiAccess::NeedsUpgrade,
        AiAccess::Unavailable,
    ] {
        assert!(!notes_follow_stop(access, true, false, true));
    }
}

#[test]
fn record_more_ignores_a_second_click_on_stop() {
    let now = std::time::Instant::now();
    assert!(
        record_more_open(None, now),
        "a note opened later records more at once"
    );
    assert!(!record_more_open(Some(now), now));
    assert!(!record_more_open(
        Some(now),
        now + RECORD_MORE_GUARD - std::time::Duration::from_millis(1)
    ));
    assert!(record_more_open(Some(now), now + RECORD_MORE_GUARD));
}

#[test]
fn right_click_picks_the_whole_word_without_punctuation() {
    let line = "I think Kap's great, really (Kap) and co-op.";
    assert_eq!(word_at(line, 9).as_deref(), Some("Kap"));
    assert_eq!(word_at(line, 8).as_deref(), Some("Kap"));
    assert_eq!(word_at(line, 30).as_deref(), Some("Kap"));
    assert_eq!(word_at(line, line.len() - 3).as_deref(), Some("co-op"));
    assert_eq!(word_at(line, 7), Some("think".into()));
    assert_eq!(word_at("a , b", 2), None);
    assert_eq!(word_at("", 0), None);
}

struct AskOverNotes {
    notes: Entity<cap_notes_ui::NotesEditor>,
    input: Entity<crate::ui::TextInputState>,
}

impl gpui::Render for AskOverNotes {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _, div, px};
        // The pane's layout: the page's editor fills the window, the dock
        // floats over its bottom edge.
        div()
            .size_full()
            .relative()
            .child(self.notes.clone())
            .child(
                div()
                    .absolute()
                    .bottom(px(16.))
                    .left(px(100.))
                    .right(px(100.))
                    .child(
                        super::pane::dock_ask().h(px(46.)).child(
                            crate::ui::TextInput::bare(&Theme::light(), "ask-input", &self.input)
                                .height(px(28.)),
                        ),
                    ),
            )
    }
}

#[gpui::test]
fn a_click_on_ask_focuses_ask_and_leaves_the_notes_alone(cx: &mut TestAppContext) {
    let markdown = (0..40)
        .map(|i| format!("Line {i} of the notes"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (host, cx) = cx.add_window_view(|window, cx| {
        let notes = cx.new(|cx| {
            cap_notes_ui::NotesEditor::new(
                Document::from_markdown(&markdown),
                cap_notes_ui::NotesTheme::light(),
                cap_notes_ui::NotesLabels::default(),
                window,
                cx,
            )
        });
        let input = cx.new(|cx| crate::ui::TextInputState::single_line(window, cx));
        AskOverNotes { notes, input }
    });
    cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
    cx.run_until_parked();
    let bounds = cx.debug_bounds("dock-ask").expect("the dock is drawn");
    let (notes, input) = host.read_with(cx, |h, _| (h.notes.clone(), h.input.clone()));
    let before = notes.read_with(cx, |n, _| n.document().to_markdown());
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let (ask_focused, notes_focused) = cx.update(|window, cx| {
        (
            input.read(cx).focus_handle().is_focused(window),
            gpui::Focusable::focus_handle(notes.read(cx), cx).is_focused(window),
        )
    });
    assert!(ask_focused, "the click focuses Ask");
    assert!(!notes_focused, "the notes beneath do not take the click");
    cx.simulate_input("ab");
    cx.run_until_parked();
    assert_eq!(input.read_with(cx, |i, _| i.text().to_string()), "ab");
    assert_eq!(
        notes.read_with(cx, |n, _| n.document().to_markdown()),
        before,
        "typing after the click never edits the notes"
    );
}

#[gpui::test]
fn renaming_a_speaker_renames_the_summary_and_saves_it(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let meeting = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .map(|d| d.id.clone())
            .unwrap()
    });
    let mut summary = Document::from_markdown(
        "### Action items\n\n- Person 2: send the deck\n- Person 20 owns pricing\n",
    );
    for block in &mut summary.blocks {
        block.origin = cap_notes::Origin::Generated;
    }
    f.library
        .write_enhanced(&meeting, &summary.to_json())
        .unwrap();
    f.store.update(cx, |s, cx| {
        s.update_meta(
            &meeting,
            |meta| {
                if let Some(m) = meta.meeting.as_mut() {
                    m.has_enhanced = true;
                }
            },
            cx,
        )
    });
    f.store
        .update(cx, |s, cx| s.open(Some(meeting.clone()), cx));
    cx.run_until_parked();
    f.pane.update(cx, |pane, cx| {
        pane.rename_in_summary("Person 2", "Kristen", cx)
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(900));
    cx.run_until_parked();
    let saved = f
        .library
        .read_enhanced(&meeting)
        .unwrap()
        .and_then(|json| Document::from_json(&json).ok())
        .unwrap();
    let md = saved.to_markdown();
    assert!(md.contains("Kristen: send the deck"), "{md}");
    assert!(md.contains("Person 20 owns pricing"), "{md}");
    assert!(
        saved
            .blocks
            .iter()
            .all(|b| b.origin == cap_notes::Origin::Generated),
        "still Cap's summary"
    );
    f.pane.read_with(cx, |pane, _| {
        assert!(
            !pane.enhanced_edited,
            "a rename is not an edit of the summary"
        )
    });
}

#[test]
fn streamed_and_saved_pages_match_whatever_their_block_ids() {
    let a = Document::from_markdown("### Summary\n\nShip it\n");
    let mut b = Document::from_markdown("### Summary\n\nShip it\n");
    for (i, block) in b.blocks.iter_mut().enumerate() {
        block.id = cap_notes::BlockId(100 + i as u64);
    }
    assert!(super::pane::same_page(&a, &b));
    let c = Document::from_markdown("### Summary\n\nShip it now\n");
    assert!(!super::pane::same_page(&a, &c));
}

#[test]
fn a_numbered_voice_is_found_however_the_summary_wrote_it() {
    assert_eq!(
        super::pane::summary_labels("Person 2"),
        vec!["Person 2", "Speaker 2"]
    );
    assert_eq!(super::pane::summary_labels("Ana"), vec!["Ana"]);
    assert_eq!(super::pane::summary_labels("Person"), vec!["Person"]);
}

#[test]
fn the_sidebar_keeps_recent_notes_at_hand_even_with_thousands() {
    let now = Utc::now();
    let docs: Vec<DocMeta> = (0..2_000)
        .map(|i| {
            let mut m = meta(
                &format!("d{i}"),
                DocKind::Note,
                now - ChronoDuration::minutes(i),
            );
            m.title = if i == 3 {
                "  ".into()
            } else {
                format!("Note {i}")
            };
            m
        })
        .collect();
    let today = chrono::Local::now().date_naive();
    let started = std::time::Instant::now();
    let rows = super::sidebar::recent_rows(&docs, today);
    let took = started.elapsed();
    assert_eq!(rows.len(), super::sidebar::RECENT);
    assert_eq!(rows[0].id, "d0", "newest first, as home lists them");
    assert_eq!(rows[3].title, crate::i18n::tr::documents::untitled());
    assert!(took < std::time::Duration::from_millis(5), "{took:?}");
}

#[gpui::test]
fn a_title_cap_chose_is_text_you_edit_and_typing_keeps_it(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .unwrap()
            .id
            .clone()
    });
    // Cap named this meeting: the title is auto.
    f.store.update(cx, |s, cx| {
        s.rename(&id, "", Some("Budget review".into()), cx)
    });
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    assert!(f.library.load(&id).unwrap().title_is_auto);
    let title = f.pane.read_with(cx, |p, _| p.title.clone());
    assert_eq!(
        title.read_with(cx, |t, _| t.text().to_string()),
        "Budget review",
        "the title is the field's text, so typing edits it rather than replacing it"
    );

    // Focus and leave without typing: still Cap's title.
    f.pane
        .update_in(cx, |p, window, cx| p.focus_title(window, cx));
    f.pane
        .update_in(cx, |p, window, cx| p.focus_body(window, cx));
    cx.run_until_parked();
    assert!(f.library.load(&id).unwrap().title_is_auto);

    // Type at the end: the title grows and becomes the person's own.
    f.pane
        .update_in(cx, |p, window, cx| p.focus_title(window, cx));
    cx.update(|window, cx| {
        title.update(cx, |t, cx| {
            t.replace_text_in_range(None, " 2027", window, cx)
        })
    });
    assert_eq!(
        title.read_with(cx, |t, _| t.text().to_string()),
        "Budget review 2027"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    cx.run_until_parked();
    let meta = f.library.load(&id).unwrap();
    assert_eq!(meta.title, "Budget review 2027");
    assert!(
        !meta.title_is_auto,
        "an edited title is never renamed by a summary"
    );

    // Esc puts back the saved title.
    cx.update(|window, cx| {
        title.update(cx, |t, cx| t.replace_text_in_range(None, "!!", window, cx))
    });
    title.update(cx, |_, cx| cx.emit(crate::ui::TextInputEvent::Cancelled));
    cx.run_until_parked();
    assert_eq!(
        title.read_with(cx, |t, _| t.text().to_string()),
        "Budget review 2027"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    cx.run_until_parked();
    assert_eq!(f.library.load(&id).unwrap().title, "Budget review 2027");
}

#[test]
fn a_named_speaker_is_not_a_stand_in() {
    let mut t = Transcript::new();
    let mut named = utterance("a", Source::System, 0, "Morning", true);
    if let LogLine::Upsert { utterance } = &mut named {
        utterance.speaker = Some("Kristen".into());
    }
    t.apply(named);
    t.apply(utterance("b", Source::Mic, 3_000, "Hi", true));
    let rows = transcript_rows(&t, None, Some("Richie"), &HashSet::new());
    let turns: Vec<&TurnRow> = rows
        .iter()
        .filter_map(|r| match r {
            TRow::Turn(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(turns[0].label, "Kristen");
    assert!(
        !turns[0].placeholder,
        "a real name keeps the caret at its end"
    );
    assert_eq!(turns[1].label, "Richie");
    assert!(!turns[1].placeholder, "the user's own name is a name");
}

#[gpui::test]
fn editing_when_a_meeting_happened_saves_it_and_moves_it_in_the_list(cx: &mut TestAppContext) {
    use chrono::{Datelike as _, Local, Timelike as _};
    let (f, cx) = fixture(cx);
    let meeting = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .map(|d| d.id.clone())
            .unwrap()
    });
    f.store
        .update(cx, |s, cx| s.open(Some(meeting.clone()), cx));
    cx.run_until_parked();
    let before = f.library.load(&meeting).unwrap();
    let start = before.meeting.as_ref().unwrap().started_at.unwrap();
    // A week earlier: last in the list now.
    let day = start.with_timezone(&Local).date_naive() - ChronoDuration::days(7);
    f.pane.update(cx, |p, cx| p.pick_when_day(day, cx));
    cx.run_until_parked();
    let after = f.library.load(&meeting).unwrap();
    let moved = after.meeting.as_ref().unwrap().started_at.unwrap();
    assert_eq!(moved.with_timezone(&Local).date_naive(), day);
    assert_eq!(
        moved - start,
        ChronoDuration::days(7) * -1,
        "same time of day"
    );
    f.store.read_with(cx, |s, _| {
        assert_eq!(
            s.snapshot.docs.last().map(|d| d.id.clone()),
            Some(meeting.clone()),
            "the list follows the new date"
        )
    });
    // A typed start time keeps the length; a bad one changes nothing.
    f.pane.update_in(cx, |p, window, cx| {
        p.apply_when_time("9:05 am", false, window, cx)
    });
    cx.run_until_parked();
    let timed = f.library.load(&meeting).unwrap();
    let local = timed
        .meeting
        .as_ref()
        .unwrap()
        .started_at
        .unwrap()
        .with_timezone(&Local);
    assert_eq!((local.hour(), local.minute()), (9, 5));
    assert_eq!(local.day(), day.day());
    f.pane.update_in(cx, |p, window, cx| {
        p.apply_when_time("soon", false, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        f.library
            .load(&meeting)
            .unwrap()
            .meeting
            .unwrap()
            .started_at,
        timed.meeting.unwrap().started_at
    );
}

#[gpui::test]
fn a_finished_summary_counts_as_notes_before_the_store_catches_up(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let meeting = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .map(|d| d.id.clone())
            .unwrap()
    });
    f.store
        .update(cx, |s, cx| s.open(Some(meeting.clone()), cx));
    cx.run_until_parked();
    // Notes Done arrives before the store re-reads the note: the page must
    // not fall back to "no notes yet" (transcript, player, card) for a frame.
    f.pane.update(cx, |p, _| {
        assert!(!p.has_enhanced());
        p.notes_landed();
        assert!(p.has_enhanced());
    });
}

#[test]
fn an_answer_splits_into_the_sentences_that_can_carry_a_time() {
    let answer = "### Decisions\n\n- Ana wants import to be optional. Dev suggested the empty state.\nNot yet?";
    assert_eq!(
        super::ask::answer_sentences(answer),
        vec![
            String::new(),
            "Ana wants import to be optional.".to_string(),
            "Dev suggested the empty state.".to_string(),
            "Not yet?".to_string(),
        ],
        "headings never link; each sentence keeps its own place"
    );
    assert_eq!(
        super::ask::answer_sentences("Version 2.5 ships."),
        vec!["Version 2.5 ships.".to_string()],
        "a decimal point does not end a sentence"
    );
}

#[test]
fn an_unnamed_user_reads_me_and_is_found_by_the_summary_label() {
    let mut t = Transcript::new();
    t.apply(utterance("a", Source::Mic, 0, "Hello", true));
    t.apply(utterance("b", Source::System, 5_000, "Hi there", true));
    let rows = transcript_rows(&t, None, None, &HashSet::new());
    let user = super::transcript::unnamed_user(&rows).expect("the user's line");
    assert_eq!(user.label, "Me");
    assert_eq!(
        cap_meetings::transcript::SpeakerLabel::User.english(None),
        "You",
        "AI notes keep calling the user You, so summary pills map it back"
    );
    let named = transcript_rows(&t, None, Some("Ada"), &HashSet::new());
    assert!(
        super::transcript::unnamed_user(&named).is_none(),
        "a named user has no stand-in"
    );
}

#[test]
fn summary_points_link_to_the_lines_they_came_from() {
    let turns: Vec<(String, String, u64, String)> = [
        (
            "Let's start with last week's numbers, we came in under.",
            "You",
            1_000,
            "u1",
        ),
        (
            "Events is the big one, so I'd move that budget into the launch video.",
            "Farah",
            14_000,
            "u2",
        ),
        (
            "The migration still needs an owner, nobody has six free weeks.",
            "Gus",
            31_000,
            "u3",
        ),
        (
            "Then let's bring in a contractor. Gus, can you check the terms with legal?",
            "You",
            44_000,
            "u4",
        ),
    ]
    .into_iter()
    .map(|(t, l, s, i)| (t.to_string(), l.to_string(), s, i.to_string()))
    .collect();
    let points = vec![
        (2, "Move the events budget to the launch video".to_string()),
        (5, "Quarterly churn rose sharply in Europe".to_string()),
    ];
    let links = super::pane::link_points(points, turns, None);
    assert_eq!(links.len(), 1, "only the point that was said gets a link");
    assert_eq!(links[0].block, 2);
    assert_eq!(links[0].text, "Move the events budget to the launch video");
    assert_eq!(links[0].start_ms, 14_000);
    assert_eq!(links[0].ids, vec!["u2".to_string()]);
}

#[gpui::test]
fn the_page_items_sit_ahead_of_the_lines_and_room_after_them(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let palette = super::style::Palette::new(&Theme::light());
    let transcript = cx.update(|_, cx| {
        cx.new(|cx| {
            super::transcript::TranscriptView::new(gpui::WeakEntity::new_invalid(), palette, cx)
        })
    });
    let count =
        |cx: &mut VisualTestContext| transcript.read_with(cx, |t, _| t.list_state().item_count());
    assert_eq!(count(cx), 0);
    let render: super::transcript::LeadRender =
        std::rc::Rc::new(|_, _, _| gpui::IntoElement::into_any_element(gpui::div()));
    transcript.update(cx, |t, cx| t.set_lead(Some((3, render, 100.)), cx));
    assert_eq!(
        count(cx),
        4,
        "three page items and the room after the lines"
    );
    transcript.update(cx, |t, cx| t.set_lead(None, cx));
    assert_eq!(count(cx), 0, "taking the page away leaves only the lines");
}

#[test]
fn a_summary_preview_is_its_first_paragraph_cut_on_a_word() {
    let mut doc = Document::from_markdown(
        "### Summary\n\nQ3 spend came in under plan.\n\n- Move the events budget",
    );
    for block in &mut doc.blocks {
        block.origin = cap_notes::Origin::Generated;
    }
    assert_eq!(
        super::pane::summary_preview(&doc).as_deref(),
        Some("Q3 spend came in under plan.")
    );
    let long = format!("{} end", "word ".repeat(60));
    let mut doc = Document::from_markdown(&long);
    doc.blocks[0].origin = cap_notes::Origin::Generated;
    let preview = super::pane::summary_preview(&doc).unwrap();
    assert!(preview.ends_with('\u{2026}') && preview.chars().count() <= 181);
    assert!(!preview.contains("wor\u{2026}"), "cut on a word: {preview}");
    let typed = Document::from_markdown("My own words");
    assert_eq!(
        super::pane::summary_preview(&typed),
        None,
        "only Cap's text"
    );
}

#[test]
fn a_trial_asks_once_its_notes_are_written_and_paid_asks_mid_call() {
    use super::ask::{Lock, lock_for, upgrade_refused};
    use crate::meetings::AiAccess;
    let trial = AiAccess::Trial { remaining: 2 };
    assert_eq!(
        lock_for(trial, false, true),
        Some(Lock::NotesFirst),
        "mid-call, before any notes"
    );
    assert_eq!(
        lock_for(trial, false, false),
        Some(Lock::NotesFirst),
        "after the call, before its notes"
    );
    assert_eq!(lock_for(trial, true, false), None, "notes written");
    assert_eq!(
        lock_for(AiAccess::Ready, false, true),
        None,
        "paid, mid-call"
    );
    assert_eq!(lock_for(AiAccess::Ready, false, false), None);
    assert_eq!(
        lock_for(AiAccess::NeedsSignIn, false, true),
        Some(Lock::SignIn),
        "signed out stays locked mid-call"
    );
    assert_eq!(
        lock_for(AiAccess::NeedsUpgrade, false, true),
        Some(Lock::Upgrade),
        "a used-up trial stays locked mid-call"
    );
    assert_eq!(lock_for(AiAccess::NeedsUpgrade, true, false), None);
    assert_eq!(
        lock_for(AiAccess::Trial { remaining: 0 }, false, false),
        Some(Lock::Upgrade),
        "no free meetings left"
    );
    assert_eq!(lock_for(AiAccess::Unavailable, false, true), None);

    assert_eq!(upgrade_refused(trial, false, true), Lock::NotesFirst);
    assert_eq!(upgrade_refused(trial, false, false), Lock::NotesFirst);
    assert_eq!(
        upgrade_refused(AiAccess::NeedsUpgrade, false, false),
        Lock::Upgrade
    );
    assert_eq!(upgrade_refused(AiAccess::Ready, false, true), Lock::Upgrade);
}

fn ask_panel(cx: &mut TestAppContext) -> (Entity<super::ask::AskPanel>, &mut VisualTestContext) {
    let palette = Palette::new(&Theme::light());
    cx.add_window_view(|window, cx| super::ask::AskPanel::new(palette, window, cx))
}

#[gpui::test]
fn a_trial_question_mid_call_waits_for_the_notes_without_offering_pro(cx: &mut TestAppContext) {
    use crate::{i18n::tr, meetings::AiAccess};
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        crate::meetings::Meetings::install_for_tests(
            Default::default(),
            dir.path().join("calendar"),
            cx,
        )
    });
    let (ask, cx) = ask_panel(cx);
    let trial = AiAccess::Trial { remaining: 2 };
    ask.update(cx, |a, cx| {
        a.set_doc(Some("doc".into()), cx);
        a.set_access(trial, false, true, cx);
        a.submit(Some("What did we decide?".into()), cx);
    });
    let notes_first = (tr::cap_ai::ask::locked_notes_first(), None);
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![notes_first],
        "mid-call: held with the short message, no Get Cap Pro"
    );
    assert!(!ask.read_with(cx, |a, _| a.pro_tag()), "no Cap Pro tag");
    // Refused by the server in the same state: still the message.
    ask.update(cx, |a, _| a.refused_by_server("And the dates?"));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![notes_first, notes_first]
    );

    ask.update(cx, |a, cx| a.set_access(trial, false, false, cx));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![notes_first, notes_first],
        "after Stop, still waiting for the notes"
    );

    let ready = (tr::cap_ai::ask::ready(), Some(tr::cap_ai::ask::send_now()));
    ask.update(cx, |a, cx| a.set_access(trial, true, false, cx));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![ready, ready],
        "notes written: the questions can be sent"
    );
    assert!(!ask.read_with(cx, |a, _| a.pro_tag()));
}

#[gpui::test]
fn a_question_mid_call_on_a_paid_plan_is_not_held(cx: &mut TestAppContext) {
    use crate::meetings::AiAccess;
    let (ask, cx) = ask_panel(cx);
    ask.update(cx, |a, cx| {
        a.set_doc(Some("doc".into()), cx);
        a.set_access(AiAccess::Ready, false, true, cx);
    });
    assert!(!ask.read_with(cx, |a, _| a.pro_tag()));
    ask.update(cx, |a, _| a.refused_by_server("What did we decide?"));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![(
            crate::i18n::tr::cap_ai::ask::ready(),
            Some(crate::i18n::tr::cap_ai::ask::send_now())
        )],
        "nothing holds a paid question"
    );
}

#[gpui::test]
fn a_free_meeting_out_of_questions_offers_pro_not_ask_now(cx: &mut TestAppContext) {
    use crate::{i18n::tr, meetings::AiAccess};
    let (ask, cx) = ask_panel(cx);
    let upgrade = (
        tr::cap_ai::ask::locked_upgrade(),
        Some(tr::cap_ai::card::get_pro()),
    );
    for access in [AiAccess::Trial { remaining: 2 }, AiAccess::NeedsUpgrade] {
        ask.update(cx, |a, cx| {
            a.set_doc(Some(format!("doc-{access:?}")), cx);
            a.set_access(access, true, false, cx);
            a.refused_by_server("Who takes the Friday call?");
        });
        assert_eq!(
            ask.read_with(cx, |a, _| a.held_copy()),
            vec![upgrade],
            "{access:?}: notes written and still refused, so the free questions are used"
        );
    }

    ask.update(cx, |a, cx| a.set_access(AiAccess::Ready, true, false, cx));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![(tr::cap_ai::ask::ready(), Some(tr::cap_ai::ask::send_now()))],
        "after Cap Pro the question can be sent"
    );
}

#[gpui::test]
fn a_used_up_trial_is_still_offered_pro(cx: &mut TestAppContext) {
    use crate::{i18n::tr, meetings::AiAccess};
    let (ask, cx) = ask_panel(cx);
    ask.update(cx, |a, cx| {
        a.set_doc(Some("doc".into()), cx);
        a.set_access(AiAccess::NeedsUpgrade, false, true, cx);
        a.refused_by_server("What did we decide?");
    });
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![(
            tr::cap_ai::ask::locked_upgrade(),
            Some(tr::cap_ai::card::get_pro())
        )]
    );
    assert!(ask.read_with(cx, |a, _| a.pro_tag()));
}

#[gpui::test]
fn a_held_question_follows_the_access_it_is_shown_under(cx: &mut TestAppContext) {
    use crate::{i18n::tr, meetings::AiAccess};
    let (ask, cx) = ask_panel(cx);
    let trial = AiAccess::Trial { remaining: 1 };
    ask.update(cx, |a, cx| {
        a.set_doc(Some("doc".into()), cx);
        a.set_access(trial, false, false, cx);
        a.refused_by_server("What did we decide?");
    });
    let notes_first = (tr::cap_ai::ask::locked_notes_first(), None);
    let upgrade = (
        tr::cap_ai::ask::locked_upgrade(),
        Some(tr::cap_ai::card::get_pro()),
    );
    let sign_in = (
        tr::cap_ai::ask::locked_sign_in(),
        Some(tr::cap_ai::card::sign_in()),
    );
    assert_eq!(ask.read_with(cx, |a, _| a.held_copy()), vec![notes_first]);

    ask.update(cx, |a, cx| {
        a.set_access(AiAccess::NeedsUpgrade, false, false, cx)
    });
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![upgrade],
        "last free meeting used elsewhere: offered Cap Pro"
    );

    ask.update(cx, |a, cx| a.set_access(trial, false, false, cx));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![notes_first],
        "a free meeting back: waits for the notes again"
    );

    ask.update(cx, |a, cx| {
        a.set_access(AiAccess::NeedsSignIn, false, false, cx)
    });
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![sign_in],
        "signed out: asked to sign in"
    );

    ask.update(cx, |a, cx| {
        a.set_access(AiAccess::NeedsUpgrade, false, false, cx)
    });
    assert_eq!(ask.read_with(cx, |a, _| a.held_copy()), vec![upgrade]);

    ask.update(cx, |a, cx| a.set_access(AiAccess::Ready, false, false, cx));
    assert_eq!(
        ask.read_with(cx, |a, _| a.held_copy()),
        vec![(tr::cap_ai::ask::ready(), Some(tr::cap_ai::ask::send_now()))],
        "upgraded: the question can be sent"
    );
}

/// Voice choices on a finished meeting made while the documents writer is
/// busy: the transcript shows them once the write lands, without reopening.
#[gpui::test]
fn the_transcript_shows_voice_choices_saved_by_a_busy_writer(cx: &mut TestAppContext) {
    use crate::meetings::SpeakerRef;
    let (meetings, doc, _dir) = crate::meetings::tests::voice_choice_meeting(cx);
    let meta = cx
        .update(|cx| super::store::library(cx))
        .and_then(|library| library.load(&doc).ok())
        .expect("the meeting is saved");
    let palette = Palette::new(&Theme::light());
    let cx = cx.add_empty_window();
    let view = cx.update(|_, cx| {
        cx.new(|cx| {
            super::transcript::TranscriptView::new(gpui::WeakEntity::new_invalid(), palette, cx)
        })
    });
    view.update(cx, |t, cx| t.set_doc(Some(meta), cx));
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| view.read_with(cx, |t, _| t.voice_choices_shown());
    assert_eq!(shown(cx), (vec![], vec![]));

    super::hold_writer();
    meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, SpeakerRef::Id(2), true, cx)
        })
        .expect("voice 2 was in the notes");
    meetings
        .update(cx, |m, cx| m.set_not_me(&doc, 1, true, cx))
        .expect("voice 1 was the user");
    cx.run_until_parked();
    super::release_writer();
    cx.run_until_parked();

    assert_eq!(
        shown(cx),
        (vec!["m2".to_string()], vec!["m1".to_string()]),
        "both choices show once they are saved"
    );
}

/// "That's not me" on a finished meeting while the documents writer is
/// busy: the toast waits for the choice to be saved and names the voice as
/// it is now, never the user it replaced.
#[gpui::test]
fn the_not_me_toast_names_the_voice_once_the_choice_is_saved(cx: &mut TestAppContext) {
    use crate::i18n::tr;
    use std::{cell::RefCell, rc::Rc};
    let (meetings, doc, _dir) = crate::meetings::tests::voice_choice_meeting(cx);
    super::hold_writer();
    meetings
        .update(cx, |m, cx| m.set_not_me(&doc, 1, true, cx))
        .expect("voice 1 was the user");
    let message = cx.update(|cx| super::transcript::not_me_message(doc.clone(), 1, true, cx));
    let shown: Rc<RefCell<Option<String>>> = Rc::default();
    {
        let shown = shown.clone();
        cx.spawn(|_| async move { *shown.borrow_mut() = Some(message.await.to_string()) })
            .detach();
    }
    cx.run_until_parked();
    assert_eq!(*shown.borrow(), None, "no toast while the choice is queued");
    super::release_writer();
    cx.run_until_parked();
    let now = meetings
        .update(cx, |m, _| {
            m.transcript(&doc).map(|t| {
                super::export::word_speaker(&t.speaker(Source::System, None, Some(1)), None)
            })
        })
        .unwrap();
    assert_ne!(now, tr::documents::transcript::you(), "no longer the user");
    assert_eq!(
        shown.borrow().as_deref(),
        Some(tr::documents::toast::moved_line(&now).to_string().as_str())
    );
}

struct PageHost {
    transcript: Entity<super::transcript::TranscriptView>,
}

impl gpui::Render for PageHost {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _, div};
        div().size_full().child(self.transcript.clone())
    }
}

struct PageSummary {
    tall: bool,
    renders: usize,
    selector: &'static str,
    height: f32,
}

impl gpui::Render for PageSummary {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, Styled as _, div, px};
        self.renders += 1;
        let selector = self.selector;
        div()
            .debug_selector(move || selector.into())
            .w_full()
            .h(px(if self.tall {
                self.height * 3.
            } else {
                self.height
            }))
    }
}

#[gpui::test]
fn typing_in_the_page_summary_leaves_the_lines_alone(cx: &mut TestAppContext) {
    use gpui::{IntoElement as _, ParentElement as _, Styled as _, div, px};
    let palette = super::style::Palette::new(&Theme::light());
    let (host, cx) = cx.add_window_view(|_, cx| PageHost {
        transcript: cx.new(|cx| {
            super::transcript::TranscriptView::new(gpui::WeakEntity::new_invalid(), palette, cx)
        }),
    });
    let transcript = host.read_with(cx, |h, _| h.transcript.clone());
    let view = |selector: &'static str, height: f32, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            cx.new(|_| PageSummary {
                tall: false,
                renders: 0,
                selector,
                height,
            })
        })
    };
    let header = view("page-header", 50., cx);
    let summary = view("page-summary", 40., cx);
    let (h, s) = (header.clone(), summary.clone());
    let render: super::transcript::LeadRender = std::rc::Rc::new(move |index, _, _| match index {
        0 => div().w_full().child(h.clone()).into_any_element(),
        1 => div().w_full().child(s.clone()).into_any_element(),
        _ => div().w_full().h(px(30.)).into_any_element(),
    });
    // Room after the lines so the page is taller than the window and can
    // scroll past its header.
    transcript.update(cx, |t, cx| t.set_lead(Some((3, render, 1000.)), cx));
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    let lines = |cx: &mut VisualTestContext| transcript.read_with(cx, |t, cx| t.lines_renders(cx));
    let heading = |cx: &mut VisualTestContext| {
        transcript
            .read_with(cx, |t, _| t.list_state().bounds_for_item(2))
            .expect("the heading is laid out")
    };
    let placed = |cx: &mut VisualTestContext| cx.debug_bounds("page-summary").expect("drawn");
    let drawn = lines(cx);
    assert!(drawn > 0);
    assert_eq!(
        cx.debug_bounds("page-header").expect("drawn").bottom(),
        placed(cx).top(),
        "the summary follows the header"
    );
    assert_eq!(
        heading(cx).top(),
        placed(cx).bottom(),
        "the heading follows the summary"
    );

    let before = summary.read_with(cx, |s, _| s.renders);
    summary.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(
        summary.read_with(cx, |s, _| s.renders) > before,
        "the summary repaints"
    );
    assert_eq!(
        lines(cx),
        drawn,
        "a key in the summary leaves the lines alone"
    );

    summary.update(cx, |s, cx| {
        s.tall = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(placed(cx).size.height, px(120.));
    assert_eq!(
        heading(cx).top(),
        placed(cx).bottom(),
        "a taller summary moves the lines down with it"
    );
    assert!(lines(cx) > drawn);

    let drawn = lines(cx);
    transcript.update(cx, |t, cx| t.set_width(500., cx));
    cx.run_until_parked();
    assert!(lines(cx) > drawn, "a change to the lines repaints them");

    // Scrolled past the header: like the list's own items, it is no longer
    // built, while the summary still shows.
    transcript.update(cx, |t, cx| {
        t.list_state().scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(0.),
        });
        t.changed(cx);
    });
    cx.run_until_parked();
    let header_renders = header.read_with(cx, |h, _| h.renders);
    summary.update(cx, |_, cx| cx.notify());
    header.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(
        header.read_with(cx, |h, _| h.renders),
        header_renders,
        "a header scrolled out of view is not drawn"
    );
    assert_eq!(placed(cx).top(), px(0.), "the summary sits at the top");
}

#[test]
fn the_writing_line_names_the_connection_only_when_offline() {
    use super::bar::writing_line;
    assert_eq!(
        writing_line(None),
        crate::i18n::tr::documents::notes::writing()
    );
    assert_eq!(writing_line(Some(true)), "Waiting for a connection…");
    assert_eq!(
        writing_line(Some(false)),
        "Cap AI is having trouble. Trying again…"
    );
}

#[test]
fn an_answer_that_stops_partway_does_not_blame_the_connection() {
    use crate::meetings::NotesError;
    let text = super::pane::notes_error_text(&NotesError::Interrupted("cut".into()));
    assert_eq!(text, "Cap AI stopped partway.");
    assert_ne!(
        text,
        super::pane::notes_error_text(&NotesError::Offline("cut".into()))
    );
}

#[gpui::test]
fn a_sign_in_request_does_not_follow_a_different_note(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let meeting = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .unwrap()
            .id
            .clone()
    });
    f.pane.update(cx, |p, _| p.write_after_sign_in = true);
    f.store.update(cx, |s, cx| s.open(Some(meeting), cx));
    cx.run_until_parked();
    assert!(!f.pane.read_with(cx, |p, _| p.write_after_sign_in));
}

#[gpui::test]
fn a_background_notes_failure_does_not_start_a_manual_retry(cx: &mut TestAppContext) {
    use crate::meetings::{MeetingEvent, Meetings, NotesError, NotesStage};
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .unwrap()
            .id
            .clone()
    });
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    after_queued_saves(cx);
    for stage in [
        NotesStage::Started,
        NotesStage::Failed(NotesError::Interrupted("offline".into())),
    ] {
        meetings.update(cx, |_, cx| {
            cx.emit(MeetingEvent::NotesProgress {
                doc_id: id.clone(),
                stage,
            });
        });
        cx.run_until_parked();
    }
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    after_queued_saves(cx);
    assert!(!notes_started(&id, cx));
}

#[gpui::test]
fn a_title_sent_with_notes_that_failed_goes_back_to_the_saved_one(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .unwrap()
            .id
            .clone()
    });
    f.store.update(cx, |s, cx| {
        s.rename(&id, "", Some("Meeting at 5:46 PM".into()), cx)
    });
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    let title = f.pane.read_with(cx, |p, _| p.title.clone());
    let shown = |cx: &mut VisualTestContext| title.read_with(cx, |t, _| t.text().to_string());

    // Cap AI's title lands with the first words, then the notes fail.
    f.pane.update_in(cx, |p, window, cx| {
        p.land_title("Roadmap review", window, cx)
    });
    assert_eq!(shown(cx), "Roadmap review");
    f.pane
        .update_in(cx, |p, window, cx| p.unland_title(window, cx));
    assert_eq!(
        shown(cx),
        "Meeting at 5:46 PM",
        "the page shows what is saved"
    );
    assert_eq!(f.library.load(&id).unwrap().title, "Meeting at 5:46 PM");

    // A title the person changed stays theirs.
    f.pane.update_in(cx, |p, window, cx| {
        p.land_title("Roadmap review", window, cx)
    });
    cx.update(|window, cx| {
        title.update(cx, |t, cx| t.replace_text_in_range(None, " v2", window, cx))
    });
    f.pane
        .update_in(cx, |p, window, cx| p.unland_title(window, cx));
    let kept = shown(cx);
    assert!(kept.contains("v2"), "{kept}");
    assert_ne!(kept, "Meeting at 5:46 PM");
}

/// A library of notes on disk, open in a window that draws the pane, so keys
/// go through the editors' real input path.
fn drawn_pane<'a>(
    cx: &'a mut TestAppContext,
    docs: &[(DocKind, &str, Option<&str>)],
) -> (
    tempfile::TempDir,
    Library,
    Vec<String>,
    Entity<Pane>,
    Entity<DocStore>,
    &'a mut VisualTestContext,
) {
    use gpui::{px, size};
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    let mut ids = Vec::new();
    for (i, (kind, notes, summary)) in docs.iter().enumerate() {
        let mut meta = library
            .create(
                kind.clone(),
                now - ChronoDuration::minutes(i as i64),
                i as u64,
            )
            .unwrap();
        // A note written "untitled: ..." is left without a title.
        let (title, notes) = match notes.strip_prefix("untitled: ") {
            Some(body) => (String::new(), body),
            None => (format!("Doc {i}"), *notes),
        };
        meta.title_is_auto = title.is_empty();
        meta.title = title;
        if *kind == DocKind::Meeting {
            meta.meeting = Some(MeetingDetails {
                started_at: Some(now),
                duration_ms: 60_000,
                has_enhanced: summary.is_some(),
                ..MeetingDetails::default()
            });
        }
        library.save(&meta).unwrap();
        library
            .write_notes(&meta.id, &Document::from_markdown(notes).to_json())
            .unwrap();
        if let Some(summary) = summary {
            let mut page = Document::from_markdown(summary);
            for block in &mut page.blocks {
                block.origin = cap_notes::Origin::Generated;
            }
            library.write_enhanced(&meta.id, &page.to_json()).unwrap();
        }
        ids.push(meta.id.clone());
    }
    let lib = library.clone();
    let (host, cx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| DocStore::with_library(Some(lib), cx));
        let pane = cx.new(|cx| {
            Pane::new(
                store.clone(),
                gpui::WeakEntity::new_invalid(),
                &Theme::light(),
                window,
                cx,
            )
        });
        PaneHost { pane, store }
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    let (pane, store) = host.read_with(cx, |h, _| (h.pane.clone(), h.store.clone()));
    (dir, library, ids, pane, store, cx)
}

fn summary_markdown(library: &Library, id: &str) -> String {
    library
        .read_enhanced(id)
        .unwrap()
        .and_then(|json| Document::from_json(&json).ok())
        .map(|d| d.to_markdown())
        .unwrap_or_default()
}

/// Each way the open note gets saved: the typing pause, leaving the field,
/// switching notes, closing the window.
fn every_save_trigger(
    pane: &Entity<Pane>,
    store: &Entity<DocStore>,
    other: &str,
    cx: &mut VisualTestContext,
    check: &dyn Fn(&mut VisualTestContext, &str),
) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(900));
    cx.run_until_parked();
    check(cx, "after the typing pause");
    pane.update_in(cx, |p, window, cx| p.focus_title(window, cx));
    cx.run_until_parked();
    check(cx, "after leaving the field");
    store.update(cx, |s, cx| s.open(Some(other.to_string()), cx));
    cx.run_until_parked();
    check(cx, "after switching notes");
    pane.update(cx, |p, cx| p.closing(cx));
    cx.run_until_parked();
    check(cx, "after closing");
}

/// A meeting started from outside the window (a shortcut, the call prompt,
/// the tray) opens with the cursor in its notes, open already or not, so
/// the first thing typed is kept instead of going nowhere.
#[gpui::test]
fn a_meeting_started_from_outside_the_window_opens_ready_to_type(cx: &mut TestAppContext) {
    let (_dir, _library, ids, pane, store, cx) = drawn_pane(
        cx,
        &[(DocKind::Meeting, "", None), (DocKind::Meeting, "", None)],
    );
    store.update(cx, |s, cx| s.open(Some(ids[0].clone()), cx));
    cx.run_until_parked();
    let notes = pane.read_with(cx, |p, _| p.notes.clone());
    let typed = |cx: &mut VisualTestContext| {
        notes.read_with(cx, |e, _| e.document().to_markdown().trim().to_string())
    };
    cx.simulate_input("lost");
    cx.run_until_parked();
    assert_eq!(typed(cx), "", "nothing has the cursor before");

    let id = ids[1].clone();
    pane.update_in(cx, |p, window, cx| p.focus_body_when_open(&id, window, cx));
    store.update(cx, |s, cx| s.open(Some(ids[1].clone()), cx));
    cx.run_until_parked();
    cx.simulate_input("Ask about pricing");
    cx.run_until_parked();
    assert_eq!(
        typed(cx),
        "Ask about pricing",
        "the note that loads takes the keys"
    );

    pane.update_in(cx, |p, window, cx| {
        p.show_view(View::Generated, window, cx);
        window.blur();
    });
    pane.update_in(cx, |p, window, cx| p.focus_body_when_open(&id, window, cx));
    cx.run_until_parked();
    cx.simulate_input(" now");
    cx.run_until_parked();
    assert_eq!(
        typed(cx),
        "Ask about pricing now",
        "the note already open takes them too"
    );
}

#[gpui::test]
fn a_key_typed_before_the_saved_note_loads_never_costs_the_saved_text(cx: &mut TestAppContext) {
    let (_dir, library, ids, pane, store, cx) = drawn_pane(
        cx,
        &[
            (DocKind::Note, "First note", None),
            (DocKind::Note, "The saved second note", None),
        ],
    );
    store.update(cx, |s, cx| s.open(Some(ids[0].clone()), cx));
    cx.run_until_parked();
    pane.update_in(cx, |p, window, cx| p.focus_body(window, cx));
    cx.run_until_parked();
    // Switch, and type one key before the saved text has loaded.
    store.update(cx, |s, cx| s.open(Some(ids[1].clone()), cx));
    cx.simulate_input("x");
    cx.run_until_parked();
    let notes = pane.read_with(cx, |p, _| p.notes.clone());
    assert_eq!(
        notes.read_with(cx, |e, _| e.document().to_markdown().trim().to_string()),
        "The saved second note",
        "the page shows the saved text"
    );
    let (lib, id) = (library.clone(), ids[1].clone());
    every_save_trigger(&pane, &store, &ids[0], cx, &|_, when| {
        assert_eq!(
            notes_markdown(&lib, &id).trim(),
            "The saved second note",
            "the saved text is still on disk {when}"
        );
    });
}

#[gpui::test]
fn a_key_typed_before_the_saved_summary_loads_never_costs_the_saved_summary(
    cx: &mut TestAppContext,
) {
    let (_dir, library, ids, pane, store, cx) = drawn_pane(
        cx,
        &[
            (DocKind::Meeting, "", Some("The first summary.")),
            (DocKind::Meeting, "", Some("The saved second summary.")),
        ],
    );
    store.update(cx, |s, cx| s.open(Some(ids[0].clone()), cx));
    cx.run_until_parked();
    pane.update_in(cx, |p, window, cx| {
        p.show_view(View::Generated, window, cx);
        p.focus_body(window, cx);
    });
    cx.run_until_parked();
    store.update(cx, |s, cx| s.open(Some(ids[1].clone()), cx));
    cx.simulate_input("x");
    cx.run_until_parked();
    let enhanced = pane.read_with(cx, |p, _| p.enhanced.clone());
    assert_eq!(
        enhanced.read_with(cx, |e, _| e.document().to_markdown().trim().to_string()),
        "The saved second summary.",
        "the page shows the saved summary"
    );
    let (lib, id) = (library.clone(), ids[1].clone());
    every_save_trigger(&pane, &store, &ids[0], cx, &|_, when| {
        assert_eq!(
            summary_markdown(&lib, &id).trim(),
            "The saved second summary.",
            "the saved summary is still on disk {when}"
        );
    });
}

#[gpui::test]
fn a_note_that_fails_to_load_stays_read_only_and_is_never_saved_over(cx: &mut TestAppContext) {
    let (_dir, library, ids, pane, store, cx) = drawn_pane(
        cx,
        &[
            (DocKind::Note, "First note", None),
            (DocKind::Note, "Second note", None),
        ],
    );
    // Its saved notes exist but cannot be understood.
    let path = library
        .doc_dir(&ids[1])
        .unwrap()
        .join(cap_meetings::library::NOTES_FILE);
    std::fs::write(&path, "{ not a page").unwrap();
    store.update(cx, |s, cx| s.open(Some(ids[0].clone()), cx));
    cx.run_until_parked();
    pane.update_in(cx, |p, window, cx| p.focus_body(window, cx));
    cx.run_until_parked();
    store.update(cx, |s, cx| s.open(Some(ids[1].clone()), cx));
    cx.run_until_parked();
    cx.simulate_input("typed");
    cx.run_until_parked();
    let notes = pane.read_with(cx, |p, _| p.notes.clone());
    assert!(
        notes.read_with(cx, |e, _| e.is_read_only()),
        "a page that did not load is read-only"
    );
    assert_eq!(
        notes.read_with(cx, |e, _| e.document().to_markdown().trim().to_string()),
        "",
        "nothing typed lands on it"
    );
    every_save_trigger(&pane, &store, &ids[0], cx, &|_, when| {
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ not a page",
            "the unreadable file is untouched {when}"
        );
    });
}

#[gpui::test]
fn leaving_an_untitled_note_before_it_loads_never_deletes_it(cx: &mut TestAppContext) {
    let (_dir, library, ids, pane, store, cx) = drawn_pane(
        cx,
        &[
            (DocKind::Note, "Titled note", None),
            (DocKind::Note, "untitled: Untitled but written", None),
        ],
    );
    store.update(cx, |s, cx| s.open(Some(ids[0].clone()), cx));
    cx.run_until_parked();
    // Open it and leave again before its text has loaded.
    store.update(cx, |s, cx| s.open(Some(ids[1].clone()), cx));
    pane.read_with(cx, |p, cx| {
        let doc = p.doc.as_ref().expect("open");
        assert!(doc.title.is_empty() && doc.title_is_auto, "untitled");
        assert!(p.title.read(cx).text().is_empty());
    });
    store.update(cx, |s, cx| s.open(Some(ids[0].clone()), cx));
    cx.run_until_parked();
    assert_eq!(
        notes_markdown(&library, &ids[1]).trim(),
        "Untitled but written",
        "a note left before it loaded is kept, not tidied away"
    );
}

#[gpui::test]
fn notes_are_written_from_what_was_typed_not_a_save_still_queued(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let first = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes.update(cx, |e, cx| {
            e.apply(
                |ed| {
                    ed.select_all();
                    ed.insert_text("Typed just now")
                },
                cx,
            )
        });
    });
    cx.run_until_parked();
    // Write is clicked while the flushed save is still queued on the writer.
    super::writer::hold();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    f.pane.update_in(cx, |pane, _, cx| {
        pane.flush_saves(cx);
        let (seen, library, id) = (seen.clone(), f.library.clone(), first.clone());
        pane.after_saves(cx, move |_| {
            *seen.borrow_mut() = Some(notes_markdown(&library, &id));
            gpui::Task::ready(())
        })
        .detach();
    });
    super::writer::release();
    cx.run_until_parked();
    assert_eq!(
        seen.borrow().as_deref().map(str::trim),
        Some("Typed just now"),
        "writing starts from the notes as typed"
    );
}

#[gpui::test]
fn reopening_a_note_waits_for_its_queued_save(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let (first, second) = f.store.read_with(cx, |s, _| {
        (s.snapshot.docs[0].id.clone(), s.snapshot.docs[1].id.clone())
    });
    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes.update(cx, |e, cx| {
            e.apply(
                |ed| {
                    ed.select_all();
                    ed.insert_text("Typed before leaving")
                },
                cx,
            )
        });
    });
    // Leave and come back while the save made on leaving is still queued.
    super::writer::hold();
    f.store.update(cx, |s, cx| s.open(Some(second), cx));
    cx.run_until_parked();
    f.store.update(cx, |s, cx| s.open(Some(first.clone()), cx));
    cx.run_until_parked();
    super::writer::release();
    cx.run_until_parked();
    f.pane.read_with(cx, |pane, cx| {
        assert_eq!(
            pane.notes.read(cx).document().to_markdown().trim(),
            "Typed before leaving",
            "the note opens with the edits made just before leaving it"
        );
    });
    assert_eq!(
        notes_markdown(&f.library, &first).trim(),
        "Typed before leaving"
    );
}

struct PaneHost {
    pane: Entity<Pane>,
    store: Entity<DocStore>,
}

impl gpui::Render for PaneHost {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _, div};
        div().size_full().child(self.pane.clone())
    }
}

/// The real page: a finished meeting with Cap's notes and its lines, drawn in
/// a window. Its header and summary float over the lines; a key in the
/// summary redraws neither the lines nor the header, a key in the title
/// redraws the header.
#[gpui::test]
fn the_real_page_header_and_summary_float_over_the_lines(cx: &mut TestAppContext) {
    use gpui::{px, size};
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    let mut meta = library.create(DocKind::Meeting, now, 0).unwrap();
    meta.title = "Weekly sync".into();
    meta.title_is_auto = false;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(now),
        duration_ms: 60_000,
        has_enhanced: true,
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();
    let mut summary = Document::from_markdown("### Summary\n\nWe shipped the page.");
    for block in &mut summary.blocks {
        block.origin = cap_notes::Origin::Generated;
    }
    library
        .write_enhanced(&meta.id, &summary.to_json())
        .unwrap();
    let mut lines = Transcript::new();
    lines.apply(utterance(
        "u1",
        Source::Mic,
        0,
        "We shipped the page today.",
        true,
    ));
    lines.apply(utterance(
        "u2",
        Source::System,
        4_000,
        "Great work, everyone.",
        true,
    ));
    let lib = library.clone();
    let (host, cx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| DocStore::with_library(Some(lib), cx));
        let pane = cx.new(|cx| {
            Pane::new(
                store.clone(),
                gpui::WeakEntity::new_invalid(),
                &Theme::light(),
                window,
                cx,
            )
        });
        PaneHost { pane, store }
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    let (pane, store) = host.read_with(cx, |h, _| (h.pane.clone(), h.store.clone()));
    store.update(cx, |s, cx| s.open(Some(meta.id.clone()), cx));
    cx.run_until_parked();
    let transcript = pane.read_with(cx, |p, _| p.transcript.clone());
    transcript.update(cx, |t, cx| t.load_for_test(&lines, cx));
    pane.update_in(cx, |p, window, cx| p.show_view(View::Generated, window, cx));
    cx.run_until_parked();
    assert!(
        pane.read_with(cx, |p, _| p.page_mode()),
        "a finished meeting with notes and lines shows as one page"
    );
    let (header_h, summary_h) =
        transcript.read_with(cx, |t, _| (t.float_height(0), t.float_height(1)));
    assert!(
        header_h > px(0.) && summary_h > px(0.),
        "both float over the lines"
    );

    let lines = |cx: &mut VisualTestContext| transcript.read_with(cx, |t, cx| t.lines_renders(cx));
    let headers = |cx: &mut VisualTestContext| pane.read_with(cx, |p, cx| p.header_renders(cx));
    let (lines_before, headers_before) = (lines(cx), headers(cx));
    let enhanced = pane.read_with(cx, |p, _| p.enhanced.clone());
    enhanced.update(cx, |e, cx| e.apply(|ed| ed.insert_text("Also "), cx));
    cx.run_until_parked();
    assert_eq!(
        lines(cx),
        lines_before,
        "a summary key leaves the lines alone"
    );
    assert_eq!(headers(cx), headers_before, "and the header");

    pane.update_in(cx, |p, window, cx| p.focus_title(window, cx));
    cx.run_until_parked();
    let headers_before = headers(cx);
    cx.simulate_input("!");
    cx.run_until_parked();
    assert!(
        headers(cx) > headers_before,
        "a title key redraws the header"
    );
    assert_eq!(
        pane.read_with(cx, |p, cx| p.title.read(cx).text().to_string()),
        "Weekly sync!"
    );
}

#[test]
fn the_missed_audio_line_rounds_to_what_a_person_would_say() {
    use super::bar::health_line::missed_line;
    assert_eq!(
        missed_line(20_141),
        "About 20 seconds of this meeting weren’t recorded."
    );
    assert_eq!(
        missed_line(35_143),
        "About 35 seconds of this meeting weren’t recorded."
    );
    assert_eq!(
        missed_line(5_000),
        "About 5 seconds of this meeting weren’t recorded."
    );
    assert_eq!(
        missed_line(58_000),
        "About 1 minute of this meeting wasn’t recorded."
    );
    assert_eq!(
        missed_line(125_000),
        "About 2 minutes of this meeting weren’t recorded."
    );
}

#[gpui::test]
fn copy_notes_has_the_edits_whose_save_is_still_queued(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let first = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    f.pane.update_in(cx, |pane, _, cx| {
        pane.notes.update(cx, |e, cx| {
            e.apply(
                |ed| {
                    ed.select_all();
                    ed.insert_text("Typed just before copying")
                },
                cx,
            )
        });
    });
    cx.run_until_parked();
    super::writer::hold();
    f.pane.update_in(cx, |pane, _, cx| pane.flush_saves(cx));
    let store = f.store.clone();
    cx.update(|_, cx| {
        super::commands::copy_notes(&store, &first, gpui::WeakEntity::new_invalid(), cx)
    });
    cx.run_until_parked();
    super::writer::release();
    cx.run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref().map(str::trim),
        Some("Typed just before copying"),
        "the copy waits for the save made just before it"
    );
}

#[gpui::test]
fn a_title_typed_just_before_quitting_is_saved(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    let title = f.pane.read_with(cx, |p, _| p.title.clone());
    cx.update(|window, cx| {
        title.update(cx, |t, cx| {
            t.replace_text_in_range(None, " renamed", window, cx)
        })
    });
    // Quit lands inside the title's debounce: only the flush runs.
    f.pane.update_in(cx, |p, _, cx| p.flush_saves(cx));
    cx.run_until_parked();
    let saved = f.library.load(&id).unwrap().title;
    assert!(saved.contains("renamed"), "{saved}");
}

/// While a meeting records, the start pill says so ("Recording 2:47") and
/// starting new notes from its menu asks once before it ends that meeting;
/// a blank note, or starting when nothing records, still takes one pick.
#[test]
fn starting_new_notes_while_a_meeting_records_asks_first() {
    use super::start::{MenuPick, StartChoice, menu_pick, recording_label};
    assert_eq!(recording_label(167), "Recording 2:47");
    assert_eq!(recording_label(3_725), "Recording 1:02:05");
    assert_eq!(
        menu_pick(StartChoice::Record, true, false),
        MenuPick::Confirm
    );
    assert_eq!(
        menu_pick(StartChoice::Record, true, true),
        MenuPick::Start(StartChoice::Record)
    );
    assert_eq!(
        menu_pick(StartChoice::Record, false, false),
        MenuPick::Start(StartChoice::Record)
    );
    assert_eq!(
        menu_pick(StartChoice::Blank, true, false),
        MenuPick::Start(StartChoice::Blank)
    );
}

#[gpui::test]
fn the_start_menu_replaces_a_recording_meeting_only_on_the_second_pick(cx: &mut TestAppContext) {
    use super::start::{StartButton, StartChoice, StartEvent, StartSize};
    let theme = Theme::light();
    let button =
        cx.update(|cx| cx.new(|cx| StartButton::new("test-start", StartSize::Sidebar, &theme, cx)));
    let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&button, move |_, event: &StartEvent, _| {
            let StartEvent::Start(choice) = *event;
            seen.borrow_mut().push(choice);
        })
    });
    let pick = |choice, recording, cx: &mut TestAppContext| {
        button.update(cx, |b, cx| b.pick_from_menu(choice, recording, cx));
        cx.run_until_parked();
    };
    pick(StartChoice::Record, true, cx);
    assert!(picked.borrow().is_empty(), "the first pick only asks");
    button.update(cx, |b, cx| b.dismiss(cx));
    pick(StartChoice::Record, true, cx);
    assert!(
        picked.borrow().is_empty(),
        "closing the menu forgets the answer"
    );
    pick(StartChoice::Record, true, cx);
    assert_eq!(*picked.borrow(), vec![StartChoice::Record]);
    pick(StartChoice::Blank, true, cx);
    pick(StartChoice::Record, false, cx);
    assert_eq!(
        *picked.borrow(),
        vec![StartChoice::Record, StartChoice::Blank, StartChoice::Record]
    );
}

/// A failed automatic start's notification says why when Cap can tell: a
/// full disk, a notes folder it cannot write to (or one that became a file),
/// or no audio. The reason comes from the system's error code, which stays
/// the same in every language; anything else says only that it failed.
#[test]
fn a_failed_start_names_the_reason_cap_can_tell() {
    use crate::i18n::tr;
    use crate::meetings::MeetingError;
    let reason = super::start_failure_reason;
    let library = |detail: &str| MeetingError::Library(detail.to_string());
    #[cfg(windows)]
    let (full, denied, not_folder) = (
        "io error: There is not enough space on the disk. (os error 112)",
        "io error: Access is denied. (os error 5)",
        "io error: The directory name is invalid. (os error 267)",
    );
    #[cfg(not(windows))]
    let (full, denied, not_folder) = (
        "io error: No space left on device (os error 28)",
        "io error: Permission denied (os error 13)",
        "io error: Not a directory (os error 20)",
    );
    let disk = tr::documents::audio::not_ready_message().to_string();
    let folder = tr::documents::bar::error_folder().to_string();
    assert_eq!(reason(&library(full)), Some(disk));
    assert_eq!(reason(&library(denied)), Some(folder.clone()));
    assert_eq!(reason(&library(not_folder)), Some(folder));
    assert_eq!(reason(&library("the library is unavailable")), None);
    assert_eq!(reason(&library("io error: odd (os error 99999)")), None);
    assert_eq!(
        reason(&MeetingError::NoAudioSource(
            "no audio source is available".into()
        )),
        Some(tr::documents::bar::error_audio().to_string())
    );
    assert_eq!(
        reason(&MeetingError::NoAudioSource(
            crate::meetings::STILL_STARTING.into()
        )),
        None
    );
    assert_eq!(reason(&MeetingError::NotFound), None);
}

/// A transcript row knows whether its voice is shown as the user's (so the
/// speaker popover offers "That's not me"), was disowned ("That's me"), or
/// is left out of the notes (dimmed, with its note).
#[test]
fn transcript_rows_carry_the_voice_choices() {
    use cap_diarize::{SpeakerId, SpeakerInfo, SpeakerNames, Track};
    let mut transcript = Transcript::new();
    for (id, voice, start) in [("a", 1, 0), ("b", 2, 4_000)] {
        transcript.upsert(Utterance {
            id: id.into(),
            source: Source::Mic,
            speaker_id: Some(voice),
            start_ms: start,
            end_ms: start + 1_000,
            text: format!("line {id}"),
            is_final: true,
            ..Utterance::default()
        });
    }
    let mut names = SpeakerNames::new(None);
    let voice = |id: u32, is_user: bool| SpeakerInfo {
        id: SpeakerId(id),
        track: Track::Mic,
        first_ms: u64::from(id) * 4_000,
        speech_ms: 1_000,
        is_user,
    };
    names.observe(&[voice(1, true), voice(2, false)]);
    names.set_left_out(SpeakerId(2), true);
    transcript.set_names(names.clone());
    let turns = |t: &Transcript| -> Vec<TurnRow> {
        transcript_rows(t, None, None, &HashSet::new())
            .into_iter()
            .filter_map(|row| match row {
                TRow::Turn(turn) => Some(turn),
                TRow::Minute { .. } => None,
            })
            .collect()
    };
    let rows = turns(&transcript);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].you && !rows[0].disowned && !rows[0].left_out);
    assert!(!rows[1].you && rows[1].left_out);

    names.not_user(SpeakerId(1));
    transcript.set_names(names);
    let rows = turns(&transcript);
    assert!(!rows[0].you && rows[0].disowned);
}

/// macOS answers a notification permission request only once the person has
/// answered its prompt. A failed start does not wait on it for long.
#[gpui::test]
async fn an_unanswered_notification_request_does_not_hold_a_failed_start(cx: &mut TestAppContext) {
    let (tx, rx) = flume::bounded::<bool>(1);
    let waiting = cx.spawn(|cx| async move { super::permission_answer(rx, &cx).await });
    cx.executor().advance_clock(super::PERMISSION_WAIT / 2);
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::PERMISSION_WAIT / 2 + std::time::Duration::from_millis(1));
    assert_eq!(waiting.await, None);
    drop(tx);

    let (tx, rx) = flume::bounded::<bool>(1);
    tx.send(true).unwrap();
    let answered = cx.spawn(|cx| async move { super::permission_answer(rx, &cx).await });
    assert_eq!(answered.await, Some(true));

    let (tx, rx) = flume::bounded::<bool>(1);
    drop(tx);
    let gone = cx.spawn(|cx| async move { super::permission_answer(rx, &cx).await });
    assert_eq!(gone.await, Some(false));
}

const LONG_ITEM: &str = "Sam will send the final welcome email copy by Thursday and share the screenshots with the whole team before launch.";

struct AnswerColumn {
    palette: Palette,
    answers: Vec<(&'static str, String, bool)>,
}

impl gpui::Render for AnswerColumn {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, div, px};
        div()
            .flex()
            .flex_col()
            .children(self.answers.iter().map(|(selector, text, linked)| {
                let selector = *selector;
                let links = linked.then(|| -> super::ask::AnswerLinks {
                    std::rc::Rc::new(
                        super::ask::answer_sentences(text)
                            .into_iter()
                            .map(|_| Some(("00:42".into(), vec!["line".to_string()])))
                            .collect(),
                    )
                });
                let doc = super::ask::answer_doc(text, links.as_ref());
                let (answer, _) = super::ask::render_doc(&doc, &self.palette, None);
                div()
                    .w(px(240.))
                    .child(div().debug_selector(move || selector.into()).child(answer))
            }))
    }
}

#[gpui::test]
fn a_long_list_item_in_an_answer_wraps_like_the_lines_around_it(cx: &mut TestAppContext) {
    let palette = Palette::new(&Theme::light());
    let url = format!("- https://example.com/{}", "a".repeat(120));
    let rows = |linked: bool| {
        let pick = |plain: &'static str, with_times: &'static str| {
            if linked { with_times } else { plain }
        };
        [
            (pick("one", "one-l"), "- Short.".to_string(), linked),
            (pick("para", "para-l"), LONG_ITEM.to_string(), linked),
            (pick("bullet", "bullet-l"), format!("- {LONG_ITEM}"), linked),
            (
                pick("nested", "nested-l"),
                format!("- Top.\n  - {LONG_ITEM}"),
                linked,
            ),
            (pick("url", "url-l"), url.clone(), linked),
        ]
    };
    let answers = rows(false).into_iter().chain(rows(true)).collect();
    let (_, cx) = cx.add_window_view(|_, _| AnswerColumn { palette, answers });
    cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(2000.)));
    cx.run_until_parked();
    let height = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.debug_bounds(selector)
            .expect("the answer is drawn")
            .size
            .height
    };
    for [one, para, bullet, nested, url] in [
        ["one", "para", "bullet", "nested", "url"],
        ["one-l", "para-l", "bullet-l", "nested-l", "url-l"],
    ] {
        let line = height(one, cx);
        let para = height(para, cx);
        assert!(para > line * 2., "{one}: the paragraph wraps");
        for item in [bullet, nested] {
            let item_height = height(item, cx);
            assert!(
                item_height >= para,
                "{item} wraps at least as much as the paragraph: {item_height:?} vs {para:?}"
            );
        }
        assert!(height(url, cx) > line * 2., "{url}: an unbroken link wraps");
    }
}

/// A finished meeting whose summary was written before a repair added
/// words, so the note offers "Transcript updated · Update notes", drawn in
/// its own window with Cap Notes running.
fn stale_summary(
    edited: bool,
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    String,
    Entity<Pane>,
    &mut VisualTestContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    let mut meta = library
        .create(DocKind::Meeting, now - ChronoDuration::hours(1), 7)
        .unwrap();
    meta.title = "Weekly".into();
    meta.title_is_auto = false;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(now - ChronoDuration::hours(1)),
        ended_at: Some(now - ChronoDuration::minutes(30)),
        duration_ms: 30 * 60_000,
        has_enhanced: true,
        ..MeetingDetails::default()
    });
    crate::meetings::persist::set_flag(&mut meta, crate::meetings::persist::NOTES_STALE_KEY, true);
    library.save(&meta).unwrap();
    let markdown = if edited {
        "### Summary\n\nShip the deck on Friday\n\nAsk Sam about pricing\n"
    } else {
        "### Summary\n\nShip the deck on Friday\n"
    };
    let mut summary = Document::from_markdown(markdown);
    let typed = if edited {
        summary.blocks.len() - 1
    } else {
        usize::MAX
    };
    for (index, block) in summary.blocks.iter_mut().enumerate() {
        if index != typed {
            block.origin = cap_notes::Origin::Generated;
        }
    }
    library
        .write_enhanced(&meta.id, &summary.to_json())
        .unwrap();
    let id = meta.id.clone();
    let calendar_dir = dir.path().join("calendar");
    cx.update(|cx| {
        crate::meetings::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            calendar_dir,
            cx,
        );
    });
    let store = cx.new(|cx| DocStore::with_library(Some(library.clone()), cx));
    let theme = Theme::light();
    let pane_store = store.clone();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        Pane::new(
            pane_store,
            gpui::WeakEntity::new_invalid(),
            &theme,
            window,
            cx,
        )
    });
    cx.update(|window, cx| {
        crate::meetings_ui::MeetingWindows::get(cx).documents = Some(window.window_handle());
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    cx.run_until_parked();
    store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    assert!(super::writer::flush_blocking(
        std::time::Duration::from_secs(5)
    ));
    cx.run_until_parked();
    assert_eq!(
        pane.read_with(cx, |p, _| p.enhanced_edited),
        edited,
        "the loaded summary reads as edited only when the person typed in it"
    );
    (dir, id, pane, cx)
}

/// Waits for the save writer, since Write notes starts only once every
/// queued save has landed.
fn after_queued_saves(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    assert!(super::writer::flush_blocking(
        std::time::Duration::from_secs(5)
    ));
    cx.run_until_parked();
}

fn notes_started(id: &str, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(id)
            .is_some()
    })
}

fn click_update_notes(cx: &mut VisualTestContext) {
    let action = cx
        .debug_bounds("cap-ai-dock-action")
        .expect("the transcript updated line offers Update notes");
    cx.simulate_click(action.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn update_notes_on_the_transcript_line_asks_before_replacing_an_edited_summary(
    cx: &mut TestAppContext,
) {
    let (_dir, id, _pane, cx) = stale_summary(true, cx);
    click_update_notes(cx);
    assert!(cx.has_pending_prompt(), "Replace notes? is asked first");
    cx.simulate_prompt_answer(crate::i18n::tr::common::cancel());
    after_queued_saves(cx);
    assert!(
        !notes_started(&id, cx),
        "cancelling keeps the edited summary"
    );
    assert!(
        cx.debug_bounds("cap-ai-dock-action").is_some(),
        "cancelling keeps the reminder to update the notes"
    );
}

#[gpui::test]
fn update_notes_on_the_transcript_line_replaces_an_edited_summary_once_confirmed(
    cx: &mut TestAppContext,
) {
    let (_dir, id, _pane, cx) = stale_summary(true, cx);
    click_update_notes(cx);
    assert!(cx.has_pending_prompt(), "Replace notes? is asked first");
    cx.simulate_prompt_answer(crate::i18n::tr::documents::confirm::replace());
    after_queued_saves(cx);
    assert!(notes_started(&id, cx), "confirming writes new notes");
}

#[gpui::test]
fn update_notes_on_the_transcript_line_still_writes_an_unedited_summary(cx: &mut TestAppContext) {
    let (_dir, id, _pane, cx) = stale_summary(false, cx);
    click_update_notes(cx);
    assert!(!cx.has_pending_prompt(), "nothing to ask about");
    after_queued_saves(cx);
    assert!(notes_started(&id, cx), "Update notes writes new notes");
}

/// The notes list's people segment: names first, then the call app, then the
/// voices the transcript heard; "Just you" (None here) only for one voice.
#[test]
fn a_meeting_row_says_just_you_only_when_one_voice_was_heard() {
    let at = Utc.with_ymd_and_hms(2026, 11, 27, 10, 7, 0).unwrap();
    let row = |app: Option<&str>, speakers: Option<usize>, people: &[&str]| {
        let mut meta = meta("Launch sync", DocKind::Meeting, at);
        let mut meeting = MeetingDetails {
            duration_ms: 180_000,
            app_id: app.map(|a| a.to_lowercase()),
            app_name: app.map(str::to_string),
            participants: people.iter().map(|p| p.to_string()).collect(),
            ..MeetingDetails::default()
        };
        if let Some(count) = speakers {
            meeting.set_speaker_count(count);
        }
        meta.meeting = Some(meeting);
        super::home::people_line(&meta)
    };
    assert_eq!(row(None, Some(1), &[]), None);
    assert_eq!(row(None, Some(0), &[]), None);
    assert_eq!(row(None, Some(2), &[]), Some("2 people".to_string()));
    assert_eq!(row(None, Some(4), &[]), Some("4 people".to_string()));
    assert_eq!(row(Some("Zoom"), Some(3), &[]), Some("Zoom".to_string()));
    assert_eq!(row(Some("Zoom"), Some(1), &[]), Some("Zoom".to_string()));
    assert_eq!(
        row(Some("Zoom"), Some(2), &["Alex"]),
        Some("Alex".to_string())
    );
    // saved before the count was kept: unchanged ("Just you" with no app)
    assert_eq!(row(None, None, &[]), None);
}

#[gpui::test]
fn a_shared_note_says_when_an_edit_is_not_shared_yet(cx: &mut TestAppContext) {
    use crate::meetings::share::{ShareLink, ShareState, fingerprints};
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    let wait = |cx: &mut VisualTestContext, ms: u64| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
    };
    let edit = |cx: &mut VisualTestContext, text: &'static str| {
        f.pane.update_in(cx, |pane, _, cx| {
            pane.notes
                .update(cx, |e, cx| e.apply(|ed| ed.insert_text(text), cx));
        });
        cx.run_until_parked();
    };
    let status = |cx: &mut VisualTestContext| f.pane.read_with(cx, |pane, _| pane.share_status());

    edit(cx, " first");
    wait(cx, 900);
    wait(cx, 1300);
    assert_eq!(status(cx), (false, false));

    let (fingerprint, transcript_fingerprint) = fingerprints(&f.library, &id, false, None).unwrap();
    let link = ShareLink {
        id: "cap1".into(),
        url: "https://cap.test/s/cap1".into(),
        shared_at: Utc::now(),
        fingerprint,
        transcript_fingerprint,
    };
    let state = ShareState::shared(link, false, false);
    let stored = state.clone();
    f.store.update(cx, |s, cx| {
        s.update_meta(&id, move |meta| stored.store(meta), cx)
    });
    wait(cx, 1300);
    assert_eq!(ShareState::of(&f.library.load(&id).unwrap()), state);
    assert_eq!(status(cx), (true, false));

    edit(cx, " second");
    assert_eq!(status(cx), (true, false));
    wait(cx, 900);
    wait(cx, 1300);
    assert_eq!(status(cx), (true, true));

    let other = f.store.read_with(cx, |s, _| s.snapshot.docs[1].id.clone());
    f.store.update(cx, |s, cx| s.open(Some(other), cx));
    cx.run_until_parked();
    assert_eq!(status(cx), (false, false));
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    assert_eq!(status(cx), (true, true));
}

#[gpui::test]
fn a_listing_read_before_a_share_landed_keeps_the_link(cx: &mut TestAppContext) {
    use crate::meetings::share::{ShareLink, ShareState};
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    let before = super::store::load_snapshot(&f.library);
    let state = ShareState::shared(
        ShareLink {
            id: "cap1".into(),
            url: "https://cap.test/s/cap1".into(),
            shared_at: Utc::now(),
            fingerprint: "notes".into(),
            transcript_fingerprint: None,
        },
        false,
        false,
    );
    let mut meta = f.library.load(&id).unwrap();
    state.store(&mut meta);
    f.library.save(&meta).unwrap();
    let listing = f.store.read_with(cx, |s, _| s.share_changes());
    f.store
        .update(cx, |s, cx| s.set_share(&id, state.clone(), cx));
    f.store
        .update(cx, |s, cx| s.listed(before, listing, 0., cx));
    let shown = |cx: &mut VisualTestContext| {
        f.store
            .read_with(cx, |s, _| ShareState::of(s.get(&id).unwrap()))
    };
    assert_eq!(shown(cx), state);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(shown(cx), state);
}

fn shared(id: &str) -> crate::meetings::share::Published {
    crate::meetings::share::Published {
        id: id.into(),
        share_url: format!("https://cap.test/s/{id}"),
        created: true,
    }
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        after_queued_saves(cx);
    }
}

fn sharing_server(f: &Fixture, cx: &mut VisualTestContext, supported: bool) {
    use crate::meetings::{Capabilities, Meetings};
    cx.update(|_, cx| {
        let meetings = Meetings::try_global(cx).unwrap_or_else(|| {
            let mut settings = cap_meetings::settings::MeetingSettings::default();
            settings.notes.auto_share = true;
            settings.notes.auto_share_transcript = true;
            Meetings::install_for_tests(settings, f._dir.path().join("calendar"), cx)
        });
        meetings.update(cx, |m, cx| {
            m.set_capabilities_for_tests(
                Capabilities {
                    note_sharing: supported,
                    ..Capabilities::default()
                },
                cx,
            );
        });
    });
}

fn meeting_with_summary(f: &Fixture, cx: &mut VisualTestContext) -> String {
    let id = meeting_id(f, cx);
    f.library
        .write_enhanced(&id, &Document::from_markdown("Shared decision").to_json())
        .unwrap();
    f.store.update(cx, |store, cx| {
        store.update_meta(
            &id,
            |meta| meta.meeting.as_mut().unwrap().has_enhanced = true,
            cx,
        );
    });
    settle(cx);
    id
}

fn meeting_id(f: &Fixture, cx: &mut VisualTestContext) -> String {
    f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .find(|d| d.kind == DocKind::Meeting)
            .unwrap()
            .id
            .clone()
    })
}

#[gpui::test]
fn sharing_waits_for_server_support_and_keeps_existing_links_reachable(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, ShareOp, Sharing};

    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    settle(cx);
    let script = cx.update(|_, cx| Sharing::script(cx));
    let visible = |cx: &mut VisualTestContext| {
        f.pane
            .update(cx, |pane, cx| pane.render_share(cx).is_some())
    };
    let send = |op, cx: &mut VisualTestContext| {
        f.pane
            .update(cx, |pane, cx| pane.request_share(id.clone(), op, false, cx));
        settle(cx);
    };
    assert!(!visible(cx));
    sharing_server(&f, cx, false);
    assert!(!visible(cx));
    f.pane
        .update_in(cx, |pane, window, cx| pane.share_action(window, cx));
    settle(cx);
    assert!(!cx.has_pending_prompt());
    send(ShareOp::Create, cx);
    send(ShareOp::Auto, cx);
    assert!(script.calls().is_empty());

    sharing_server(&f, cx, true);
    assert!(visible(cx));
    script.answer_now(Ok(Some(shared("cap1"))));
    send(ShareOp::Create, cx);
    sharing_server(&f, cx, false);
    assert!(visible(cx));
    send(ShareOp::Update, cx);
    script.answer_now(Ok(None));
    send(ShareOp::Stop, cx);
    assert!(!visible(cx));
    assert!(
        matches!(script.calls().as_slice(), [Call::Publish(_), Call::Unpublish(doc)] if doc == &id)
    );
}

#[gpui::test]
fn sharing_a_meeting_asks_before_sending_my_notes(cx: &mut TestAppContext) {
    share_with_summary(cx, false);
}

#[gpui::test]
fn sharing_both_includes_my_notes_without_the_transcript(cx: &mut TestAppContext) {
    share_with_summary(cx, true);
}

fn share_with_summary(cx: &mut TestAppContext, include_my_notes: bool) {
    use crate::i18n::tr;
    use crate::meetings::share::{Call, ShareState, Sharing};

    let account = tempfile::tempdir().unwrap();
    crate::store::set_test_tauri_store_path(Some(account.path().join("store")));
    assert!(crate::store::set_auth(Some(serde_json::json!({
        "user_id": "user",
        "secret": { "api_key": "key" }
    }))));
    let (f, cx) = fixture(cx);
    sharing_server(&f, cx, true);
    let id = meeting_with_summary(&f, cx);
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    settle(cx);
    let script = cx.update(|_, cx| Sharing::script(cx));
    let press = |answer: &'static str, cx: &mut VisualTestContext| {
        f.pane
            .update_in(cx, |pane, window, cx| pane.share_action(window, cx));
        cx.run_until_parked();
        assert!(script.calls().is_empty());
        cx.simulate_prompt_answer(answer);
        settle(cx);
    };
    press(tr::common::cancel(), cx);
    script.answer_now(Ok(Some(shared("cap1"))));
    let choice = if include_my_notes {
        tr::documents::share::share_both()
    } else {
        tr::documents::share::share_summary()
    };
    press(choice, cx);
    let calls = script.calls();
    let [Call::Publish(note)] = calls.as_slice() else {
        panic!("expected a single share");
    };
    assert_eq!(note.summary_markdown.trim(), "Shared decision");
    let payload = serde_json::to_value(note).unwrap();
    if include_my_notes {
        assert_eq!(note.notes_markdown.trim(), "Note body 1");
    } else {
        assert!(payload.get("notesMarkdown").is_none());
    }
    assert!(payload.get("transcript").is_none());
    let saved = ShareState::of(&f.library.load(&id).unwrap());
    assert_eq!(saved.include_my_notes, include_my_notes);
    assert!(saved.link.is_some());
    crate::store::set_test_tauri_store_path(None);
}

#[gpui::test]
fn sharing_a_meeting_without_a_summary_needs_explicit_consent(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, Sharing};
    let account = tempfile::tempdir().unwrap();
    crate::store::set_test_tauri_store_path(Some(account.path().join("store")));
    assert!(crate::store::set_auth(Some(serde_json::json!({
        "user_id": "user",
        "secret": { "api_key": "key" }
    }))));
    let (f, cx) = fixture(cx);
    sharing_server(&f, cx, true);
    let id = meeting_id(&f, cx);
    f.store.update(cx, |s, cx| s.open(Some(id), cx));
    settle(cx);
    let script = cx.update(|_, cx| Sharing::script(cx));
    script.answer_now(Ok(Some(shared("cap1"))));
    f.pane
        .update_in(cx, |pane, window, cx| pane.share_action(window, cx));
    cx.run_until_parked();
    assert!(script.calls().is_empty());
    cx.simulate_prompt_answer(crate::i18n::tr::documents::share::share_my_notes());
    settle(cx);
    assert!(
        matches!(script.calls().as_slice(), [Call::Publish(note)] if note.summary_markdown.is_empty() && note.notes_markdown.trim() == "Note body 1")
    );
    crate::store::set_test_tauri_store_path(None);
}

#[gpui::test]
fn share_choices_are_independent_and_only_saved_on_success(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, ShareError, ShareOp, ShareState, Sharing, fingerprints};
    use cap_meetings::transcript::append_jsonl;
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    sharing_server(&f, cx, true);
    append_jsonl(
        &f.library.transcript_path(&id).unwrap(),
        &[utterance("u1", Source::Mic, 0, "Spoken words", true)],
    )
    .unwrap();
    let script = cx.update(|_, cx| Sharing::script(cx));
    let send = |op, transcript, cx: &mut VisualTestContext| {
        let (library, doc) = (f.library.clone(), id.clone());
        cx.update(|_, cx| {
            Sharing::global(cx).update(cx, |s, cx| s.request(library, doc, op, transcript, cx))
        });
        settle(cx);
    };
    let saved = || ShareState::of(&f.library.load(&id).unwrap());
    script.answer_now(Ok(Some(shared("cap1"))));
    send(ShareOp::Auto, true, cx);
    assert!(saved().include_transcript);
    assert!(!saved().include_my_notes);
    assert!(
        matches!(script.calls().as_slice(), [Call::Publish(note)] if note.notes_markdown.is_empty() && note.transcript.is_some())
    );
    let fingerprint = saved().link.unwrap().fingerprint;
    f.library
        .write_notes(&id, &Document::from_markdown("Private edit").to_json())
        .unwrap();
    assert_eq!(
        fingerprints(&f.library, &id, false, None).unwrap().0,
        fingerprint
    );
    script.answer_now(Err(ShareError::Offline));
    send(ShareOp::MyNotes(true), true, cx);
    assert!(!saved().include_my_notes);
    for (op, transcript, notes) in [
        (ShareOp::MyNotes(true), true, true),
        (ShareOp::Transcript(false), false, true),
        (ShareOp::Update, false, true),
        (ShareOp::MyNotes(false), false, false),
        (ShareOp::Update, false, false),
    ] {
        script.answer_now(Ok(Some(shared("cap1"))));
        send(op, transcript, cx);
        assert_eq!(saved().include_my_notes, notes);
        assert_eq!(saved().include_transcript, transcript);
        let calls = script.calls();
        let Some(Call::Publish(note)) = calls.last() else {
            panic!("expected an update")
        };
        assert_eq!(
            note.notes_markdown.trim(),
            if notes { "Private edit" } else { "" }
        );
        assert_eq!(note.transcript.is_some(), transcript);
    }
    assert_eq!(notes_markdown(&f.library, &id).trim(), "Private edit");
}

#[gpui::test]
fn a_link_the_server_made_is_kept_after_the_window_closes(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, ShareOp, ShareState, Sharing};
    let (f, cx) = fixture(cx);
    let id = f.store.read_with(cx, |s, _| s.open.clone().unwrap());
    let script = cx.update(|_, cx| Sharing::script(cx));
    let answer = script.answer_later();
    f.pane.update(cx, |pane, cx| {
        pane.request_share(id.clone(), ShareOp::Create, false, cx)
    });
    settle(cx);
    assert!(matches!(script.calls().as_slice(), [Call::Publish(_)]));

    let Fixture {
        _dir,
        library,
        store,
        pane,
    } = f;
    let closed = pane.downgrade();
    drop(pane);
    drop(store);
    cx.run_until_parked();
    assert!(closed.upgrade().is_none());

    let _ = answer.send(Ok(Some(shared("cap1"))));
    settle(cx);
    let saved = ShareState::of(&library.load(&id).unwrap());
    assert_eq!(
        saved.link.map(|link| link.url).as_deref(),
        Some("https://cap.test/s/cap1")
    );
}

#[gpui::test]
fn stop_sharing_wins_over_a_share_after_the_meeting(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, ShareOp, ShareState, Sharing};
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    sharing_server(&f, cx, true);
    let script = cx.update(|_, cx| Sharing::script(cx));
    let after_meeting = script.answer_later();
    script.answer_now(Ok(None));
    let request = |op: ShareOp, cx: &mut VisualTestContext| {
        let (library, id) = (f.library.clone(), id.clone());
        cx.update(|_, cx| {
            Sharing::global(cx).update(cx, |s, cx| s.request(library, id, op, false, cx))
        });
    };

    request(ShareOp::Auto, cx);
    settle(cx);
    request(ShareOp::Create, cx);
    request(ShareOp::Stop, cx);
    request(ShareOp::Auto, cx);
    let _ = after_meeting.send(Ok(Some(shared("cap1"))));
    settle(cx);

    let calls = script.calls();
    assert!(
        matches!(calls.as_slice(), [Call::Publish(_), Call::Unpublish(doc)] if *doc == id),
        "{calls:?}"
    );
    let saved = ShareState::of(&f.library.load(&id).unwrap());
    assert!(saved.link.is_none());
    assert!(saved.stopped);

    request(ShareOp::Auto, cx);
    settle(cx);
    assert_eq!(script.calls().len(), 2);
    assert_eq!(ShareState::of(&f.library.load(&id).unwrap()), saved);
}

#[gpui::test]
fn a_transcript_change_is_still_noticed_when_an_edit_checks_again(cx: &mut TestAppContext) {
    use crate::meetings::share::{ShareLink, ShareState, fingerprints};
    use cap_meetings::transcript::append_jsonl;
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    let path = f.library.transcript_path(&id).unwrap();
    append_jsonl(
        &path,
        &[utterance("u1", Source::Mic, 0, "Shall we start", true)],
    )
    .unwrap();
    let (sent, _) = Transcript::load_jsonl(&path).unwrap();
    let (fingerprint, transcript_fingerprint) =
        fingerprints(&f.library, &id, false, Some(&sent)).unwrap();
    let state = ShareState::shared(
        ShareLink {
            id: "cap1".into(),
            url: "https://cap.test/s/cap1".into(),
            shared_at: Utc::now(),
            fingerprint,
            transcript_fingerprint,
        },
        true,
        false,
    );
    f.store.update(cx, |s, cx| {
        s.update_meta(&id, move |meta| state.store(meta), cx)
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1300));
    after_queued_saves(cx);
    let status = |cx: &mut VisualTestContext| f.pane.read_with(cx, |pane, _| pane.share_status());
    assert_eq!(status(cx), (true, false));

    append_jsonl(
        &path,
        &[utterance("u1", Source::Mic, 0, "Shall we begin", true)],
    )
    .unwrap();
    super::hold_writer();
    f.pane.update(cx, |pane, cx| {
        pane.check_share(true, std::time::Duration::ZERO, cx)
    });
    cx.run_until_parked();
    f.pane.update(cx, |pane, cx| {
        pane.check_share(false, std::time::Duration::ZERO, cx)
    });
    cx.run_until_parked();
    super::release_writer();
    after_queued_saves(cx);
    assert_eq!(status(cx), (true, true));
}

#[gpui::test]
fn an_unreadable_transcript_sends_nothing_and_keeps_the_shared_copy(cx: &mut TestAppContext) {
    use crate::meetings::share::{
        Outcome, ShareError, ShareLink, ShareOp, ShareState, Sharing, SharingEvent,
    };
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    let mut meta = f.library.load(&id).unwrap();
    ShareState::shared(
        ShareLink {
            id: "cap1".into(),
            url: "https://cap.test/s/cap1".into(),
            shared_at: Utc::now(),
            fingerprint: "f".repeat(32),
            transcript_fingerprint: None,
        },
        false,
        false,
    )
    .store(&mut meta);
    f.library.save(&meta).unwrap();
    std::fs::create_dir_all(f.library.transcript_path(&id).unwrap()).unwrap();
    let script = cx.update(|_, cx| Sharing::script(cx));
    script.answer_now(Ok(Some(shared("cap1"))));
    let results = std::rc::Rc::new(std::cell::RefCell::new(
        Vec::<Result<Outcome, ShareError>>::new(),
    ));
    let seen = results.clone();
    cx.update(|_, cx| {
        let sharing = Sharing::global(cx);
        cx.subscribe(&sharing, move |_, event: &SharingEvent, _| {
            if let SharingEvent::Finished { result, .. } = event {
                seen.borrow_mut().push(result.clone());
            }
        })
        .detach();
    });

    let library = f.library.clone();
    let doc = id.clone();
    cx.update(|_, cx| {
        Sharing::global(cx).update(cx, |s, cx| {
            s.request(library, doc, ShareOp::Transcript(true), true, cx)
        })
    });
    settle(cx);

    assert_eq!(
        *results.borrow(),
        vec![Err(ShareError::TranscriptUnreadable)]
    );
    assert!(script.calls().is_empty());
    assert_eq!(
        ShareState::of(&f.library.load(&id).unwrap()),
        ShareState::of(&meta)
    );
}

#[gpui::test]
fn a_missing_transcript_cannot_replace_a_shared_transcript(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, ShareError, ShareOp, ShareState, Sharing, SharingEvent};
    use cap_meetings::transcript::append_jsonl;

    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    sharing_server(&f, cx, true);
    let path = f.library.transcript_path(&id).unwrap();
    append_jsonl(
        &path,
        &[utterance("u1", Source::Mic, 0, "Keep these words", true)],
    )
    .unwrap();
    let script = cx.update(|_, cx| Sharing::script(cx));
    let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = errors.clone();
    cx.update(|_, cx| {
        let sharing = Sharing::global(cx);
        cx.subscribe(&sharing, move |_, event: &SharingEvent, _| {
            if let SharingEvent::Finished {
                result: Err(error), ..
            } = event
            {
                seen.borrow_mut().push(error.clone());
            }
        })
        .detach();
    });
    let send = |op, include, cx: &mut VisualTestContext| {
        f.pane.update(cx, |pane, cx| {
            pane.request_share(id.clone(), op, include, cx)
        });
        settle(cx);
    };
    let saved = || ShareState::of(&f.library.load(&id).unwrap());
    script.answer_now(Ok(Some(shared("cap1"))));
    send(ShareOp::Auto, true, cx);
    let before = saved();
    assert!(before.include_transcript);
    assert!(
        before
            .link
            .as_ref()
            .unwrap()
            .transcript_fingerprint
            .is_some()
    );
    std::fs::remove_file(&path).unwrap();
    script.answer_now(Ok(Some(shared("cap1"))));
    send(ShareOp::Update, true, cx);
    assert_eq!(
        errors.borrow().as_slice(),
        &[ShareError::TranscriptUnreadable]
    );
    assert_eq!(script.calls().len(), 1);
    assert_eq!(saved(), before);

    send(ShareOp::Transcript(false), false, cx);
    assert!(
        matches!(script.calls().as_slice(), [Call::Publish(first), Call::Publish(last)] if first.transcript.is_some() && last.transcript.is_none())
    );
    assert!(!saved().include_transcript);
}

#[gpui::test]
fn a_transcript_edit_during_a_share_still_shows_as_not_shared(cx: &mut TestAppContext) {
    use crate::meetings::share::{ShareOp, ShareState, Sharing};
    use cap_meetings::transcript::append_jsonl;
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    let path = f.library.transcript_path(&id).unwrap();
    append_jsonl(
        &path,
        &[utterance("u1", Source::Mic, 0, "Shall we start", true)],
    )
    .unwrap();
    let mut meta = f.library.load(&id).unwrap();
    ShareState {
        include_transcript: true,
        ..ShareState::default()
    }
    .store(&mut meta);
    f.library.save(&meta).unwrap();
    let script = cx.update(|_, cx| Sharing::script(cx));
    let answer = script.answer_later();
    f.pane.update(cx, |pane, cx| {
        pane.request_share(id.clone(), ShareOp::Create, true, cx)
    });
    settle(cx);

    append_jsonl(
        &path,
        &[utterance("u1", Source::Mic, 0, "Shall we begin", true)],
    )
    .unwrap();
    let _ = answer.send(Ok(Some(shared("cap1"))));
    settle(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1300));
    settle(cx);
    assert_eq!(
        f.pane.read_with(cx, |pane, _| pane.share_status()),
        (true, true)
    );
}

#[gpui::test]
fn a_share_refused_right_after_signing_in_does_not_sign_in_again(cx: &mut TestAppContext) {
    use crate::meetings::share::{ShareError, Sharing};
    use crate::sign_in::{SignIn, SignInEvent, SignInOrigin, SignInOutcome};
    let account = tempfile::tempdir().unwrap();
    crate::store::set_test_tauri_store_path(Some(account.path().join("store")));
    assert!(crate::store::set_auth(Some(serde_json::json!({
        "user_id": "user",
        "secret": { "api_key": "revoked" }
    }))));
    cx.update(SignIn::init);
    let (f, cx) = fixture(cx);
    sharing_server(&f, cx, true);
    let script = cx.update(|_, cx| Sharing::script(cx));
    let press = |cx: &mut VisualTestContext| {
        f.pane
            .update_in(cx, |pane, window, cx| pane.share_action(window, cx));
        settle(cx);
    };
    let asks = |cx: &mut VisualTestContext| f.pane.read_with(cx, |pane, _| pane.asks_to_sign_in());

    script.answer_now(Err(ShareError::NotSignedIn));
    press(cx);
    assert!(asks(cx));

    script.answer_now(Err(ShareError::NotSignedIn));
    cx.update(|_, cx| {
        SignIn::global(cx).update(cx, |_, cx| {
            cx.emit(SignInEvent::Finished {
                origin: SignInOrigin::Settings,
                outcome: SignInOutcome::SignedIn,
            })
        })
    });
    settle(cx);
    assert_eq!(script.calls().len(), 2);
    assert!(!asks(cx));

    script.answer_now(Err(ShareError::NotSignedIn));
    press(cx);
    assert_eq!(script.calls().len(), 3);
    assert!(asks(cx));
    crate::store::set_test_tauri_store_path(None);
}

#[gpui::test]
fn stop_sharing_without_a_working_sign_in_signs_in_and_then_stops(cx: &mut TestAppContext) {
    use crate::meetings::share::{Call, ShareError, ShareOp, ShareState, Sharing};
    use crate::sign_in::{SignIn, SignInEvent, SignInOrigin, SignInOutcome};
    let account = tempfile::tempdir().unwrap();
    crate::store::set_test_tauri_store_path(Some(account.path().join("store")));
    let sign_in = || {
        assert!(crate::store::set_auth(Some(serde_json::json!({
            "user_id": "user",
            "secret": { "api_key": "key" }
        }))));
    };
    sign_in();
    cx.update(SignIn::init);
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    f.store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    let script = cx.update(|_, cx| Sharing::script(cx));
    let share = |link: &str, cx: &mut VisualTestContext| {
        script.answer_now(Ok(Some(shared(link))));
        f.pane.update(cx, |pane, cx| {
            pane.request_share(id.clone(), ShareOp::Create, false, cx)
        });
        settle(cx);
        assert!(f.pane.read_with(cx, |pane, _| pane.share_status().0));
    };
    let stop = |cx: &mut VisualTestContext| {
        f.pane
            .update_in(cx, |pane, window, cx| pane.stop_sharing(window, cx));
        cx.run_until_parked();
        cx.simulate_prompt_answer(crate::i18n::tr::documents::share::stop());
        settle(cx);
    };
    // Finish the sign-in by hand, then drop the browser attempt it opened so no
    // sign-in session outlives this step.
    let signed_in = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            SignIn::global(cx).update(cx, |sign_in, cx| {
                cx.emit(SignInEvent::Finished {
                    origin: SignInOrigin::Settings,
                    outcome: SignInOutcome::SignedIn,
                });
                sign_in.cancel(cx);
            })
        });
        settle(cx);
    };
    let asks = |cx: &mut VisualTestContext| f.pane.read_with(cx, |pane, _| pane.asks_to_sign_in());
    let unpublished = || {
        script
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::Unpublish(doc) if *doc == id))
            .count()
    };

    // The server no longer takes the key: Stop asks to sign in, then stops.
    share("cap1", cx);
    script.answer_now(Err(ShareError::NotSignedIn));
    stop(cx);
    assert!(asks(cx));
    assert_eq!(unpublished(), 1);
    script.answer_now(Ok(None));
    signed_in(cx);
    assert!(!asks(cx));
    assert_eq!(unpublished(), 2);
    assert!(ShareState::of(&f.library.load(&id).unwrap()).link.is_none());

    // Signed out on this computer: Stop sends nothing until sign-in, then stops.
    share("cap2", cx);
    assert!(crate::store::set_auth(None));
    stop(cx);
    assert!(asks(cx));
    assert_eq!(unpublished(), 2);
    sign_in();
    script.answer_now(Ok(None));
    signed_in(cx);
    assert!(!asks(cx));
    assert_eq!(unpublished(), 3);
    assert!(ShareState::of(&f.library.load(&id).unwrap()).link.is_none());
    crate::store::set_test_tauri_store_path(None);
}

#[gpui::test]
fn a_share_waiting_its_turn_is_not_sent_for_another_account(cx: &mut TestAppContext) {
    use crate::meetings::share::{Outcome, ShareError, ShareOp, Sharing, SharingEvent};
    let account = tempfile::tempdir().unwrap();
    crate::store::set_test_tauri_store_path(Some(account.path().join("store")));
    let sign_in_as = |user: &str| {
        assert!(crate::store::set_auth(Some(serde_json::json!({
            "user_id": user,
            "secret": { "api_key": format!("key-{user}") }
        }))));
    };
    sign_in_as("first");
    let (f, cx) = fixture(cx);
    let id = meeting_with_summary(&f, cx);
    let script = cx.update(|_, cx| Sharing::script(cx));
    let first = script.answer_later();
    script.answer_now(Ok(Some(shared("cap1"))));
    let results = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(
        ShareOp,
        Result<Outcome, ShareError>,
    )>::new()));
    let seen = results.clone();
    cx.update(|_, cx| {
        let sharing = Sharing::global(cx);
        cx.subscribe(&sharing, move |_, event: &SharingEvent, _| {
            if let SharingEvent::Finished { op, result, .. } = event {
                seen.borrow_mut().push((*op, result.clone()));
            }
        })
        .detach();
    });
    let request = |op: ShareOp, cx: &mut VisualTestContext| {
        let (library, id) = (f.library.clone(), id.clone());
        cx.update(|_, cx| {
            Sharing::global(cx).update(cx, |s, cx| s.request(library, id, op, false, cx))
        });
    };

    request(ShareOp::Create, cx);
    settle(cx);
    request(ShareOp::Update, cx);
    sign_in_as("second");
    let _ = first.send(Ok(Some(shared("cap1"))));
    settle(cx);

    assert_eq!(script.calls().len(), 1);
    let results = results.borrow();
    assert_eq!(results.len(), 2);
    assert_eq!(results[1], (ShareOp::Update, Err(ShareError::Failed)));
    crate::store::set_test_tauri_store_path(None);
}

fn next_test_meeting_seq() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn generation_pane(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    String,
    String,
    Entity<DocStore>,
    Entity<Pane>,
    &mut VisualTestContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    let make = |title: &str| {
        let mut meta = library
            .create(
                DocKind::Meeting,
                now - ChronoDuration::hours(1),
                next_test_meeting_seq(),
            )
            .unwrap();
        meta.title = title.into();
        meta.title_is_auto = false;
        meta.meeting = Some(MeetingDetails {
            started_at: Some(now - ChronoDuration::hours(1)),
            ended_at: Some(now - ChronoDuration::minutes(30)),
            duration_ms: 30 * 60_000,
            ..MeetingDetails::default()
        });
        library.save(&meta).unwrap();
        meta.id
    };
    let doc_a = make("Weekly sync");
    let doc_b = make("Design review");
    let calendar_dir = dir.path().join("calendar");
    cx.update(|cx| {
        crate::meetings::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            calendar_dir,
            cx,
        );
    });
    let store = cx.new(|cx| DocStore::with_library(Some(library), cx));
    let theme = Theme::light();
    let pane_store = store.clone();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        Pane::new(
            pane_store,
            gpui::WeakEntity::new_invalid(),
            &theme,
            window,
            cx,
        )
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    cx.run_until_parked();
    store.update(cx, |s, cx| s.open(Some(doc_a.clone()), cx));
    after_queued_saves(cx);
    (dir, doc_a, doc_b, store, pane, cx)
}

#[gpui::test]
fn stop_generation_clears_running_and_forgets_unwritten(cx: &mut TestAppContext) {
    let _ = std::fs::create_dir_all(crate::meetings::persist::meetings_dir());
    let (_dir, doc_a, doc_b, store, pane, cx) = generation_pane(cx);
    let task = cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx).update(cx, |m, cx| {
            m.start_running_notes_for_tests(&doc_a, false, cx)
        })
    });
    pane.update(cx, |p, cx| p.set_generation_for_tests(task, cx));
    cx.run_until_parked();

    assert!(pane.read_with(cx, |p, _| p.is_streaming()));
    assert!(cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(&doc_a)
            .is_some_and(|s| s.running)
    }));
    assert!(crate::meetings::Meetings::unwritten_ids().contains(&doc_a));

    pane.update(cx, |p, cx| p.stop_generation(cx));
    cx.run_until_parked();

    assert!(!pane.read_with(cx, |p, _| p.is_streaming()));
    assert!(!cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(&doc_a)
            .is_some_and(|s| s.running)
    }));
    assert!(!crate::meetings::Meetings::unwritten_ids().contains(&doc_a));

    store.update(cx, |s, cx| s.open(Some(doc_b), cx));
    after_queued_saves(cx);
    store.update(cx, |s, cx| s.open(Some(doc_a), cx));
    after_queued_saves(cx);
    assert!(!pane.read_with(cx, |p, _| p.is_streaming()));
}

#[gpui::test]
fn switching_notes_mid_generation_clears_running_and_keeps_unwritten(cx: &mut TestAppContext) {
    let _ = std::fs::create_dir_all(crate::meetings::persist::meetings_dir());
    let (_dir, doc_a, doc_b, store, pane, cx) = generation_pane(cx);
    let task = cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx).update(cx, |m, cx| {
            m.start_running_notes_for_tests(&doc_a, false, cx)
        })
    });
    pane.update(cx, |p, cx| p.set_generation_for_tests(task, cx));
    cx.run_until_parked();

    store.update(cx, |s, cx| s.open(Some(doc_b), cx));
    after_queued_saves(cx);

    assert!(!cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(&doc_a)
            .is_some_and(|s| s.running)
    }));
    assert!(crate::meetings::Meetings::unwritten_ids().contains(&doc_a));

    store.update(cx, |s, cx| s.open(Some(doc_a.clone()), cx));
    after_queued_saves(cx);
    assert!(!pane.read_with(cx, |p, _| p.is_streaming()));

    cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .forget_unwritten_for_tests(&doc_a);
    });
}

#[gpui::test]
fn closing_pane_mid_generation_clears_running_and_preserves_auto_notes(cx: &mut TestAppContext) {
    let _ = std::fs::create_dir_all(crate::meetings::persist::meetings_dir());
    let (_dir, doc_a, doc_b, store, pane, cx) = generation_pane(cx);
    let task = cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx).update(cx, |m, cx| {
            m.start_running_notes_for_tests(&doc_a, false, cx)
        })
    });
    pane.update(cx, |p, cx| p.set_generation_for_tests(task, cx));
    cx.run_until_parked();

    pane.update(cx, |p, cx| p.closing(cx));
    cx.run_until_parked();

    assert!(!cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(&doc_a)
            .is_some_and(|s| s.running)
    }));
    assert!(crate::meetings::Meetings::unwritten_ids().contains(&doc_a));

    store.update(cx, |s, cx| s.open(Some(doc_b.clone()), cx));
    after_queued_saves(cx);
    let _auto = cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx).update(cx, |m, cx| {
            m.start_running_notes_for_tests(&doc_b, true, cx)
        })
    });
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, _| p.is_streaming()));

    store.update(cx, |s, cx| s.open(Some(doc_a.clone()), cx));
    after_queued_saves(cx);
    assert!(cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(&doc_b)
            .is_some_and(|s| s.running)
    }));

    store.update(cx, |s, cx| s.open(Some(doc_b.clone()), cx));
    after_queued_saves(cx);
    pane.update(cx, |p, cx| p.closing(cx));
    cx.run_until_parked();
    assert!(cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .notes_state(&doc_b)
            .is_some_and(|s| s.running)
    }));

    cx.update(|_, cx| {
        let meetings = crate::meetings::Meetings::global(cx);
        meetings.read(cx).forget_unwritten_for_tests(&doc_a);
        meetings.read(cx).forget_unwritten_for_tests(&doc_b);
    });
}

#[gpui::test]
fn write_notes_does_not_overwrite_pending_generation(cx: &mut TestAppContext) {
    let (_dir, _doc_a, _doc_b, _store, pane, cx) = generation_pane(cx);
    let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    struct DropGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let guard = DropGuard(dropped.clone());
    pane.update(cx, |p, cx| {
        let task: gpui::Task<Result<(), crate::meetings::NotesError>> =
            cx.spawn(async move |_, _| {
                let _guard = guard;
                std::future::pending::<()>().await;
                Ok(())
            });
        p.set_generation_for_tests(task, cx);
    });
    cx.run_until_parked();
    assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));

    pane.update(cx, |p, cx| p.write_notes(None, cx));
    cx.run_until_parked();
    assert!(
        !dropped.load(std::sync::atomic::Ordering::SeqCst),
        "write_notes must not overwrite an active generation task"
    );
}

#[gpui::test]
fn settle_and_load_enhanced_do_not_cancel_notes_load(cx: &mut TestAppContext) {
    std::fs::create_dir_all(crate::meetings::persist::meetings_dir()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    let mut meta = library
        .create(
            DocKind::Meeting,
            now - ChronoDuration::hours(1),
            next_test_meeting_seq(),
        )
        .unwrap();
    meta.title = "Quarterly review".into();
    meta.title_is_auto = false;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(now - ChronoDuration::hours(1)),
        ended_at: Some(now - ChronoDuration::minutes(30)),
        duration_ms: 30 * 60_000,
        has_enhanced: true,
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();
    library
        .write_notes(
            &meta.id,
            &Document::from_markdown("My important meeting notes").to_json(),
        )
        .unwrap();
    let mut summary = Document::from_markdown("### Summary\n\nShip on Friday\n");
    for block in &mut summary.blocks {
        block.origin = cap_notes::Origin::Generated;
    }
    library
        .write_enhanced(&meta.id, &summary.to_json())
        .unwrap();
    let id = meta.id.clone();

    let calendar_dir = dir.path().join("calendar");
    cx.update(|cx| {
        crate::meetings::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            calendar_dir,
            cx,
        );
    });
    let store = cx.new(|cx| DocStore::with_library(Some(library), cx));
    let theme = Theme::light();
    let pane_store = store.clone();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        Pane::new(
            pane_store,
            gpui::WeakEntity::new_invalid(),
            &theme,
            window,
            cx,
        )
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    cx.run_until_parked();

    super::writer::hold();
    store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, cx| p.notes.read(cx).is_read_only()));
    assert!(pane.read_with(cx, |p, cx| p.enhanced.read(cx).is_read_only()));

    pane.update(cx, |p, cx| p.trigger_settle_enhanced_for_tests(cx));
    cx.run_until_parked();

    assert!(
        pane.read_with(cx, |p, cx| {
            p.enhanced
                .read(cx)
                .document()
                .to_markdown()
                .contains("Ship on Friday")
        }),
        "settle_enhanced loads the summary"
    );
    assert!(
        !pane.read_with(cx, |p, cx| p.enhanced.read(cx).is_read_only()),
        "settle_enhanced must clear read_only on enhanced"
    );

    super::writer::release();
    after_queued_saves(cx);

    assert!(
        pane.read_with(cx, |p, cx| {
            p.notes
                .read(cx)
                .document()
                .to_markdown()
                .contains("My important meeting notes")
        }),
        "settle_enhanced must not cancel loading My Notes"
    );
    assert!(
        !pane.read_with(cx, |p, cx| p.notes.read(cx).is_read_only()),
        "My Notes must become editable after open finishes"
    );

    store.update(cx, |s, cx| s.open(None, cx));
    after_queued_saves(cx);

    super::writer::hold();
    store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, cx| p.notes.read(cx).is_read_only()));

    pane.update(cx, |p, cx| p.trigger_load_enhanced_for_tests(cx));
    cx.run_until_parked();

    super::writer::release();
    after_queued_saves(cx);

    assert!(
        pane.read_with(cx, |p, cx| {
            p.notes
                .read(cx)
                .document()
                .to_markdown()
                .contains("My important meeting notes")
        }),
        "load_enhanced must not cancel loading My Notes"
    );
    assert!(
        !pane.read_with(cx, |p, cx| p.notes.read(cx).is_read_only()),
        "My Notes must become editable after load_enhanced runs concurrently"
    );

    let enhanced = pane.read_with(cx, |p, _| p.enhanced.clone());
    enhanced.update(cx, |e, cx| e.apply(|ed| ed.insert_text("Also "), cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, _| p.has_pending_enhanced_save()));

    let _task = cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .update(cx, |m, cx| m.start_running_notes_for_tests(&id, false, cx))
    });
    cx.run_until_parked();
    assert!(
        !pane.read_with(cx, |p, _| p.has_pending_enhanced_save()),
        "NotesStage::Started must cancel pending enhanced saves"
    );

    cx.update(|_, cx| {
        crate::meetings::Meetings::global(cx)
            .read(cx)
            .forget_unwritten_for_tests(&id);
    });
}

#[gpui::test]
fn notes_load_does_not_clobber_or_unlock_newer_enhanced_load(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let now = Utc::now();
    let mut meta = library
        .create(DocKind::Meeting, now - ChronoDuration::hours(1), 7)
        .unwrap();
    meta.title = "Epoch review".into();
    meta.title_is_auto = false;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(now - ChronoDuration::hours(1)),
        ended_at: Some(now - ChronoDuration::minutes(30)),
        duration_ms: 30 * 60_000,
        has_enhanced: true,
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();
    library
        .write_notes(
            &meta.id,
            &Document::from_markdown("My important meeting notes").to_json(),
        )
        .unwrap();
    let mut summary = Document::from_markdown("### Summary\n\nShip on Friday\n");
    for block in &mut summary.blocks {
        block.origin = cap_notes::Origin::Generated;
    }
    library
        .write_enhanced(&meta.id, &summary.to_json())
        .unwrap();
    let id = meta.id.clone();

    let calendar_dir = dir.path().join("calendar");
    cx.update(|cx| {
        crate::meetings::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            calendar_dir,
            cx,
        );
    });
    let store = cx.new(|cx| DocStore::with_library(Some(library), cx));
    let theme = Theme::light();
    let pane_store = store.clone();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        Pane::new(
            pane_store,
            gpui::WeakEntity::new_invalid(),
            &theme,
            window,
            cx,
        )
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    cx.run_until_parked();

    super::writer::hold();
    store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();

    pane.update(cx, |p, cx| p.trigger_settle_enhanced_for_tests(cx));
    cx.run_until_parked();
    let enhanced = pane.read_with(cx, |p, _| p.enhanced.clone());
    enhanced.update(cx, |e, cx| e.apply(|ed| ed.insert_text("Edited "), cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, cx| {
        p.enhanced
            .read(cx)
            .document()
            .to_markdown()
            .contains("Edited ")
    }));

    super::writer::release();
    after_queued_saves(cx);

    assert!(
        pane.read_with(cx, |p, cx| {
            p.notes
                .read(cx)
                .document()
                .to_markdown()
                .contains("My important meeting notes")
        }),
        "notes_load still populates My Notes"
    );
    assert!(
        pane.read_with(cx, |p, cx| {
            p.enhanced
                .read(cx)
                .document()
                .to_markdown()
                .contains("Edited ")
        }),
        "stale notes_load must not clobber enhanced after settle_enhanced"
    );

    store.update(cx, |s, cx| s.open(None, cx));
    after_queued_saves(cx);

    super::writer::hold();
    store.update(cx, |s, cx| s.open(Some(id.clone()), cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, cx| p.notes.read(cx).is_read_only()));
    assert!(pane.read_with(cx, |p, cx| p.enhanced.read(cx).is_read_only()));
    assert!(!pane.read_with(cx, |p, _| p.enhanced_save_loaded()));

    pane.update(cx, |p, cx| {
        p.trigger_load_enhanced_for_tests(cx);
        p.park_enhanced_load_for_tests(cx);
    });
    super::writer::release();
    after_queued_saves(cx);

    assert!(
        pane.read_with(cx, |p, cx| {
            p.notes
                .read(cx)
                .document()
                .to_markdown()
                .contains("My important meeting notes")
        }),
        "notes_load still finishes My Notes while load_enhanced is in flight"
    );
    assert!(
        !pane.read_with(cx, |p, cx| p.notes.read(cx).is_read_only()),
        "My Notes must unlock while load_enhanced is still in flight"
    );
    assert!(
        !pane.read_with(cx, |p, _| p.enhanced_save_loaded()),
        "stale notes_load must not unlock enhanced_save while load_enhanced is in flight"
    );
    assert!(
        pane.read_with(cx, |p, cx| p.enhanced.read(cx).is_read_only()),
        "stale notes_load must not clear read_only on enhanced while load_enhanced is in flight"
    );
    assert!(
        !pane.read_with(cx, |p, cx| {
            p.enhanced
                .read(cx)
                .document()
                .to_markdown()
                .contains("Ship on Friday")
        }),
        "stale notes_load must not clobber enhanced while load_enhanced is in flight"
    );

    pane.update(cx, |p, cx| p.trigger_load_enhanced_for_tests(cx));
    cx.run_until_parked();
    assert!(pane.read_with(cx, |p, _| p.enhanced_save_loaded()));
    assert!(!pane.read_with(cx, |p, cx| p.enhanced.read(cx).is_read_only()));
    assert!(pane.read_with(cx, |p, cx| {
        p.enhanced
            .read(cx)
            .document()
            .to_markdown()
            .contains("Ship on Friday")
    }));
}

#[test]
fn live_captions_clear_stacked_dock_lines() {
    let base = super::pane::captions_bottom(0.);
    let with_banner = super::pane::captions_bottom(38.);
    assert_eq!(base, 76.);
    assert_eq!(with_banner, 114.);
    assert!(with_banner > 100.);
}

#[test]
fn incremental_projection_matches_full_build_over_randomized_edits() {
    use super::transcript::{RowProjection, matched_rows, splice_matches};
    use cap_meetings::transcript::{Utterance, Voice, Word};

    fn next(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state >> 33
    }

    fn utterance(
        id: &str,
        source: Source,
        start: u64,
        end: u64,
        text: &str,
        is_final: bool,
        speaker: Option<&str>,
        speaker_id: Option<u32>,
    ) -> Utterance {
        Utterance {
            id: id.into(),
            source,
            speaker: speaker.map(str::to_string),
            speaker_id,
            start_ms: start,
            end_ms: end,
            text: text.into(),
            is_final,
            words: Vec::new(),
        }
    }

    let started_at = Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).single();
    let names = ["Dana", "Sam", "Lee", "dana", "Richie"];
    let texts = [
        "alpha beta",
        "mid gamma",
        "delta",
        "  ",
        "Alpha road",
        "zeta",
    ];
    for seed in 1..=8u64 {
        let mut rng = seed * 7919;
        let mut transcript = Transcript::new();
        let mut hidden = HashSet::new();
        let mut hidden_revision = 0u64;
        let mut self_name: Option<String> = Some("Richie".into());
        let mut projection = RowProjection::default();
        let mut mirror: Vec<TRow> = Vec::new();
        let mut query = String::from("alpha");
        let mut matches: Vec<usize> = Vec::new();
        let mut next_id = 0usize;
        let mut clock = 0u64;
        let mut all_ids: Vec<String> = Vec::new();

        let sync_and_check = |transcript: &Transcript,
                              hidden: &HashSet<String>,
                              hidden_revision: u64,
                              self_name: &Option<String>,
                              projection: &mut RowProjection,
                              mirror: &mut Vec<TRow>,
                              query: &str,
                              matches: &mut Vec<usize>,
                              label: &str| {
            let expected = transcript_rows(transcript, started_at, self_name.as_deref(), hidden);
            let splice = projection.sync(
                transcript,
                started_at,
                self_name.as_deref(),
                hidden,
                hidden_revision,
            );
            assert_eq!(projection.rows, expected, "seed {seed} {label}");
            let folded_expected: Vec<String> = expected
                .iter()
                .map(|row| match row {
                    TRow::Turn(turn) => turn.text.to_lowercase(),
                    TRow::Minute { .. } => String::new(),
                })
                .collect();
            assert_eq!(projection.folded, folded_expected, "seed {seed} {label}");
            if splice.changed() {
                let replacement: Vec<TRow> =
                    projection.rows[splice.start..splice.start + splice.new_len].to_vec();
                mirror.splice(splice.start..splice.start + splice.old_len, replacement);
                *matches = splice_matches(
                    std::mem::take(matches),
                    &projection.folded,
                    query,
                    splice.start,
                    splice.start + splice.old_len,
                    splice.new_len,
                );
            }
            assert_eq!(mirror, &projection.rows, "seed {seed} {label} mirror");
            assert_eq!(
                matches,
                &matched_rows(&projection.folded, query),
                "seed {seed} {label} matches"
            );
        };

        for step in 0..140 {
            match next(&mut rng) % 14 {
                0..=3 => {
                    let id = format!("u{next_id}");
                    next_id += 1;
                    let source = if next(&mut rng) % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    };
                    let start = clock.saturating_sub((next(&mut rng) % 4000) as u64)
                        + (next(&mut rng) % 9000) as u64;
                    clock = clock.max(start);
                    let end = start + 150 + next(&mut rng) % 2500;
                    let text = texts[(next(&mut rng) as usize) % texts.len()];
                    let speaker = match next(&mut rng) % 4 {
                        0 => None,
                        1 => Some(names[(next(&mut rng) as usize) % names.len()]),
                        _ => Some(names[(next(&mut rng) as usize) % 2]),
                    };
                    let speaker_id = match next(&mut rng) % 3 {
                        0 => None,
                        _ => Some(1 + (next(&mut rng) % 4) as u32),
                    };
                    let is_final = next(&mut rng) % 3 != 0;
                    let line =
                        utterance(&id, source, start, end, text, is_final, speaker, speaker_id);
                    transcript.upsert(line);
                    all_ids.push(id);
                }
                4 => {
                    let count = transcript.utterances().len();
                    if count > 0 {
                        let index = (next(&mut rng) as usize) % count;
                        let mut line = transcript.utterances()[index].clone();
                        match next(&mut rng) % 5 {
                            0 => line.is_final = true,
                            1 => line.text = format!("{} edited", line.text),
                            2 => {
                                line.start_ms = line.start_ms.saturating_sub(1500);
                                line.end_ms = line.end_ms.max(line.start_ms + 200);
                            }
                            3 => {
                                line.speaker =
                                    Some(names[(next(&mut rng) as usize) % names.len()].into())
                            }
                            _ => line.speaker_id = Some(1 + (next(&mut rng) % 4) as u32),
                        }
                        transcript.upsert(line);
                        let id = transcript.utterances()[index].id.clone();
                        all_ids.push(id);
                    }
                }
                5 => {
                    let count = transcript.utterances().len();
                    if count > 2 {
                        let picks = 1 + (next(&mut rng) % 2) as usize;
                        let mut ids = Vec::new();
                        for _ in 0..picks {
                            let index = (next(&mut rng) as usize) % transcript.utterances().len();
                            ids.push(transcript.utterances()[index].id.clone());
                        }
                        transcript.remove(&ids);
                    }
                }
                6 => {
                    let source = if next(&mut rng) % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    };
                    transcript.retract_partials(source);
                }
                7 => {
                    let from = names[(next(&mut rng) as usize) % names.len()];
                    let to = names[(next(&mut rng) as usize) % names.len()];
                    transcript.rename_speaker(from, to);
                }
                8 => {
                    let source = if next(&mut rng) % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    };
                    let label = match next(&mut rng) % 3 {
                        0 => None,
                        _ => Some(names[(next(&mut rng) as usize) % names.len()].to_string()),
                    };
                    transcript.set_speaker_label_for_source(source, label);
                }
                9 => {
                    if next(&mut rng) % 2 == 0 {
                        let voice = if next(&mut rng) % 2 == 0 {
                            Voice::Named(names[(next(&mut rng) as usize) % names.len()].into())
                        } else {
                            Voice::Source(Source::Mic)
                        };
                        let choice = match next(&mut rng) % 3 {
                            0 => None,
                            1 => Some(true),
                            _ => Some(false),
                        };
                        transcript.choose_voice(voice, choice);
                    } else {
                        let id = if let Some(line) = transcript
                            .utterances()
                            .get((next(&mut rng) as usize) % transcript.utterances().len().max(1))
                        {
                            line.id.clone()
                        } else {
                            "missing".into()
                        };
                        if hidden.contains(&id) {
                            hidden.remove(&id);
                        } else {
                            hidden.insert(id);
                        }
                        hidden_revision += 1;
                    }
                }
                10 => {
                    self_name = match next(&mut rng) % 3 {
                        0 => None,
                        1 => Some("Richie".into()),
                        _ => Some("Dana".into()),
                    };
                }
                11 => {
                    let query_changed = (next(&mut rng) % 3) as usize;
                    query = match query_changed {
                        0 => "alpha".into(),
                        1 => "mid".into(),
                        _ => "dana".into(),
                    };
                    matches = matched_rows(&projection.folded, &query);
                }
                12 => {
                    let base = clock;
                    let source = if next(&mut rng) % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    };
                    let primary_id = format!("r{next_id}");
                    let insert_id = format!("r{}i", next_id);
                    next_id += 1;
                    let mut primary = utterance(
                        &primary_id,
                        source,
                        base,
                        base + 200,
                        "alpha beta",
                        true,
                        Some("Dana"),
                        Some(1),
                    );
                    primary.words = vec![
                        Word {
                            text: "alpha".into(),
                            start_ms: base,
                            end_ms: base + 60,
                        },
                        Word {
                            text: "beta".into(),
                            start_ms: base + 120,
                            end_ms: base + 200,
                        },
                    ];
                    transcript.upsert(primary);
                    let mut insert = utterance(
                        &insert_id,
                        source,
                        base + 80,
                        base + 100,
                        "mid",
                        true,
                        Some("Dana"),
                        Some(1),
                    );
                    insert.words = vec![Word {
                        text: "mid".into(),
                        start_ms: base + 80,
                        end_ms: base + 100,
                    }];
                    transcript.upsert(insert);
                    all_ids.push(primary_id);
                    all_ids.push(insert_id);
                    clock += 260;
                }
                _ => {
                    if !all_ids.is_empty() {
                        let id = &all_ids[(next(&mut rng) as usize) % all_ids.len()];
                        transcript.remove(&[id.clone()]);
                    }
                }
            }
            if step % 3 == 0 || step > 125 {
                sync_and_check(
                    &transcript,
                    &hidden,
                    hidden_revision,
                    &self_name,
                    &mut projection,
                    &mut mirror,
                    &query,
                    &mut matches,
                    &format!("step {step}"),
                );
            }
        }
        for _ in 0..300 {
            let id = format!("burst{next_id}");
            next_id += 1;
            transcript.upsert(utterance(
                &id,
                Source::System,
                clock,
                clock + 500,
                "alpha burst",
                true,
                Some("Sam"),
                Some(2),
            ));
            clock += 600;
        }
        sync_and_check(
            &transcript,
            &hidden,
            hidden_revision,
            &self_name,
            &mut projection,
            &mut mirror,
            &query,
            &mut matches,
            "burst",
        );
    }
}

#[test]
fn incremental_projection_handles_hidden_repairs_and_find_splices() {
    use super::transcript::{RowProjection, matched_rows, splice_matches};
    use cap_meetings::transcript::{Utterance, Word};

    let started_at = Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).single();
    let mut transcript = Transcript::new();
    let primary = Utterance {
        id: "p".into(),
        source: Source::System,
        speaker: None,
        speaker_id: Some(2),
        start_ms: 1_000,
        end_ms: 1_200,
        text: "alpha beta".into(),
        is_final: true,
        words: vec![
            Word {
                text: "alpha".into(),
                start_ms: 1_000,
                end_ms: 1_060,
            },
            Word {
                text: "beta".into(),
                start_ms: 1_120,
                end_ms: 1_200,
            },
        ],
    };
    transcript.upsert(primary);
    let repair = Utterance {
        id: "r".into(),
        source: Source::System,
        speaker: None,
        speaker_id: Some(2),
        start_ms: 1_080,
        end_ms: 1_100,
        text: "mid".into(),
        is_final: true,
        words: vec![Word {
            text: "mid".into(),
            start_ms: 1_080,
            end_ms: 1_100,
        }],
    };
    transcript.upsert(repair);
    let mut hidden = HashSet::new();
    let mut hidden_revision = 0u64;
    let mut projection = RowProjection::default();
    let query = String::from("mid");
    let mut matches = Vec::new();
    let splice = projection.sync(&transcript, started_at, None, &hidden, hidden_revision);
    assert!(splice.changed());
    assert_eq!(
        projection.rows,
        transcript_rows(&transcript, started_at, None, &hidden)
    );
    matches = splice_matches(
        matches,
        &projection.folded,
        &query,
        splice.start,
        splice.start + splice.old_len,
        splice.new_len,
    );
    assert_eq!(matches, matched_rows(&projection.folded, &query));
    assert_eq!(matches.len(), 1);
    hidden.insert("r".into());
    hidden_revision += 1;
    let splice = projection.sync(&transcript, started_at, None, &hidden, hidden_revision);
    assert!(splice.changed());
    assert_eq!(
        projection.rows,
        transcript_rows(&transcript, started_at, None, &hidden)
    );
    assert!(matches!(projection.rows[1], TRow::Turn(ref turn) if turn.text == "alpha beta"));
    matches = splice_matches(
        matches,
        &projection.folded,
        &query,
        splice.start,
        splice.start + splice.old_len,
        splice.new_len,
    );
    assert!(matches.is_empty());
    hidden.clear();
    hidden_revision += 1;
    projection.sync(&transcript, started_at, None, &hidden, hidden_revision);
    assert!(matches!(projection.rows[1], TRow::Turn(ref turn) if turn.text == "alpha mid beta"));
    let mut partial = Transcript::new();
    partial.upsert(Utterance {
        id: "live".into(),
        source: Source::Mic,
        speaker: None,
        speaker_id: None,
        start_ms: 5_000,
        end_ms: 5_400,
        text: "still talking".into(),
        is_final: false,
        words: Vec::new(),
    });
    projection.sync(&partial, started_at, None, &hidden, hidden_revision);
    assert!(matches!(
        projection.rows[1],
        TRow::Turn(ref turn) if turn.text == "still talking" && turn.partial
    ));
    let mut done = partial.get("live").unwrap().clone();
    done.text = "finished talking".into();
    done.is_final = true;
    partial.upsert(done);
    let splice = projection.sync(&partial, started_at, None, &hidden, hidden_revision);
    assert!(splice.changed());
    assert_eq!(
        projection.rows,
        transcript_rows(&partial, started_at, None, &hidden)
    );
}

#[test]
#[ignore]
fn bench_transcript_delta_scaling() {
    use super::transcript::{RowProjection, splice_matches};
    use crate::alloc_count::{ALLOCATIONS, BYTES};
    use cap_diarize::SpeakerId;
    use cap_meetings::transcript::{SpeakerLabel, Turn, Utterance};
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    struct BaselineColours {
        voices: HashMap<u32, Option<usize>>,
        names: HashMap<String, Option<usize>>,
    }

    impl BaselineColours {
        fn new(transcript: &Transcript, self_name: Option<&str>) -> Self {
            let key = |name: &str| name.trim().to_lowercase();
            let mut voices: HashMap<u32, Option<usize>> = HashMap::new();
            let mut names: HashMap<String, Option<usize>> = HashMap::new();
            for name in [self_name, transcript.speaker_label_for_source(Source::Mic)]
                .into_iter()
                .flatten()
                .filter(|name| !name.trim().is_empty())
            {
                names.insert(key(name), None);
            }
            if let Some(known) = transcript.names() {
                if let Some(user) = known.user() {
                    voices.insert(user.0, None);
                }
                let mut numbered: Vec<(u32, SpeakerId)> =
                    known.numbers().iter().map(|(id, n)| (*n, *id)).collect();
                numbered.sort();
                for (rank, (_, id)) in numbered.into_iter().enumerate() {
                    voices.entry(id.0).or_insert(Some(rank + 1));
                }
                for (id, name) in known.renames() {
                    if let Some(slot) = voices.get(&id.0) {
                        names.entry(key(name)).or_insert(*slot);
                    }
                }
                for id in transcript.utterances().iter().filter_map(|u| u.speaker_id) {
                    if !voices.contains_key(&id)
                        && let Some(cap_diarize::Label::Named(name)) = known.label(SpeakerId(id))
                    {
                        names.entry(key(&name)).or_insert(Some(0));
                    }
                }
            }
            let mut alone = 0;
            for utterance in transcript.utterances() {
                let Some(name) = utterance
                    .speaker
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                else {
                    continue;
                };
                names.entry(key(name)).or_insert_with(|| {
                    let slot =
                        super::style::SPEAKER_COLOURS - 1 - alone % super::style::SPEAKER_COLOURS;
                    alone += 1;
                    Some(slot)
                });
            }
            Self { voices, names }
        }

        fn of(&self, turn: &Turn, who: &SpeakerLabel) -> Option<usize> {
            if *who == SpeakerLabel::User {
                return None;
            }
            if let Some(name) = turn.speaker.as_deref().filter(|n| !n.trim().is_empty()) {
                return self
                    .names
                    .get(&name.trim().to_lowercase())
                    .copied()
                    .unwrap_or(Some(0));
            }
            match turn.speaker_id {
                Some(id) => self.voices.get(&id).copied().unwrap_or(Some(0)),
                None if turn.source == Source::Mic => None,
                None => Some(0),
            }
        }
    }

    fn baseline_build_rows(
        transcript: &Transcript,
        self_name: Option<&str>,
        hidden: &HashSet<String>,
    ) -> Vec<TRow> {
        let colours = BaselineColours::new(transcript, self_name);
        let filtered;
        let transcript = if hidden.is_empty() {
            transcript
        } else {
            let mut copy = transcript.clone();
            let ids: Vec<&String> = hidden.iter().collect();
            copy.remove(&ids);
            filtered = copy;
            &filtered
        };
        let partial: HashSet<&str> = transcript
            .utterances()
            .iter()
            .filter(|u| !u.is_final)
            .map(|u| u.id.as_str())
            .collect();
        let mut rows = Vec::new();
        for group in transcript.minute_groups() {
            rows.push(TRow::Minute {
                minute: group.minute,
                label: super::transcript::minute_label(None, group.minute),
            });
            for turn in group.turns {
                let who = transcript.turn_speaker(&turn);
                let label = super::export::word_speaker(&who, self_name);
                let placeholder = match &who {
                    SpeakerLabel::Named(_) => false,
                    SpeakerLabel::User => self_name.is_none_or(|n| n.trim().is_empty()),
                    SpeakerLabel::Person(_) | SpeakerLabel::Others => true,
                };
                let color = colours.of(&turn, &who);
                let voice = turn
                    .speaker
                    .as_deref()
                    .is_none_or(|n| n.trim().is_empty())
                    .then_some(turn.speaker_id)
                    .flatten()
                    .map(SpeakerId);
                let names = transcript.names();
                let you = voice.is_some_and(|id| {
                    names.and_then(|n| n.label(id)) == Some(cap_diarize::Label::User)
                });
                let disowned = voice.is_some_and(|id| names.is_some_and(|n| n.is_not_user(id)));
                let left_out = transcript.turn_left_out(&turn);
                rows.push(TRow::Turn(TurnRow {
                    source: turn.source,
                    speaker: turn.speaker.clone(),
                    speaker_id: turn.speaker_id,
                    label,
                    placeholder,
                    color,
                    start_ms: turn.start_ms,
                    stamp: cap_meetings::transcript::format_timestamp(turn.start_ms).into(),
                    partial: turn
                        .utterance_ids
                        .iter()
                        .any(|id| partial.contains(id.as_str())),
                    text: turn.text.into(),
                    ids: turn.utterance_ids,
                    you,
                    disowned,
                    left_out,
                }));
            }
        }
        rows
    }

    fn synthetic(n: usize) -> Transcript {
        let mut transcript = Transcript::new();
        for i in 0..n {
            let system = i % 2 == 0;
            let speaker = if system {
                if i == 4 {
                    Some("Person 3".to_string())
                } else {
                    Some("Dana".to_string())
                }
            } else {
                None
            };
            let speaker_id = if system {
                Some(if i == 4 { 3 } else { 2 })
            } else {
                Some(1)
            };
            transcript.upsert(Utterance {
                id: format!("u{i:06}"),
                source: if system { Source::System } else { Source::Mic },
                speaker,
                speaker_id,
                start_ms: i as u64 * 1_000,
                end_ms: i as u64 * 1_000 + 800,
                text: format!("sentence {i} alpha beta gamma roadmap"),
                is_final: true,
                words: Vec::new(),
            });
        }
        transcript
    }

    struct Report {
        baseline_ns: u128,
        after_ns: u128,
        baseline_allocs: usize,
        after_allocs: usize,
        baseline_bytes: usize,
        after_bytes: usize,
        baseline_rows: usize,
        after_rows: usize,
        baseline_clones: usize,
        after_clones: usize,
    }

    fn run_case(n: usize, hidden_fraction: usize, query: &str, ticks: usize) -> Report {
        let mut transcript = synthetic(n);
        let self_name = Some("Richie");
        let mut hidden = HashSet::new();
        if hidden_fraction > 0 {
            for i in (0..n).step_by(hidden_fraction) {
                if i != 4 {
                    hidden.insert(format!("u{i:06}"));
                }
            }
        }
        let hidden_revision = 1u64;
        let mut projection = RowProjection::default();
        projection.sync(&transcript, None, self_name, &hidden, hidden_revision);
        let mut prev_rows = baseline_build_rows(&transcript, self_name, &hidden);
        let mut after_matches =
            super::transcript::matched_rows(&projection.folded, &query.to_lowercase());
        let mut live_id = String::new();
        let mut live_start = n as u64 * 1_000 + 5_000;
        let mut baseline_times = Vec::with_capacity(ticks);
        let mut after_times = Vec::with_capacity(ticks);
        let mut baseline_allocs = 0usize;
        let mut after_allocs = 0usize;
        let mut baseline_bytes = 0usize;
        let mut after_bytes = 0usize;
        let mut baseline_rows = 0usize;
        let mut after_rows = 0usize;
        let mut baseline_clones = 0usize;
        let folded_query = query.to_lowercase();
        for tick in 0..ticks {
            match tick % 3 {
                0 => {
                    live_id = format!("live{}", tick / 3);
                    live_start += 5_000;
                    transcript.upsert(Utterance {
                        id: live_id.clone(),
                        source: Source::System,
                        speaker: Some("Person 3".to_string()),
                        speaker_id: Some(3),
                        start_ms: live_start,
                        end_ms: live_start + 500,
                        text: format!("live {tick} alpha"),
                        is_final: false,
                        words: Vec::new(),
                    });
                }
                1 => {
                    let mut line = transcript.get(&live_id).unwrap().clone();
                    line.text = format!("live {tick} alpha beta");
                    line.end_ms += 200;
                    transcript.upsert(line);
                }
                _ => {
                    let mut line = transcript.get(&live_id).unwrap().clone();
                    line.is_final = true;
                    transcript.upsert(line);
                }
            }
            let clone_cost = usize::from(!hidden.is_empty());
            ALLOCATIONS.store(0, Ordering::Relaxed);
            BYTES.store(0, Ordering::Relaxed);
            let start = Instant::now();
            let rows = baseline_build_rows(&transcript, self_name, &hidden);
            let _prefix = super::transcript::common_prefix(&prev_rows, &rows);
            let matches: Vec<usize> = if folded_query.is_empty() {
                Vec::new()
            } else {
                rows.iter()
                    .enumerate()
                    .filter(|(_, row)| match row {
                        TRow::Turn(turn) => turn.text.to_lowercase().contains(&folded_query),
                        TRow::Minute { .. } => false,
                    })
                    .map(|(index, _)| index)
                    .collect()
            };
            baseline_times.push(start.elapsed().as_nanos());
            baseline_allocs += ALLOCATIONS.load(Ordering::Relaxed);
            baseline_bytes += BYTES.load(Ordering::Relaxed);
            baseline_rows += rows.len();
            baseline_clones += clone_cost;
            assert!(matches.len() <= rows.len());
            prev_rows = rows;
            ALLOCATIONS.store(0, Ordering::Relaxed);
            BYTES.store(0, Ordering::Relaxed);
            let start = Instant::now();
            let splice = projection.sync(&transcript, None, self_name, &hidden, hidden_revision);
            after_matches = splice_matches(
                std::mem::take(&mut after_matches),
                &projection.folded,
                &folded_query,
                splice.start,
                splice.start + splice.old_len,
                splice.new_len,
            );
            after_times.push(start.elapsed().as_nanos());
            after_allocs += ALLOCATIONS.load(Ordering::Relaxed);
            after_bytes += BYTES.load(Ordering::Relaxed);
            after_rows += splice.rebuilt_rows;
        }
        assert_eq!(projection.rows, prev_rows, "after rows equal baseline");
        assert_eq!(
            after_matches,
            super::transcript::matched_rows(&projection.folded, &folded_query)
        );
        baseline_times.sort_unstable();
        after_times.sort_unstable();
        Report {
            baseline_ns: baseline_times[baseline_times.len() / 2],
            after_ns: after_times[after_times.len() / 2],
            baseline_allocs,
            after_allocs,
            baseline_bytes,
            after_bytes,
            baseline_rows,
            after_rows,
            baseline_clones,
            after_clones: 0,
        }
    }

    for (name, n, hidden_fraction, query, ticks) in [
        (
            "typical 5k partial/final, no find",
            5_000,
            0usize,
            "",
            18usize,
        ),
        (
            "10k partial/final + find",
            10_000,
            0usize,
            "sentence 99",
            18usize,
        ),
        ("worst 20k hidden + find", 20_000, 5usize, "alpha", 60usize),
    ] {
        let report = run_case(n, hidden_fraction, query, ticks);
        let base_us = report.baseline_ns as f64 / 1_000.0;
        let after_us = report.after_ns as f64 / 1_000.0;
        println!(
            "{name}:\n  BEFORE: {base_us:.1} us/tick, rows rebuilt {:.0}/tick, clones {:.1}/tick, allocs {:.0}/tick, bytes {:.0}/tick\n  AFTER:  {after_us:.1} us/tick, rows rebuilt {:.1}/tick, clones {:.1}/tick, allocs {:.0}/tick, bytes {:.0}/tick\n  speedup: {:.1}x",
            report.baseline_rows as f64 / ticks as f64,
            report.baseline_clones as f64 / ticks as f64,
            report.baseline_allocs as f64 / ticks as f64,
            report.baseline_bytes as f64 / ticks as f64,
            report.after_rows as f64 / ticks as f64,
            report.after_clones as f64 / ticks as f64,
            report.after_allocs as f64 / ticks as f64,
            report.after_bytes as f64 / ticks as f64,
            report.baseline_ns as f64 / report.after_ns.max(1) as f64,
        );
    }
}

fn copy_dir_all(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn seeded_library(root: &std::path::Path) -> (Library, Vec<String>) {
    let library = Library::open(root).unwrap();
    let at = Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap();
    let folder = library.create_folder("Work", None, at, 900).unwrap();
    let mut ids = Vec::new();
    for i in 0..10u64 {
        let kind = if i % 2 == 0 {
            DocKind::Meeting
        } else {
            DocKind::Note
        };
        let mut doc = library
            .create(kind, at - ChronoDuration::hours(i as i64), i + 1)
            .unwrap();
        doc.title = format!("Doc {i}");
        doc.title_is_auto = false;
        doc.tags = vec![format!("tag-{i}")];
        if i % 3 == 0 {
            doc.folder_id = Some(folder.id.clone());
        }
        if i % 5 == 0 {
            doc.trashed_at = Some(at - ChronoDuration::minutes(i as i64));
        }
        if let Some(meeting) = doc.meeting.as_mut() {
            meeting.started_at = Some(at - ChronoDuration::hours(i as i64));
            meeting.participants = vec![format!("Person {i}")];
        }
        library.save(&doc).unwrap();
        ids.push(doc.id);
    }
    (library, ids)
}

fn normalized_snapshot(
    snapshot: Snapshot,
) -> (
    Vec<DocMeta>,
    Vec<DocMeta>,
    Vec<cap_meetings::library::Folder>,
) {
    let fixed = Utc.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap();
    let mut docs = snapshot.docs;
    let mut trashed = snapshot.trashed;
    for doc in docs.iter_mut().chain(trashed.iter_mut()) {
        doc.updated_at = fixed;
        doc.trashed_at = doc.trashed_at.map(|_| fixed);
    }
    (docs, trashed, snapshot.folders)
}

fn normalized_doc_bytes(path: &std::path::Path) -> Vec<u8> {
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    if let serde_json::Value::Object(map) = &mut value {
        for key in ["updatedAt", "trashedAt"] {
            if let Some(value) = map.get_mut(key)
                && !value.is_null()
            {
                *value = serde_json::Value::String("normalized".into());
            }
        }
    }
    serde_json::to_vec_pretty(&value).unwrap()
}

fn assert_libraries_match(a: &std::path::Path, b: &std::path::Path) {
    let names = |root: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(a), names(b));
    for name in names(a) {
        let pa = a.join(&name);
        let pb = b.join(&name);
        if pa.is_dir() {
            let doc_a = pa.join("doc.json");
            let doc_b = pb.join("doc.json");
            assert_eq!(doc_a.exists(), doc_b.exists(), "{name}");
            if doc_a.exists() {
                assert_eq!(
                    normalized_doc_bytes(&doc_a),
                    normalized_doc_bytes(&doc_b),
                    "{name}"
                );
            }
        } else if name == "folders.json" {
            assert_eq!(std::fs::read(&pa).unwrap(), std::fs::read(&pb).unwrap());
        }
    }
}

#[gpui::test]
fn batch_document_actions_match_single_id_reference_randomized(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let seed_dir = root.path().join("seed");
    let (_seed_library, seed_ids) = seeded_library(&seed_dir);
    let dir_a = root.path().join("a");
    let dir_b = root.path().join("b");
    copy_dir_all(&seed_dir, &dir_a);
    copy_dir_all(&seed_dir, &dir_b);
    let lib_a = Library::open(&dir_a).unwrap();
    let lib_b = Library::open(&dir_b).unwrap();
    let cx = cx.add_empty_window();
    let store_a = cx.update(|_, cx| cx.new(|cx| DocStore::with_library(Some(lib_a.clone()), cx)));
    let store_b = cx.update(|_, cx| cx.new(|cx| DocStore::with_library(Some(lib_b.clone()), cx)));
    cx.run_until_parked();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let folder = lib_a.folders().unwrap()[0].id.clone();
    let mut seen = [false; 5];
    for _ in 0..60 {
        let pick = next() >> 33;
        let action = (pick % 5) as usize;
        seen[action] = true;
        let count = ((pick >> 8) % 5) as usize;
        let mut ids = Vec::new();
        for _ in 0..count {
            let all: Vec<String> = store_a.read_with(cx, |s, _| {
                s.snapshot
                    .docs
                    .iter()
                    .chain(s.snapshot.trashed.iter())
                    .map(|doc| doc.id.clone())
                    .collect()
            });
            if all.is_empty() {
                break;
            }
            let index = ((next() >> 16) as usize) % all.len();
            ids.push(all[index].clone());
        }
        match action {
            0 => {
                let pinned = next() & 1 == 0;
                store_a.update(cx, |s, cx| s.set_pinned(ids.clone(), pinned, cx));
                for id in &ids {
                    store_b.update(cx, |s, cx| {
                        s.update_meta(id, move |meta| meta.pinned = pinned, cx)
                    });
                }
            }
            1 => {
                let target = if next() & 1 == 0 {
                    None
                } else {
                    Some(folder.clone())
                };
                let reference = target.clone();
                store_a.update(cx, |s, cx| s.move_to_folder(ids.clone(), target, cx));
                for id in &ids {
                    let target = reference.clone();
                    store_b.update(cx, |s, cx| {
                        s.update_meta(id, move |meta| meta.folder_id = target.clone(), cx)
                    });
                }
            }
            2 => {
                let now = Utc::now();
                let reference = ids.clone();
                store_a.update(cx, |s, cx| s.trash(ids.clone(), cx));
                for id in &reference {
                    store_b.update(cx, |s, cx| {
                        s.update_meta(id, move |meta| meta.trashed_at = Some(now), cx)
                    });
                }
            }
            3 => {
                store_a.update(cx, |s, cx| s.restore(ids.clone(), cx));
                for id in &ids {
                    store_b.update(cx, |s, cx| {
                        s.update_meta(id, move |meta| meta.trashed_at = None, cx)
                    });
                }
            }
            _ => {
                let reference = ids.clone();
                store_a.update(cx, |s, cx| s.delete_permanently(ids.clone(), cx));
                for id in reference {
                    store_b.update(cx, |s, cx| s.delete_permanently(vec![id], cx));
                }
            }
        }
        let a = normalized_snapshot(store_a.read_with(cx, |s, _| (*s.snapshot).clone()));
        let b = normalized_snapshot(store_b.read_with(cx, |s, _| (*s.snapshot).clone()));
        assert_eq!(a, b);
        assert_libraries_match(&dir_a, &dir_b);
    }
    assert!(seen.into_iter().all(|seen| seen));
    assert!(!seed_ids.is_empty());
}

#[gpui::test]
fn batch_document_actions_emit_one_event_and_rebuild_once(cx: &mut TestAppContext) {
    use std::{cell::RefCell, rc::Rc, sync::atomic::Ordering};

    let (f, cx) = fixture(cx);
    let (home, cx) = cx.add_window_view(|window, cx| {
        super::home::Home::new(
            f.store.clone(),
            gpui::WeakEntity::new_invalid(),
            &Theme::light(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let events = Rc::new(RefCell::new(Vec::<String>::new()));
    let seen = events.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&f.store, move |_, event: &super::store::StoreEvent, _| {
            let text = format!("{event:?}");
            let name = text
                .split(['(', ' '])
                .next()
                .unwrap_or_default()
                .to_string();
            seen.borrow_mut().push(name);
        })
    });
    f.store.update(cx, |store, cx| store.open(None, cx));
    let reset = |events: &Rc<RefCell<Vec<String>>>| {
        events.borrow_mut().clear();
        super::home::REBUILDS.store(0, Ordering::Relaxed);
    };
    let ids = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .map(|doc| doc.id.clone())
            .collect::<Vec<_>>()
    });
    let folder = f
        .library
        .create_folder("Work", None, Utc::now(), 7)
        .unwrap()
        .id;
    reset(&events);
    f.store
        .update(cx, |s, cx| s.set_pinned(ids.clone(), true, cx));
    assert_eq!(*events.borrow(), vec!["MetaChangedMany"]);
    assert_eq!(super::home::REBUILDS.load(Ordering::Relaxed), 1);
    reset(&events);
    f.store
        .update(cx, |s, cx| s.move_to_folder(ids.clone(), Some(folder), cx));
    assert_eq!(*events.borrow(), vec!["MetaChangedMany"]);
    assert_eq!(super::home::REBUILDS.load(Ordering::Relaxed), 1);
    reset(&events);
    f.store.update(cx, |s, cx| s.trash(ids.clone(), cx));
    assert_eq!(*events.borrow(), vec!["MetaChangedMany"]);
    assert_eq!(super::home::REBUILDS.load(Ordering::Relaxed), 1);
    reset(&events);
    f.store.update(cx, |s, cx| s.restore(ids.clone(), cx));
    assert_eq!(*events.borrow(), vec!["MetaChangedMany"]);
    assert_eq!(super::home::REBUILDS.load(Ordering::Relaxed), 1);
    reset(&events);
    let to_delete = ids[..2].to_vec();
    f.store
        .update(cx, |s, cx| s.delete_permanently(to_delete, cx));
    assert_eq!(*events.borrow(), vec!["Listed"]);
    assert_eq!(super::home::REBUILDS.load(Ordering::Relaxed), 1);
    reset(&events);
    let single = ids[2].clone();
    f.store
        .update(cx, |s, cx| s.set_pinned(vec![single.clone()], false, cx));
    assert_eq!(*events.borrow(), vec!["MetaChanged"]);
    assert_eq!(super::home::REBUILDS.load(Ordering::Relaxed), 1);
    drop(home);
}

#[gpui::test]
fn batch_document_actions_submit_one_writer_job(cx: &mut TestAppContext) {
    let (f, cx) = fixture(cx);
    let ids = f.store.read_with(cx, |s, _| {
        s.snapshot
            .docs
            .iter()
            .map(|doc| doc.id.clone())
            .collect::<Vec<_>>()
    });
    let folder = f
        .library
        .create_folder("Work", None, Utc::now(), 7)
        .unwrap()
        .id;
    super::writer::hold();
    f.store
        .update(cx, |s, cx| s.set_pinned(ids.clone(), true, cx));
    assert_eq!(super::writer::held_count(), 1);
    super::writer::release();
    for id in &ids {
        assert!(f.library.load(id).unwrap().pinned);
    }
    super::writer::hold();
    f.store.update(cx, |s, cx| {
        s.move_to_folder(ids.clone(), Some(folder.clone()), cx)
    });
    assert_eq!(super::writer::held_count(), 1);
    super::writer::release();
    for id in &ids {
        assert_eq!(
            f.library.load(id).unwrap().folder_id.as_deref(),
            Some(folder.as_str())
        );
    }
    super::writer::hold();
    f.store.update(cx, |s, cx| s.trash(ids.clone(), cx));
    assert_eq!(super::writer::held_count(), 1);
    super::writer::release();
    for id in &ids {
        assert!(f.library.load(id).unwrap().is_trashed());
    }
    super::writer::hold();
    f.store.update(cx, |s, cx| s.restore(ids.clone(), cx));
    assert_eq!(super::writer::held_count(), 1);
    super::writer::release();
    for id in &ids {
        assert!(!f.library.load(id).unwrap().is_trashed());
    }
    super::writer::hold();
    f.store
        .update(cx, |s, cx| s.delete_permanently(ids.clone(), cx));
    assert_eq!(super::writer::held_count(), 1);
    super::writer::release();
    for id in &ids {
        assert!(f.library.load(id).is_err());
    }
    super::writer::hold();
    f.store
        .update(cx, |s, cx| s.set_pinned(Vec::new(), true, cx));
    assert_eq!(super::writer::held_count(), 0);
    super::writer::release();
}

fn document_owned_bytes(meta: &DocMeta) -> usize {
    let mut bytes = meta.id.len() + 24 + meta.title.len() + 24;
    bytes += meta.tags.iter().map(|tag| tag.len() + 32).sum::<usize>();
    for optional in [&meta.template_id, &meta.folder_id] {
        bytes += optional.as_ref().map_or(0, |value| value.len() + 24);
    }
    if let Some(meeting) = &meta.meeting {
        for optional in [
            &meeting.app_id,
            &meeting.app_name,
            &meeting.engine,
            &meeting.language,
        ] {
            bytes += optional.as_ref().map_or(0, |value| value.len() + 24);
        }
        bytes += meeting
            .stop_reason
            .as_ref()
            .map_or(0, |reason| format!("{reason:?}").len() + 24);
        bytes += meeting
            .participants
            .iter()
            .map(|name| name.len() + 24)
            .sum::<usize>();
        bytes += meeting
            .audio
            .iter()
            .map(|track| track.file.len() + track.codec.len() + 80)
            .sum::<usize>();
        bytes += meeting
            .extra
            .iter()
            .map(|(key, value)| key.len() + value.to_string().len() + 72)
            .sum::<usize>();
        if let Some(event) = &meeting.event {
            bytes += event.id.len() + event.title.len() + 48;
            for optional in [&event.link, &event.calendar_name] {
                bytes += optional.as_ref().map_or(0, |value| value.len() + 24);
            }
            bytes += event
                .attendees
                .iter()
                .map(|attendee| {
                    attendee.name.as_ref().map_or(0, |name| name.len() + 24)
                        + attendee.email.as_ref().map_or(0, |email| email.len() + 24)
                        + 16
                })
                .sum::<usize>();
        }
    }
    bytes += meta
        .extra
        .iter()
        .map(|(key, value)| key.len() + value.to_string().len() + 72)
        .sum::<usize>();
    bytes
}

fn synthetic_document(index: usize, now: chrono::DateTime<Utc>) -> DocMeta {
    let kind = if index % 2 == 0 {
        DocKind::Meeting
    } else {
        DocKind::Note
    };
    let mut doc = DocMeta::new(
        format!("doc-{index:04}"),
        kind,
        now - ChronoDuration::minutes(index as i64),
    );
    doc.title = format!(
        "Quarterly planning review with the product and design team for project number {index:04}"
    );
    doc.title_is_auto = false;
    doc.tags = vec!["planning".into(), format!("tag-{index:04}")];
    if let Some(meeting) = doc.meeting.as_mut() {
        meeting.started_at = Some(now - ChronoDuration::minutes(index as i64));
        meeting.duration_ms = 1_800_000 + index as u64 * 1_000;
        meeting.app_name = Some("Zoom Workplace".into());
        meeting.participants = vec![
            format!("Participant One {index:04}"),
            format!("Participant Two {index:04}"),
        ];
        meeting.transcript_chars = 12_000 + index as u64;
        meeting.audio = vec![cap_meetings::library::AudioTrack {
            source: Source::Mic,
            file: "audio/you-0001.ogg".into(),
            codec: "opus".into(),
            duration_ms: 1_800_000,
        }];
    }
    doc.extra.insert(
        super::pane::PREVIEW_KEY.into(),
        serde_json::Value::String(format!(
            "Preview paragraph for document {index:04} covering the decisions, owners, and follow-up dates from the meeting in enough detail to resemble a real note preview."
        )),
    );
    doc
}

#[gpui::test]
#[ignore = "documents batch benchmark"]
fn documents_batch_benchmark(cx: &mut TestAppContext) {
    use std::{
        cell::RefCell, collections::BTreeMap, rc::Rc, sync::atomic::Ordering, time::Instant,
    };

    let n = 1_000;
    let now = Utc.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap();
    let template: Vec<DocMeta> = (0..n).map(|i| synthetic_document(i, now)).collect();
    let ids: Vec<String> = template.iter().map(|doc| doc.id.clone()).collect();
    let owned_bytes = template.iter().map(document_owned_bytes).sum::<usize>();
    let average_bytes = owned_bytes / n;
    let fresh = || Snapshot {
        docs: template.clone(),
        trashed: Vec::new(),
        folders: Vec::new(),
    };

    let store = cx.update(|cx| cx.new(|cx| DocStore::with_library(None, cx)));
    let (home, cx) = cx.add_window_view(|window, cx| {
        super::home::Home::new(
            store.clone(),
            gpui::WeakEntity::new_invalid(),
            &Theme::light(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let events = Rc::new(RefCell::new(Vec::<String>::new()));
    let seen = events.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&store, move |_, event: &super::store::StoreEvent, _| {
            let text = format!("{event:?}");
            let name = text
                .split(['(', ' '])
                .next()
                .unwrap_or_default()
                .to_string();
            seen.borrow_mut().push(name);
        })
    });

    for action in ["pin", "trash", "delete"] {
        let mut samples = Vec::new();
        let mut event_counts = BTreeMap::new();
        let mut rebuilds = 0;
        let mut clones = 0;
        for _ in 0..3 {
            let snapshot = fresh();
            store.update(cx, |store, _| store.set_snapshot_for_test(snapshot));
            events.borrow_mut().clear();
            super::home::REBUILDS.store(0, Ordering::Relaxed);
            super::store::BUILD_ROWS_CLONES.store(0, Ordering::Relaxed);
            let started = Instant::now();
            match action {
                "pin" => store.update(cx, |store, cx| store.set_pinned(ids.clone(), true, cx)),
                "trash" => store.update(cx, |store, cx| store.trash(ids.clone(), cx)),
                _ => store.update(cx, |store, cx| store.delete_permanently(ids.clone(), cx)),
            }
            samples.push(started.elapsed().as_secs_f64() * 1000.);
            event_counts.clear();
            for name in events.borrow().iter() {
                *event_counts.entry(name.clone()).or_insert(0) += 1;
            }
            rebuilds = super::home::REBUILDS.load(Ordering::Relaxed);
            clones = super::store::BUILD_ROWS_CLONES.load(Ordering::Relaxed);
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "documents-bench batch {action}: median {:.3} ms (min {:.3}, max {:.3}), events {:?}, rebuilds {}, docmeta_clones {}, clone_bytes {}",
            samples[1],
            samples[0],
            samples[2],
            event_counts,
            rebuilds,
            clones,
            clones * average_bytes as u64,
        );
    }
    std::mem::drop(home);
}
