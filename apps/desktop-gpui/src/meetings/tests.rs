use cap_meetings::{
    library::{Attendee, DocKind, DocMeta, EventSnapshot, Library, MeetingDetails},
    templates::built_in_templates,
    transcript::{LogLine, Source, Transcript, Utterance, Word, append_jsonl},
};
use chrono::{TimeZone, Utc};
use cpal::SampleFormat;
use std::time::{Duration, Instant};

use super::{
    audio_file::{OpusOggWriter, probe_duration_ms},
    calendar::{self, normalize_feed_url},
    capture::{SegmentJob, utterance_id},
    cloud::{self, Batcher, CloudError, CloudWord},
    engine,
    generate::{self, NotesError, SseEvent, SseParser},
    listening_cue, persist, speakers,
    timeline::{self, Aligner, RATE, decode_interleaved},
};

#[gpui::test]
fn disconnecting_an_account_cancels_its_queued_reconnect(cx: &mut gpui::TestAppContext) {
    use super::accounts::{Cancel, ConnectState, Connected, Provider};
    use gpui::AppContext as _;

    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let owner = cx.new(|_| ());
    let (send, receive) = flume::bounded(1);
    let account = meetings.update(cx, |m, cx| {
        let account = m.add_calendar_account_for_tests(Provider::Google, "one@example.invalid");
        let other = m.add_calendar_account_for_tests(Provider::Microsoft, "two@example.invalid");
        m.wait_for_calendar_connection(
            Provider::Google,
            &owner,
            Cancel::default(),
            async move { Ok(receive.recv_async().await.unwrap()) },
            cx,
        );
        m.remove_calendar(&other, cx).unwrap();
        assert_eq!(m.calendar_connect_state().busy(), Some(Provider::Google));
        account
    });
    cx.run_until_parked();
    meetings.update(cx, |m, cx| {
        send.send(Connected {
            provider: Provider::Google,
            email: "one@example.invalid".into(),
            refresh_token: "for-tests".into(),
        })
        .unwrap();
        m.remove_calendar(&account, cx).unwrap();
    });
    cx.run_until_parked();
    meetings.read_with(cx, |m, _| {
        assert_eq!(m.calendar_connect_state(), ConnectState::Idle);
        assert!(m.calendar_sources().is_empty());
    });
}

#[gpui::test]
fn closing_only_the_initiating_window_cancels_calendar_sign_in(cx: &mut gpui::TestAppContext) {
    use super::accounts::{Cancel, ConnectState, Provider};
    use gpui::AppContext as _;

    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let owner = cx.new(|_| ());
    let unrelated = cx.new(|_| ());
    meetings.update(cx, |m, cx| {
        m.wait_for_calendar_connection(
            Provider::Microsoft,
            &owner,
            Cancel::default(),
            std::future::pending(),
            cx,
        );
    });
    drop(unrelated);
    cx.run_until_parked();
    meetings.read_with(cx, |m, _| {
        assert_eq!(m.calendar_connect_state().busy(), Some(Provider::Microsoft));
    });
    drop(owner);
    cx.update(|_| {});
    cx.run_until_parked();
    meetings.read_with(cx, |m, _| {
        assert_eq!(m.calendar_connect_state(), ConnectState::Idle);
        assert!(m.calendar_connect_task.is_none());
        assert!(m.calendar_connect_cancel.is_none());
    });
}

#[test]
fn only_an_untouched_new_plain_note_can_start_automatic_notes() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let scratch = dir.path().join("scratch");
    let created = library.create(DocKind::Note, Utc::now(), 1).unwrap();
    let mut meta = library.load(&created.id).unwrap();
    let origin = super::Origin {
        resume_doc: Some(meta.id.clone()),
        ..super::Origin::default()
    };
    assert!(!origin.fresh_for_summary(&library, &meta, &scratch));
    let origin = super::Origin {
        new_plain_note: true,
        ..origin
    };
    let fresh = |meta: &DocMeta| origin.fresh_for_summary(&library, meta, &scratch);
    assert!(fresh(&meta));
    meta.title = "Earlier title".into();
    assert!(!fresh(&meta));
    meta.title.clear();
    meta.meeting = Some(MeetingDetails::default());
    assert!(!fresh(&meta));
    meta.meeting = None;
    std::fs::create_dir(&scratch).unwrap();
    assert!(!fresh(&meta));
    std::fs::remove_dir(&scratch).unwrap();
    let doc = library.doc_dir(&meta.id).unwrap();
    for name in [
        "notes.json",
        "enhanced.json",
        "transcript.jsonl",
        "audio",
        "unknown",
    ] {
        let path = doc.join(name);
        std::fs::write(&path, b"unreadable").unwrap();
        assert!(!fresh(&meta), "{name}");
        std::fs::remove_file(path).unwrap();
    }
    assert!(fresh(&meta));
}

#[gpui::test]
fn prepared_notes_start_webhooks_only_on_the_first_recording(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    meetings.update(cx, |m, _| {
        m.library = Some(library.clone());
        let created = m.open_doc(&super::Origin::default()).unwrap().4;
        assert!(created.first_recording);
        assert!(created.fresh_for_summary);

        for (index, title) in ["Planning", ""].into_iter().enumerate() {
            let mut note = library
                .create(DocKind::Note, Utc::now(), index as u64)
                .unwrap();
            note.title = title.into();
            library.save(&note).unwrap();
            if title.is_empty() {
                let notes = cap_notes::Document::from_markdown("Discuss the launch date");
                library.write_notes(&note.id, &notes.to_json()).unwrap();
            }
            let origin = super::Origin {
                resume_doc: Some(note.id.clone()),
                ..Default::default()
            };
            let start = m.open_doc(&origin).unwrap().4;
            assert!(start.first_recording);
            assert!(!start.fresh_for_summary);

            let (mut retry, _, _, _, start) = m.open_doc(&origin).unwrap();
            assert!(start.first_recording);
            retry.meeting.as_mut().unwrap().started_at = Some(Utc::now());
            persist::register_capture(&library, &mut retry).unwrap();
            let resumed = m.open_doc(&origin).unwrap().4;
            assert!(!resumed.first_recording);
            assert!(!resumed.fresh_for_summary);
        }
    });
}

#[gpui::test]
fn an_existing_transcript_prevents_webhook_replay_without_a_start_time(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    let note = library.create(DocKind::Meeting, Utc::now(), 1).unwrap();
    let path = library.transcript_path(&note.id).unwrap();
    append_jsonl(
        &path,
        &[LogLine::Upsert {
            utterance: Utterance {
                id: "previous".into(),
                text: "Earlier meeting".into(),
                ..Default::default()
            },
        }],
    )
    .unwrap();
    meetings.update(cx, |m, _| {
        m.library = Some(library);
        let origin = super::Origin {
            resume_doc: Some(note.id),
            ..Default::default()
        };
        assert!(!m.open_doc(&origin).unwrap().4.first_recording);
    });
}

struct SimSource {
    aligner: Aligner,
    device_rate_scale: f64,
    exact: f64,
    emitted: u64,
}

impl SimSource {
    fn new(ppm: f64) -> Self {
        Self {
            aligner: Aligner::default(),
            device_rate_scale: 1.0 + ppm / 1e6,
            exact: 0.0,
            emitted: 0,
        }
    }

    fn deliver(&mut self, wall_end_secs: f64, chunk_secs: f64, lateness_secs: f64, use_end: bool) {
        self.exact += chunk_secs * f64::from(RATE) * self.device_rate_scale;
        let len = (self.exact.floor() as u64).saturating_sub(self.emitted) as usize;
        self.emitted += len as u64;
        let observed_secs = if use_end {
            wall_end_secs + lateness_secs - len as f64 / f64::from(RATE)
        } else {
            wall_end_secs - chunk_secs
        };
        self.aligner
            .place(timeline::seconds_to_samples(observed_secs), len);
    }

    fn error_ms(&self, wall_secs: f64) -> f64 {
        (self.aligner.written() as f64 - wall_secs * f64::from(RATE)) * 1000.0 / f64::from(RATE)
    }
}

#[test]
fn two_sources_with_opposite_clock_drift_stay_within_tens_of_ms_for_hours() {
    let mut mic = SimSource::new(180.0);
    let mut system = SimSource::new(-120.0);
    let chunk = 0.02;
    let mut wall = 0.0f64;
    let mut seed = 0x1234_5678u64;
    let mut worst_pair = 0.0f64;
    let mut worst_each = 0.0f64;
    let hours = 3.0;
    while wall < hours * 3600.0 {
        wall += chunk;
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let jitter = (seed >> 33) as f64 / (1u64 << 31) as f64 * 0.02;
        let in_stall = (1800.0..1802.5).contains(&wall);
        if in_stall {
            mic.exact += chunk * f64::from(RATE) * mic.device_rate_scale;
            mic.emitted = mic.exact.floor() as u64;
        } else {
            mic.deliver(wall, chunk, 0.0, false);
        }
        system.deliver(wall, chunk, jitter, true);
        if wall > 5.0 && !in_stall {
            let a = mic.error_ms(wall);
            let b = system.error_ms(wall);
            worst_each = worst_each.max(a.abs());
            worst_pair = worst_pair.max((a - b).abs());
        }
    }
    assert!(
        worst_each < 45.0,
        "a track drifted {worst_each:.1} ms from the wall clock"
    );
    assert!(
        worst_pair < 50.0,
        "the tracks drifted {worst_pair:.1} ms apart"
    );
    assert!(mic.aligner.stats().gaps >= 1, "the stall was not filled");
    assert!(mic.aligner.stats().drift_corrections > 0);
    assert!(system.aligner.stats().drift_corrections > 0);
}

#[test]
fn a_late_first_chunk_is_placed_at_its_wall_clock_position() {
    let mut aligner = Aligner::default();
    let placement = aligner.place(timeline::seconds_to_samples(1.5), 320);
    assert_eq!(placement.pad, 24_000);
    assert_eq!(aligner.written(), 24_320);
}

#[test]
fn a_gap_is_filled_with_silence_immediately() {
    let mut aligner = Aligner::default();
    aligner.place(0, 16_000);
    let placement = aligner.place(timeline::seconds_to_samples(3.0), 16_000);
    assert_eq!(placement.pad, 32_000);
    assert_eq!(aligner.written(), 64_000);
}

#[test]
fn decodes_every_common_sample_format_to_f32() {
    let mut out = Vec::new();
    let i16s: Vec<u8> = [i16::MAX, 0, i16::MIN]
        .iter()
        .flat_map(|v| v.to_ne_bytes())
        .collect();
    assert!(decode_interleaved(&i16s, SampleFormat::I16, &mut out));
    assert!((out[0] - 1.0).abs() < 1e-3 && out[1] == 0.0 && (out[2] + 1.0).abs() < 1e-6);

    out.clear();
    let f32s: Vec<u8> = [0.5f32, -0.25]
        .iter()
        .flat_map(|v| v.to_ne_bytes())
        .collect();
    assert!(decode_interleaved(&f32s, SampleFormat::F32, &mut out));
    assert_eq!(out, vec![0.5, -0.25]);

    out.clear();
    assert!(decode_interleaved(
        &[0, 128, 255],
        SampleFormat::U8,
        &mut out
    ));
    assert!((out[0] + 1.0).abs() < 1e-6 && out[1] == 0.0 && out[2] > 0.99);

    out.clear();
    let i32s: Vec<u8> = [i32::MIN, i32::MAX]
        .iter()
        .flat_map(|v| v.to_ne_bytes())
        .collect();
    assert!(decode_interleaved(&i32s, SampleFormat::I32, &mut out));
    assert!((out[0] + 1.0).abs() < 1e-6 && (out[1] - 1.0).abs() < 1e-6);
}

fn job(source: Source, start_ms: u64, len_ms: u64) -> SegmentJob {
    SegmentJob {
        source,
        start_sample: timeline::ms_to_samples(start_ms),
        samples: vec![0.1; timeline::ms_to_samples(len_ms) as usize],
        speech_ms: len_ms,
    }
}

#[test]
fn the_batcher_builds_clips_of_20_to_30_seconds_and_maps_words_back() {
    let mut batcher = Batcher::default();
    let mut clips = Vec::new();
    let mut start = 0;
    for len in [6_000, 7_000, 5_000, 9_000, 4_000, 8_000, 3_000] {
        if let Some(clip) = batcher.push(job(Source::System, start, len)) {
            clips.push(clip);
        }
        start += len + 2_000;
    }
    clips.extend(batcher.take());
    let durations: Vec<u64> = clips.iter().map(|c| c.duration_ms()).collect();
    assert!(
        durations[0] >= 20_000 && durations[0] <= 40_000,
        "{durations:?}"
    );
    assert!(
        durations
            .iter()
            .all(|d| *d <= cloud::CLIP_MAX_SECONDS * 1000)
    );

    let clip = &clips[0];
    let second = &clip.parts[1];
    let offset_ms = timeline::samples_to_ms(second.clip_offset_samples);
    let words = vec![
        CloudWord {
            text: "hello".into(),
            start_ms: 100.0,
            end_ms: 400.0,
            speaker: None,
        },
        CloudWord {
            text: "again".into(),
            start_ms: offset_ms as f64 + 250.0,
            end_ms: offset_ms as f64 + 600.0,
            speaker: None,
        },
    ];
    let mapped = clip.words_by_part(&words);
    assert_eq!(mapped[0][0].start_ms, 100);
    assert_eq!(mapped[1][0].text, "again");
    assert_eq!(mapped[1][0].start_ms, 8_000 + 250);
    assert_eq!(mapped[1][0].end_ms, 8_000 + 600);
    let wav = cloud::wav_bytes(&clip.samples);
    assert!(wav.len() <= cloud::CLIP_MAX_BYTES);
}

#[test]
fn the_wav_clip_matches_the_server_format() {
    let wav = cloud::wav_bytes(&[0.0, 1.0, -1.0]);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(
        u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize + 8,
        wav.len()
    );
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1);
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1);
    assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
    assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16);
    assert_eq!(&wav[36..40], b"data");
    assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6);
    assert_eq!(i16::from_le_bytes([wav[46], wav[47]]), 32_767);
}

#[test]
fn keywords_are_percent_encoded_and_bounded() {
    let header = cloud::keywords_header(&[
        "Cap Pro".into(),
        "naïve, café".into(),
        "x".repeat(80),
        "  ".into(),
    ])
    .unwrap();
    assert_eq!(header, "Cap%20Pro,na%C3%AFve%2C%20caf%C3%A9");
    let many: Vec<String> = (0..300).map(|i| format!("term{i}")).collect();
    let header = cloud::keywords_header(&many).unwrap();
    assert_eq!(header.split(',').count(), 100);
    assert!(cloud::keywords_header(&[]).is_none());
}

#[test]
fn server_errors_map_to_typed_failures() {
    assert_eq!(
        cloud::classify_status(401, "", None),
        CloudError::NotSignedIn
    );
    assert_eq!(
        cloud::classify_status(402, r#"{"error":"upgrade_required"}"#, None),
        CloudError::UpgradeRequired
    );
    assert_eq!(
        cloud::classify_status(
            429,
            r#"{"error":"rate_limited","retryAfterSeconds":42}"#,
            None
        ),
        CloudError::RateLimited {
            retry_after_secs: 42
        }
    );
    assert_eq!(
        cloud::classify_status(429, "", Some(7)),
        CloudError::RateLimited {
            retry_after_secs: 7
        }
    );
    // Only Cap's switch is "off"; a bare 503 is a busy server to retry.
    assert_eq!(
        cloud::classify_status(503, r#"{"error":"not_configured"}"#, None),
        CloudError::NotConfigured
    );
    assert_eq!(
        cloud::classify_status(503, "", None),
        CloudError::Failed("HTTP 503".into())
    );
    assert_eq!(
        cloud::classify_status(404, "", None),
        CloudError::NotConfigured
    );
    assert!(matches!(
        cloud::classify_status(502, r#"{"error":"transcription_failed"}"#, None),
        CloudError::Failed(reason) if reason == "transcription_failed"
    ));
    assert_eq!(
        NotesError::from(CloudError::RateLimited {
            retry_after_secs: 3
        }),
        NotesError::RateLimited {
            retry_after_secs: 3
        }
    );
}

#[test]
fn the_sse_parser_handles_split_chunks_and_keep_alives() {
    let stream = b": keep-alive\n\nevent: title\ndata: {\"title\":\"Weekly sync\"}\n\nevent: delta\ndata: {\"text\":\"## Summ\"}\n\nevent: delta\r\ndata: {\"text\":\"ary\\n\"}\r\n\r\n: keep-alive\n\nevent: done\ndata: {\"chars\":11}\n\n";
    let mut parser = SseParser::default();
    let mut events = Vec::new();
    for chunk in stream.chunks(7) {
        events.extend(parser.push(chunk));
    }
    events.extend(parser.finish());
    assert_eq!(
        events,
        vec![
            SseEvent::Title("Weekly sync".into()),
            SseEvent::Delta("## Summ".into()),
            SseEvent::Delta("ary\n".into()),
            SseEvent::Done,
        ]
    );
    let mut parser = SseParser::default();
    assert_eq!(
        parser.push(b"event: error\ndata: {\"error\":\"generation_failed\"}\n\n"),
        vec![SseEvent::Error("generation_failed".into())]
    );
}

#[test]
fn generated_titles_and_notes_lose_control_and_override_characters() {
    let mut parser = SseParser::default();
    let events = parser.push(
        "event: title\ndata: {\"title\":\"\\u202etxt.exe\\u202c Q3\\u0007\\u001b[31m review\\nnext\"}\n\n\
         event: delta\ndata: {\"text\":\"- \\u202eexe.txt\\u202c \\u0007ok\\r\\n\\t- \\u05e9\\u05dc\\u05d5\\u05dd \\ud83d\\udc68\\u200d\\ud83d\\udc69\\n\"}\n\n"
            .as_bytes(),
    );
    assert_eq!(
        events,
        vec![
            SseEvent::Title("txt.exe\u{202c} Q3[31m review next".into()),
            SseEvent::Delta(
                "- exe.txt\u{202c} ok\n\t- \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{1F468}\u{200D}\u{1F469}\n"
                    .into()
            ),
        ]
    );
}

fn meeting_meta(title_is_auto: bool) -> cap_meetings::library::DocMeta {
    let now = Utc.with_ymd_and_hms(2026, 11, 12, 9, 30, 0).unwrap();
    let mut meta = cap_meetings::library::DocMeta::new("doc-1".into(), DocKind::Meeting, now);
    meta.title = "Design review".into();
    meta.title_is_auto = title_is_auto;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(now),
        duration_ms: 1_800_000,
        event: Some(EventSnapshot {
            id: "e".into(),
            title: "Design review".into(),
            attendees: vec![
                Attendee {
                    name: Some("Ada".into()),
                    email: Some("ada@example.com".into()),
                    is_self: true,
                },
                Attendee {
                    name: None,
                    email: Some("bob@example.com".into()),
                    is_self: false,
                },
            ],
            ..EventSnapshot::default()
        }),
        participants: vec!["bob@example.com".into()],
        ..MeetingDetails::default()
    });
    meta
}

fn utterance(id: &str, source: Source, start_ms: u64, text: &str) -> Utterance {
    Utterance {
        id: id.into(),
        source,
        start_ms,
        end_ms: start_ms + 1_000,
        text: text.into(),
        is_final: true,
        ..Utterance::default()
    }
}

/// Short echoes are judged only once the meeting's microphone has repeated a
/// full sentence of the call: before that (a headset, say) a short mic line
/// over the same words is the person's; after it, the short pieces already
/// on the microphone go with the sentence.
#[test]
fn short_echoes_wait_until_the_microphone_is_known_to_hear_the_call() {
    let timed = |id: &str, source: Source, start: u64, text: &str| {
        let words: Vec<cap_meetings::transcript::Word> = text
            .split_whitespace()
            .enumerate()
            .map(|(i, w)| cap_meetings::transcript::Word {
                text: w.into(),
                start_ms: start + i as u64 * 300,
                end_ms: start + (i as u64 + 1) * 300,
            })
            .collect();
        Utterance {
            words,
            end_ms: start + text.split_whitespace().count() as u64 * 300,
            ..utterance(id, source, start, text)
        }
    };
    let mut transcript = Transcript::new();
    let mut heard = super::echo_periods::EchoPeriods::default();
    transcript.upsert(timed(
        "s1",
        Source::System,
        10_000,
        "Merci beaucoup a tous.",
    ));
    transcript.upsert(timed("m1", Source::Mic, 10_040, "Merci"));
    assert!(
        super::remove_echoes(&mut transcript, &mut heard)
            .removed
            .is_empty()
    );
    assert!(
        heard.heard_spans().is_empty(),
        "a short line alone is no evidence"
    );
    // Reading back what the other side just said, after they finish.
    transcript.upsert(timed(
        "s3",
        Source::System,
        20_000,
        "four one five two nine",
    ));
    transcript.upsert(timed("m3", Source::Mic, 21_600, "four one five two nine"));
    assert!(
        super::remove_echoes(&mut transcript, &mut heard)
            .removed
            .is_empty()
    );
    assert!(heard.heard_spans().is_empty(), "a read-back is no evidence");
    assert!(transcript.get("m1").is_some() && transcript.get("m3").is_some());
    let call = "the squire was not pleased with the answer he got";
    transcript.upsert(timed("s2", Source::System, 30_000, call));
    transcript.upsert(timed("m2", Source::Mic, 30_060, call));
    let mut saved = super::remove_echoes(&mut transcript, &mut heard).removed;
    saved.sort();
    assert_eq!(saved, vec!["m1".to_string(), "m2".to_string()]);
    assert_eq!(heard.heard_spans(), vec![(0, u64::MAX)]);
}

fn timed_line(id: &str, source: Source, start: u64, text: &str) -> Utterance {
    let words: Vec<cap_meetings::transcript::Word> = text
        .split_whitespace()
        .enumerate()
        .map(|(i, w)| cap_meetings::transcript::Word {
            text: w.into(),
            start_ms: start + i as u64 * 300,
            end_ms: start + (i as u64 + 1) * 300,
        })
        .collect();
    Utterance {
        words,
        end_ms: start + text.split_whitespace().count() as u64 * 300,
        ..utterance(id, source, start, text)
    }
}

/// On the speakers the call comes back on the microphone, so a short echo
/// of it goes. After a move to a headset nothing comes back: a quick "Yes."
/// over the other side's "Yes" is the person's and stays, and stays even
/// when the meeting goes back to the speakers and they are heard again.
#[test]
fn short_lines_on_a_headset_are_kept_after_the_speakers_were_heard() {
    let mut transcript = Transcript::new();
    let mut echo = super::echo_periods::EchoPeriods::default();
    let call = "the squire was not pleased with the answer he got";
    // Speakers: a sentence and a short piece of the call come back.
    transcript.upsert(timed_line("s1", Source::System, 10_000, call));
    transcript.upsert(timed_line("m1", Source::Mic, 10_060, call));
    transcript.upsert(timed_line("s2", Source::System, 14_000, "Yes indeed."));
    transcript.upsert(timed_line("m2", Source::Mic, 14_040, "Yes"));
    let mut removed = super::remove_echoes(&mut transcript, &mut echo).removed;
    removed.sort();
    assert_eq!(removed, vec!["m1".to_string(), "m2".to_string()]);
    // A headset from 20 s: the person answers "Yes." over the other side.
    echo.devices_changed(20_000);
    transcript.upsert(timed_line("s3", Source::System, 25_000, "Yes, right."));
    transcript.upsert(timed_line("m3", Source::Mic, 25_040, "Yes."));
    assert!(
        super::remove_echoes(&mut transcript, &mut echo)
            .removed
            .is_empty()
    );
    // A short echo from the speakers that finishes after the switch still
    // goes: it began while the speakers played into the microphone.
    transcript.upsert(timed_line("s4", Source::System, 19_000, "Okay then."));
    transcript.upsert(timed_line("m4", Source::Mic, 19_050, "Okay"));
    assert_eq!(
        super::remove_echoes(&mut transcript, &mut echo).removed,
        vec!["m4".to_string()]
    );
    // Back on the speakers from 40 s, heard again: the headset's "Yes."
    // keeps the judgement it had.
    echo.devices_changed(40_000);
    let later = "and so the matter rested for a while after that";
    transcript.upsert(timed_line("s5", Source::System, 45_000, later));
    transcript.upsert(timed_line("m5", Source::Mic, 45_060, later));
    transcript.upsert(timed_line("s6", Source::System, 50_000, "Sure thing."));
    transcript.upsert(timed_line("m6", Source::Mic, 50_040, "Sure"));
    let mut removed = super::remove_echoes(&mut transcript, &mut echo).removed;
    removed.sort();
    assert_eq!(removed, vec!["m5".to_string(), "m6".to_string()]);
    assert!(transcript.get("m3").is_some(), "the headset's Yes stays");
}

#[test]
fn a_live_captions_echo_is_dropped_without_a_saved_delete_for_its_final_line() {
    let call = "the squire was not pleased with the answer he got";
    let mut transcript = Transcript::new();
    transcript.upsert(utterance("s1", Source::System, 10_000, call));
    // The microphone's open segment, still a caption, heard the call through
    // the speakers; its final line (same id) will hold the user's own words.
    transcript.upsert(Utterance {
        is_final: false,
        ..utterance("m1", Source::Mic, 10_100, call)
    });
    transcript.upsert(utterance("s2", Source::System, 30_000, call));
    transcript.upsert(utterance("m2", Source::Mic, 30_100, call));
    let saved = super::remove_echoes(&mut transcript, &mut Default::default()).removed;
    assert_eq!(
        saved,
        vec!["m2".to_string()],
        "only final lines are deleted on disk"
    );
    let ids: Vec<&str> = transcript
        .utterances()
        .iter()
        .map(|u| u.id.as_str())
        .collect();
    assert!(!ids.contains(&"m1") && !ids.contains(&"m2"), "{ids:?}");
}

#[test]
fn the_notes_body_matches_the_server_schema() {
    let mut transcript = Transcript::new();
    transcript.upsert(utterance("m1", Source::Mic, 0, "Shall we start?"));
    transcript.upsert(utterance(
        "s1",
        Source::System,
        1_500,
        "Yes, the mockups are ready.",
    ));
    let templates = built_in_templates();
    let meta = meeting_meta(true);
    let body = generate::notes_body(generate::NotesInput {
        meta: &meta,
        transcript: &transcript,
        user_notes_markdown: "- check the header".into(),
        template: &templates[0],
        vocabulary: &["Cap".into()],
        summary_language: Some("xx"),
        previous_markdown: None,
        instruction: None,
        time_zone: Some("Europe/London".into()),
        self_name: Some("Ada"),
    })
    .unwrap();
    assert!(body.title_requested);
    let b = &body.body;
    assert_eq!(b["title"], "");
    assert_eq!(b["startedAt"], "2026-11-12T09:30:00.000Z");
    assert_eq!(b["timezone"], "Europe/London");
    assert_eq!(b["summaryLanguage"], "auto");
    assert_eq!(b["rawNotesMarkdown"], "- check the header");
    assert_eq!(b["transcriptTruncated"], false);
    assert_eq!(b["meetingId"], generate::meeting_id(&meta.id));
    assert_eq!(b["meetingId"], meta.id);
    assert!(
        b["transcript"]
            .as_str()
            .unwrap()
            .contains("Ada: Shall we start?")
    );
    assert!(b["transcript"].as_str().unwrap().contains("Others: Yes"));
    assert_eq!(b["participants"][0]["name"], "Ada");
    assert_eq!(b["participants"][0]["isSelf"], true);
    assert_eq!(b["participants"][1]["email"], "bob@example.com");
    assert!(b.get("template").is_none());
    assert!(b.get("headingCount").is_none());
    assert!(b.get("previous").is_none());

    let body = generate::notes_body(generate::NotesInput {
        meta: &meeting_meta(false),
        transcript: &transcript,
        user_notes_markdown: String::new(),
        template: &templates[0],
        vocabulary: &[],
        summary_language: Some("de"),
        previous_markdown: Some("## Old".into()),
        instruction: Some("Shorter".into()),
        time_zone: None,
        self_name: None,
    })
    .unwrap();
    assert!(!body.title_requested);
    assert_eq!(body.body["title"], "Design review");
    assert_eq!(body.body["summaryLanguage"], "de");
    assert_eq!(body.body["previous"]["instruction"], "Shorter");
    assert_eq!(body.body["previous"]["markdown"], "## Old");
    assert!(body.body.get("template").is_none());
    assert!(body.body.get("headingCount").is_none());

    let empty = generate::notes_body(generate::NotesInput {
        meta: &meeting_meta(true),
        transcript: &Transcript::new(),
        user_notes_markdown: String::new(),
        template: &templates[0],
        vocabulary: &[],
        summary_language: None,
        previous_markdown: None,
        instruction: None,
        time_zone: None,
        self_name: None,
    });
    assert!(matches!(empty, Err(NotesError::NothingToSummarize)));
}

#[test]
fn topic_headings_preserve_chosen_sections_and_shared_interview_guidance() {
    let templates = built_in_templates();
    let mut custom = templates[0].clone();
    custom.built_in = false;
    custom.sections.truncate(1);
    custom.sections[0].heading = "Risiken".into();
    let body = |template: &cap_meetings::templates::Template, text: &str| {
        let mut transcript = Transcript::new();
        transcript.upsert(utterance("m1", Source::Mic, 0, text));
        generate::notes_body(generate::NotesInput {
            meta: &meeting_meta(false),
            transcript: &transcript,
            user_notes_markdown: String::new(),
            template,
            vocabulary: &[],
            summary_language: Some("de"),
            previous_markdown: None,
            instruction: None,
            time_zone: None,
            self_name: Some("Ada"),
        })
        .unwrap()
        .body
    };
    for template in [&templates[1], &custom] {
        let fixed = body(template, "The design has one risk.");
        assert_eq!(
            fixed["template"]["sections"],
            serde_json::json!(template.sections)
        );
        assert_eq!(fixed["summaryLanguage"], "de");
        assert!((3..=10).contains(&fixed["headingCount"].as_u64().unwrap()));
    }
    let shared = body(
        &templates[0],
        "How do you train? I run. What do you eat? I eat oats.",
    );
    assert!(
        shared["transcript"]
            .as_str()
            .unwrap()
            .starts_with("Microphone:")
    );
    assert_eq!(
        shared["template"]["sections"],
        serde_json::json!(templates[0].sections)
    );
}

#[test]
fn the_ask_body_keeps_the_latest_history() {
    let mut transcript = Transcript::new();
    transcript.upsert(utterance("m1", Source::Mic, 0, "Budget is fine."));
    let history: Vec<generate::AskTurn> = (0..30)
        .map(|i| generate::AskTurn {
            role: if i % 2 == 0 {
                generate::AskRole::User
            } else {
                generate::AskRole::Assistant
            },
            content: format!("turn {i}"),
            left_out: String::new(),
        })
        .collect();
    let body = generate::ask_body(
        "20261113T101500123Z-abc123",
        "Sync",
        &transcript,
        "",
        "What about budget?",
        &history,
        None,
        &[],
    )
    .unwrap();
    assert!(
        body.get("vocabulary").is_none(),
        "an empty dictionary sends nothing new"
    );
    let with = generate::ask_body(
        "20261113T101500123Z-abc123",
        "Sync",
        &transcript,
        "",
        "What about budget?",
        &[],
        None,
        &["Cap".into()],
    )
    .unwrap();
    assert_eq!(with["vocabulary"], serde_json::json!(["Cap"]));
    assert!(body.get("selfName").is_none(), "no name sends nothing new");
    let named = generate::ask_body(
        "20261113T101500123Z-abc123",
        "Sync",
        &transcript,
        "",
        "Draft a follow-up email",
        &[],
        Some(" Alex "),
        &[],
    )
    .unwrap();
    assert_eq!(named["selfName"], "Alex");
    assert!(
        named["transcript"].as_str().unwrap().starts_with("Alex: "),
        "the name matches the label on the user's lines"
    );
    let kept = body["history"].as_array().unwrap();
    assert_eq!(kept.len(), 20);
    assert_eq!(kept[0]["content"], "turn 10");
    assert_eq!(kept[0]["role"], "user");
    assert_eq!(body["title"], "Sync");
    assert_eq!(body["meetingId"], "20261113T101500123Z-abc123");
}

#[test]
fn meeting_ids_always_fit_the_server_charset() {
    let fits = |id: &str| {
        (1..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let mut entropy = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..500 {
        entropy ^= entropy << 13;
        entropy ^= entropy >> 7;
        entropy ^= entropy << 17;
        let id = cap_meetings::library::new_id(Utc::now(), entropy);
        assert!(fits(&id), "{id}");
        assert_eq!(generate::meeting_id(&id), id);
    }
    let long = "a".repeat(80);
    for odd in [long.as_str(), "", "notes.v2", "café"] {
        let mapped = generate::meeting_id(odd);
        assert!(fits(&mapped), "{odd} -> {mapped}");
        assert_eq!(mapped, generate::meeting_id(odd));
    }
    assert_ne!(
        generate::meeting_id(&long),
        generate::meeting_id(&"b".repeat(80))
    );
}

#[test]
fn feed_urls_are_normalised() {
    assert_eq!(
        normalize_feed_url("webcal://calendar.example.com/a.ics").unwrap(),
        "https://calendar.example.com/a.ics"
    );
    assert_eq!(
        normalize_feed_url(" WEBCALS://Example.com/x ").unwrap(),
        "https://example.com/x"
    );
    assert!(normalize_feed_url("http://example.com/feed").is_ok());
    assert!(normalize_feed_url("ftp://example.com/feed").is_err());
    assert!(normalize_feed_url("not a url").is_err());
    assert!(normalize_feed_url("file:///etc/passwd").is_err());
}

#[test]
fn an_ics_feed_becomes_planner_events() {
    let start = Utc::now() + chrono::Duration::hours(2);
    let ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Work\r\nBEGIN:VEVENT\r\nUID:abc@example.com\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Planning\r\nLOCATION:https://meet.google.com/abc-defg-hij\r\nATTENDEE;CN=Bob:mailto:bob@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        start.format("%Y%m%dT%H%M%SZ"),
        (start + chrono::Duration::minutes(30)).format("%Y%m%dT%H%M%SZ"),
    );
    let (events, name) = calendar::parse("ics-1", ics.as_bytes()).unwrap();
    assert_eq!(name.as_deref(), Some("Work"));
    assert_eq!(events.len(), 1);
    let info = calendar::event_info(&events[0]);
    assert_eq!(info.id, "ics-1|abc@example.com");
    assert_eq!(info.title, "Planning");
    assert!(info.has_link);
    assert_eq!(info.attendee_count, 1);
    assert_eq!(calendar::participants(&events[0]), vec!["Bob".to_string()]);
    assert!(calendar::parse("ics-1", b"<html>nope</html>").is_err());
}

#[test]
fn utterances_take_their_times_from_the_segment_and_words() {
    let words = vec![
        Word {
            text: "hello".into(),
            start_ms: 10_200,
            end_ms: 10_500,
        },
        Word {
            text: "there".into(),
            start_ms: 10_600,
            end_ms: 11_000,
        },
    ];
    let u = engine::utterance(Source::Mic, timeline::ms_to_samples(10_000), words, true).unwrap();
    assert_eq!(u.id, utterance_id(Source::Mic, 160_000));
    assert_eq!((u.start_ms, u.end_ms), (10_200, 11_000));
    assert_eq!(u.text, "hello there");
    assert!(engine::utterance(Source::System, 0, Vec::new(), true).is_none());
}

#[test]
fn an_unfinished_meeting_is_recovered_with_its_duration() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let started = Utc::now() - chrono::Duration::minutes(10);
    let mut meta = library.create(DocKind::Meeting, started, 7).unwrap();
    meta.meeting = Some(MeetingDetails {
        started_at: Some(started),
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();
    let path = library.transcript_path(&meta.id).unwrap();
    append_jsonl(
        &path,
        &[
            LogLine::Upsert {
                utterance: utterance("m1", Source::Mic, 1_000, "first"),
            },
            LogLine::Upsert {
                utterance: utterance("s1", Source::System, 64_000, "second"),
            },
        ],
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"{\"op\":\"upsert\",\"utter"))
        .unwrap();

    let recovered = persist::recover_unfinished(&library, &persist::OpenedHere::default());
    assert_eq!(recovered, vec![meta.id.clone()]);
    let meta = library.load(&meta.id).unwrap();
    let meeting = meta.meeting.unwrap();
    assert_eq!(meeting.duration_ms, 65_000);
    assert_eq!(
        meeting.ended_at.unwrap(),
        started + chrono::Duration::milliseconds(65_000)
    );
    assert_eq!(
        meeting.transcript_chars,
        "first".len() as u64 + "second".len() as u64
    );
    assert!(persist::recover_unfinished(&library, &persist::OpenedHere::default()).is_empty());
}

#[test]
fn recovery_leaves_a_meeting_opened_in_this_run_alone() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let started = Utc::now() - chrono::Duration::minutes(10);
    let unfinished = |seed| {
        let mut meta = library.create(DocKind::Meeting, started, seed).unwrap();
        meta.meeting = Some(MeetingDetails {
            started_at: Some(started),
            ..MeetingDetails::default()
        });
        library.save(&meta).unwrap();
        meta.id
    };
    let crashed = unfinished(7);
    let live = unfinished(8);
    let opened = persist::OpenedHere::default();
    opened.mark(&live);

    assert_eq!(persist::recover_unfinished(&library, &opened), vec![crashed]);
    let meeting = library.load(&live).unwrap().meeting.unwrap();
    assert!(meeting.ended_at.is_none());
    assert!(meeting.stop_reason.is_none());
    assert!(!meeting.extra.contains_key(persist::REPAIR_KEY));
}

#[test]
fn a_running_process_is_alive_and_a_finished_one_is_not() {
    assert!(persist::process_alive(std::process::id()));
    #[cfg(unix)]
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    #[cfg(windows)]
    let mut child = std::process::Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(persist::process_alive(pid), "a second running process");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!persist::process_alive(pid), "the process ended");
}

#[test]
fn edits_to_a_finished_meeting_land_in_the_order_they_were_made() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let said = |text| LogLine::Upsert {
        utterance: utterance("m1", Source::Mic, 1_000, text),
    };
    append_jsonl(&path, &[said("first")]).unwrap();

    crate::meetings_ui::documents::hold_writer();
    persist::append_edits(path.clone(), vec![said("edited once")]);
    persist::append_edits(path.clone(), vec![said("edited twice")]);
    crate::meetings_ui::documents::release_writer();

    let (transcript, _) = Transcript::load_jsonl(&path).unwrap();
    assert_eq!(transcript.utterances()[0].text, "edited twice");
}

fn tone(seconds: f64) -> Vec<f32> {
    (0..(seconds * f64::from(RATE)) as usize)
        .map(|n| (0.3 * (n as f64 * 440.0 * std::f64::consts::TAU / f64::from(RATE)).sin()) as f32)
        .collect()
}

#[cfg(unix)]
#[test]
fn meeting_audio_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio/you.ogg");
    let mut writer = OpusOggWriter::create(&path).unwrap();
    writer.write(&tone(0.5)).unwrap();
    writer.finish().unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
}

#[test]
fn the_opus_file_has_the_right_duration_and_survives_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let finished = dir.path().join("audio/you.ogg");
    let mut writer = OpusOggWriter::create(&finished).unwrap();
    for chunk in tone(3.0).chunks(777) {
        writer.write(chunk).unwrap();
    }
    writer.write_silence(16_000).unwrap();
    writer.finish().unwrap();
    let duration = probe_duration_ms(&finished).unwrap();
    assert!((3_900..=4_100).contains(&duration), "{duration}");
    let size = std::fs::metadata(&finished).unwrap().len();
    assert!(
        size < 20_000,
        "4 s of speech-rate Opus should stay small: {size}"
    );

    let crashed = dir.path().join("audio/others.ogg");
    let mut writer = OpusOggWriter::create(&crashed).unwrap();
    for chunk in tone(6.0).chunks(320) {
        writer.write(chunk).unwrap();
    }
    std::mem::forget(writer);
    let duration = probe_duration_ms(&crashed).unwrap_or(0);
    assert!(duration >= 3_500, "a killed writer kept only {duration} ms");
}

#[test]
fn ask_names_the_user_by_the_label_their_lines_carry() {
    use cap_diarize::{SpeakerId, SpeakerInfo, SpeakerNames, Track};
    let ask = |transcript: &Transcript, self_name: Option<&str>| {
        generate::ask_body(
            "20261113T101500123Z-abc123",
            "Sync",
            transcript,
            "",
            "Draft a follow-up email",
            &[],
            self_name,
            &[],
        )
        .unwrap()
    };
    let voice = |id: &str, source, start_ms, text: &str, speaker| Utterance {
        speaker_id: Some(speaker),
        ..utterance(id, source, start_ms, text)
    };
    let mut transcript = Transcript::new();
    transcript.upsert(voice("m1", Source::Mic, 0, "I'll send the recap.", 1));
    transcript.upsert(voice("s1", Source::System, 1_500, "Thanks.", 2));

    // A name, no rename: the stored name labels their lines.
    let named = ask(&transcript, Some("Ada"));
    assert_eq!(named["selfName"], "Ada");
    assert!(named["transcript"].as_str().unwrap().starts_with("Ada: "));

    // No name: no selfName, and their lines say "You".
    let unnamed = ask(&transcript, None);
    assert!(unnamed.get("selfName").is_none());
    assert!(unnamed["transcript"].as_str().unwrap().starts_with("You: "));

    // "Me" renamed through the microphone track's name.
    let mut track = transcript.clone();
    track.apply(LogLine::SourceLabel {
        source: Source::Mic,
        label: Some("Alexandra".into()),
    });
    let renamed = ask(&track, Some("Ada"));
    assert_eq!(renamed["selfName"], "Alexandra");
    assert!(
        renamed["transcript"]
            .as_str()
            .unwrap()
            .starts_with("Alexandra: ")
    );

    // "Me" renamed as a voice: the rename wins over the stored name, for Ask
    // and for the notes' participant list.
    let info = |id, track, first_ms, is_user| SpeakerInfo {
        id: SpeakerId(id),
        track,
        first_ms,
        speech_ms: 5_000,
        is_user,
    };
    let mut names = SpeakerNames::new(None);
    names.observe(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 1_500, false),
    ]);
    names.rename(SpeakerId(1), "Lexi");
    names.rename(SpeakerId(2), "Sam");
    let mut voiced = transcript.clone();
    voiced.apply(LogLine::SpeakerNames { names });
    // A microphone line the voices never placed is still the user's.
    voiced.upsert(utterance("m2", Source::Mic, 9_000, "I'll book the room."));
    let renamed = ask(&voiced, Some("Ada"));
    assert_eq!(renamed["selfName"], "Lexi");
    let text = renamed["transcript"].as_str().unwrap();
    assert!(
        text.starts_with("Lexi: ")
            && text.contains("Sam: Thanks.")
            && text.contains("Lexi: I'll book the room."),
        "{text}"
    );
    assert!(!text.contains("Ada:") && !text.contains("You:"), "{text}");
    assert_eq!(
        voiced.named_speakers(Some("Ada")),
        vec![("Lexi".to_string(), true), ("Sam".to_string(), false)]
    );
}

#[test]
fn notes_without_a_calendar_list_name_the_voices_the_transcript_heard() {
    use cap_diarize::{SpeakerId, SpeakerInfo, SpeakerNames, Track};
    let voice = |id: &str, source, start_ms, text: &str, speaker| Utterance {
        speaker_id: Some(speaker),
        ..utterance(id, source, start_ms, text)
    };
    let mut transcript = Transcript::new();
    transcript.upsert(voice("m1", Source::Mic, 0, "Shall we start?", 1));
    transcript.upsert(voice(
        "s1",
        Source::System,
        1_500,
        "The mockups are ready.",
        2,
    ));
    transcript.upsert(voice("s2", Source::System, 3_000, "I have a question.", 3));
    let info = |id, track, first_ms, is_user| SpeakerInfo {
        id: SpeakerId(id),
        track,
        first_ms,
        speech_ms: 5_000,
        is_user,
    };
    let mut names = SpeakerNames::new(None);
    names.observe(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 1_500, false),
        info(3, Track::System, 3_000, false),
    ]);
    names.rename(SpeakerId(2), "Dana");
    transcript.apply(LogLine::SpeakerNames { names });
    let mut meta = meeting_meta(false);
    if let Some(meeting) = meta.meeting.as_mut() {
        meeting.event = None;
        meeting.participants.clear();
    }
    let templates = built_in_templates();
    let body = generate::notes_body(generate::NotesInput {
        meta: &meta,
        transcript: &transcript,
        user_notes_markdown: String::new(),
        template: &templates[0],
        vocabulary: &[],
        summary_language: None,
        previous_markdown: None,
        instruction: None,
        time_zone: None,
        self_name: Some("Ada"),
    })
    .unwrap();
    let b = &body.body;
    let text = b["transcript"].as_str().unwrap();
    assert!(text.contains("Ada: Shall we start?"), "{text}");
    assert!(text.contains("Dana: The mockups are ready."), "{text}");
    assert!(
        text.lines()
            .any(|l| l.starts_with("Person ") && l.ends_with("I have a question.")),
        "{text}"
    );
    assert_eq!(b["participants"][0]["name"], "Ada");
    assert_eq!(b["participants"][0]["isSelf"], true);
    assert_eq!(b["participants"][1]["name"], "Dana");
    assert_eq!(b["participants"].as_array().unwrap().len(), 2);

    // A plain list of names still marks the user.
    if let Some(meeting) = meta.meeting.as_mut() {
        meeting.participants = vec!["Dana".into(), "ada".into()];
    }
    let body = generate::notes_body(generate::NotesInput {
        meta: &meta,
        transcript: &transcript,
        user_notes_markdown: String::new(),
        template: &templates[0],
        vocabulary: &[],
        summary_language: None,
        previous_markdown: None,
        instruction: None,
        time_zone: None,
        self_name: Some("Ada"),
    })
    .unwrap();
    let listed = &body.body["participants"];
    assert_eq!(listed[0], serde_json::json!({ "name": "Dana" }));
    assert_eq!(
        listed[1],
        serde_json::json!({ "name": "ada", "isSelf": true })
    );
}

#[test]
fn pending_speech_and_unreadable_notes_are_not_false_starts() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 11).unwrap();
    meta.title_is_auto = true;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(Utc::now()),
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    });
    persist::after_repair(&mut meta, true);
    library.save(&meta).unwrap();
    assert!(!super::false_start(&library, &meta, 0));
    assert_eq!(persist::pending_repairs(&library), vec![meta.id.clone()]);
    persist::after_repair(&mut meta, false);
    assert!(super::false_start(&library, &meta, 0));
    let path = library.transcript_path(&meta.id).unwrap();
    append_jsonl(
        &path,
        &[LogLine::Gap {
            gap: cap_meetings::transcript::Gap {
                id: "gm0".into(),
                source: Source::Mic,
                end_sample: 16_000,
                ..Default::default()
            },
        }],
    )
    .unwrap();
    assert!(!super::false_start(&library, &meta, 0));
    append_jsonl(
        &path,
        &[LogLine::GapClosed {
            ids: vec!["gm0".into()],
        }],
    )
    .unwrap();
    assert!(super::false_start(&library, &meta, 0));
    let notes = library
        .doc_dir(&meta.id)
        .unwrap()
        .join(cap_meetings::library::NOTES_FILE);
    std::fs::write(&notes, "{").unwrap();
    assert!(!super::false_start(&library, &meta, 0));
    std::fs::remove_file(&notes).unwrap();
    std::fs::create_dir(&notes).unwrap();
    assert!(!super::false_start(&library, &meta, 0));
}

#[gpui::test]
fn a_sleep_without_resume_keeps_a_note_waiting_for_its_words(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 12).unwrap();
    meta.meeting = Some(MeetingDetails {
        started_at: Some(Utc::now()),
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    });
    meta.title_is_auto = true;
    persist::after_repair(&mut meta, true);
    library.save(&meta).unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    meetings.update(cx, |m, cx| {
        m.library = Some(library.clone());
        m.sleep_kept = Some(meta.id.clone());
        m.settle_sleep_kept(cx);
    });
    assert!(!library.load(&meta.id).unwrap().is_trashed());
    assert_eq!(persist::pending_repairs(&library), vec![meta.id]);
}

#[test]
fn a_meeting_note_that_heard_nothing_is_a_false_start() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 11).unwrap();
    meta.title = "Meeting at 10:18".into();
    meta.title_is_auto = true;
    library.save(&meta).unwrap();
    assert!(super::false_start(&library, &meta, 0));
    assert!(
        !super::false_start(&library, &meta, 12),
        "it heard something"
    );

    let mut named = meta.clone();
    named.title = "Hiring sync".into();
    named.title_is_auto = false;
    assert!(
        !super::false_start(&library, &named, 0),
        "the person named it"
    );

    let mut scheduled = meta.clone();
    scheduled.title = "Test Meeting".into();
    scheduled.title_is_auto = false;
    scheduled.meeting.get_or_insert_with(Default::default).event =
        Some(cap_meetings::library::EventSnapshot {
            title: "Test Meeting".into(),
            ..Default::default()
        });
    assert!(
        super::false_start(&library, &scheduled, 0),
        "a calendar title is not a name the person gave it"
    );

    let typed = cap_notes::Document::from_markdown("Ask about the launch date");
    library.write_notes(&meta.id, &typed.to_json()).unwrap();
    assert!(
        !super::false_start(&library, &meta, 0),
        "something was typed"
    );

    let blank = cap_notes::Document::from_markdown("");
    library.write_notes(&meta.id, &blank.to_json()).unwrap();
    assert!(super::false_start(&library, &meta, 0));

    let mut summarised = meta.clone();
    summarised.meeting.get_or_insert_with(Default::default).has_enhanced = true;
    assert!(
        !super::false_start(&library, &summarised, 0),
        "it has a summary"
    );

    let trashed = library.trash(&meta.id, Utc::now()).unwrap();
    assert!(
        !super::false_start(&library, &trashed, 0),
        "already in Trash"
    );
}

#[test]
fn always_spell_fixes_matching_words_and_leaves_the_rest() {
    use cap_meetings::dictionary::{Corrector, Entry};
    use cap_meetings::transcript::{Utterance, Word};
    let corrector = Corrector::new(&[Entry::new("Cap").with_sounds_like(&["Kap"])]);
    let word = |text: &str, at: u64| Word {
        text: text.into(),
        start_ms: at,
        end_ms: at + 100,
    };
    let line = Utterance {
        id: "u1".into(),
        text: "Kap is my cap.".into(),
        is_final: true,
        words: vec![
            word("Kap", 0),
            word("is", 100),
            word("my", 200),
            word("cap.", 300),
        ],
        ..Utterance::default()
    };
    let fixed = super::respell(&corrector, &line).unwrap();
    assert_eq!(fixed.text, "Cap is my cap.");
    assert_eq!(fixed.words[0], word("Cap", 0));
    assert_eq!(fixed.words[3], word("cap.", 300));
    let other = Utterance {
        text: "Nothing to fix".into(),
        ..line.clone()
    };
    assert!(super::respell(&corrector, &other).is_none());
}

#[test]
fn an_old_voice_profile_is_dropped_once_and_the_voice_is_learnt_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("voice-profile.json");
    speakers::TEST_PROFILE_PATH.with(|p| *p.borrow_mut() = Some(path.clone()));
    // A synthetic profile in the format the first version wrote.
    let mut old = cap_diarize::VoiceProfile::new("model#2", &[1.0, 0.0], 37_000);
    old.version = 1;
    old.save(&path).unwrap();
    assert!(speakers::load_profile().is_none());
    assert!(
        !path.exists(),
        "the old file is gone, so the next meeting does not warn again"
    );
    assert!(speakers::load_profile().is_none());
    let learnt = cap_diarize::VoiceProfile::new("model#2", &[0.0, 1.0], 31_000);
    let saved = speakers::save_enrolment(&learnt).unwrap();
    assert_eq!(saved.meetings, 1);
    assert_eq!(speakers::load_profile(), Some(saved));
    speakers::TEST_PROFILE_PATH.with(|p| *p.borrow_mut() = None);
}

#[test]
fn a_late_merge_renames_only_the_merged_voices_label_in_the_summary() {
    use cap_diarize::{SpeakerId, SpeakerInfo, SpeakerNames, Track};
    let voice = |id: &str, source, start_ms, text: &str, speaker| Utterance {
        speaker_id: Some(speaker),
        ..utterance(id, source, start_ms, text)
    };
    let info = |id, track, first_ms, is_user| SpeakerInfo {
        id: SpeakerId(id),
        track,
        first_ms,
        speech_ms: 5_000,
        is_user,
    };
    let mut before = Transcript::new();
    before.upsert(voice("m1", Source::Mic, 0, "Shall we start?", 1));
    before.upsert(voice("s1", Source::System, 1_000, "The deck is ready.", 2));
    before.upsert(voice("s2", Source::System, 2_000, "I will send it.", 4));
    before.upsert(voice("s3", Source::System, 3_000, "Any questions?", 5));
    let mut names = SpeakerNames::new(None);
    names.observe(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 1_000, false),
        info(4, Track::System, 2_000, false),
        info(5, Track::System, 3_000, false),
    ]);
    before.apply(LogLine::SpeakerNames { names: names.clone() });
    // after Stop: voice 4 was a fragment of voice 2; voice 5 is untouched
    let mut after = before.clone();
    after.assign_speakers(&[("s2".to_string(), 2)]);
    let pass = cap_diarize::FinalPass {
        speakers: vec![
            info(1, Track::Mic, 0, true),
            info(2, Track::System, 1_000, false),
            info(5, Track::System, 3_000, false),
        ],
        merged: vec![(SpeakerId(4), SpeakerId(2)), (SpeakerId(9), SpeakerId(1))],
        user: Some(SpeakerId(1)),
        ..cap_diarize::FinalPass::default()
    };
    names.apply_late(&pass);
    after.set_names(names);
    let renames = super::late_summary_renames(&before, &after, &pass.merged, Some("Ada"));
    // Person 2 (voice 4) now goes by Person 1 (voice 2); Person 3 keeps its number; voice 9 was never here
    assert_eq!(renames, vec![("Person 2".to_string(), "Person 1".to_string())]);

    // a merged voice that still holds a line (the user moved it back) keeps its label
    let mut kept = before.clone();
    kept.set_names(after.names().cloned().unwrap());
    assert!(super::late_summary_renames(&before, &kept, &pass.merged, Some("Ada")).is_empty());

    let mut summary = cap_notes::Document::from_markdown(
        "- Person 2 will send the deck.\n- Speaker 2 agreed with Person 3.\n- Person 20 asked about dates.",
    );
    for block in &mut summary.blocks {
        block.origin = cap_notes::Origin::Generated;
    }
    let renamed = super::rename_in_saved_summary(&summary.to_json(), &renames).expect("the summary names Person 2");
    let renamed = cap_notes::Document::from_json(&renamed).unwrap();
    let text = renamed.to_markdown();
    assert!(text.contains("Person 1 will send the deck."), "{text}");
    assert!(text.contains("Person 1 agreed with Person 3."), "{text}");
    assert!(text.contains("Person 20 asked about dates."), "{text}");
    assert!(renamed.blocks.iter().all(|b| b.origin == cap_notes::Origin::Generated), "only text changes");
    // nothing to follow: the saved summary is left as it is
    assert!(super::rename_in_saved_summary(&summary.to_json(), &[("Person 7".into(), "Person 1".into())]).is_none());
}

pub(crate) fn active_meeting() -> super::ActiveMeeting {
    super::ActiveMeeting {
        doc_id: "doc".into(),
        title: String::new(),
        started_at: Utc::now(),
        started: std::time::Instant::now(),
        state: super::ActiveState::Recording,
        mic: super::SourceState::default(),
        system: super::SourceState::default(),
        engine: super::EngineStatus::default(),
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

/// 1 s of silence, half a second of tone, then silence again.
fn marked_track() -> Vec<f32> {
    let mut samples = vec![0.0; 16_000];
    samples.extend(tone(0.5));
    samples.extend(std::iter::repeat_n(0.0, 8_000));
    samples
}

fn onset(samples: &[f32]) -> Option<usize> {
    samples.iter().position(|x| x.abs() > 0.05)
}

#[test]
fn saved_audio_reads_back_on_the_meeting_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio/you.ogg");
    let mut writer = OpusOggWriter::create(&path).unwrap();
    for chunk in marked_track().chunks(480) {
        writer.write(chunk).unwrap();
    }
    writer.finish().unwrap();
    let mut reader = super::audio_file::TrackReader::open(&path).unwrap();
    let all = reader.read(0, 32_000).unwrap();
    assert!(all.len() >= 31_900, "{}", all.len());
    let at = onset(&all).unwrap() as i64;
    assert!((at - 16_000).abs() <= 80, "the tone starts at sample {at}, not 16000 (±5 ms)");
    // A later read, then an earlier one (the file opens again), agree.
    let later = reader.read(20_000, 1_000).unwrap();
    assert_eq!(later.len(), 1_000);
    let again = reader.read(15_000, 2_000).unwrap();
    let at_again = onset(&again).unwrap() as i64 + 15_000;
    assert_eq!(at_again, at);
    // Past the end reads short.
    assert!(reader.read(31_000, 5_000).unwrap().len() < 5_000);
}

#[test]
fn a_crashed_file_reads_back_up_to_its_last_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio/others.ogg");
    let mut writer = OpusOggWriter::create(&path).unwrap();
    for chunk in tone(6.0).chunks(320) {
        writer.write(chunk).unwrap();
    }
    std::mem::forget(writer);
    let mut reader = super::audio_file::TrackReader::open(&path).unwrap();
    let samples = reader.read(0, 16_000 * 6).unwrap();
    assert!(samples.len() >= 16_000 * 3, "only {} samples survived", samples.len());
}

#[test]
fn a_stopped_note_interrupted_before_drain_recovers_its_audio_once() {
    for keep in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(dir.path().join("documents")).unwrap();
        let mut meta = library.create(DocKind::Meeting, Utc::now(), 19).unwrap();
        let mut meeting = MeetingDetails {
            started_at: Some(Utc::now() - chrono::Duration::seconds(4)),
            ended_at: Some(Utc::now()),
            stop_reason: Some(cap_meetings::session::StopReason::User),
            ..MeetingDetails::default()
        };
        let root = dir.path().join("scratch");
        let (key, file, path) = if keep {
            meeting
                .extra
                .insert(persist::KEPT_FROM_KEY.into(), 0.into());
            (
                persist::AUDIO_PARTS_KEY,
                "audio/you.ogg",
                library.audio_dir(&meta.id).unwrap().join("you.ogg"),
            )
        } else {
            meeting
                .extra
                .insert(persist::SCRATCH_KEY.into(), true.into());
            (
                persist::SCRATCH_PARTS_KEY,
                "you.ogg",
                persist::scratch_dir_in(&root, &meta.id).join("you.ogg"),
            )
        };
        meeting.extra.insert(
            key.into(),
            serde_json::json!([{"file":file,"source":"mic","offsetMs":0}]),
        );
        meta.meeting = Some(meeting);
        persist::mark_finishing(&mut meta);
        library.save(&meta).unwrap();
        let mut writer = OpusOggWriter::create(&path).unwrap();
        for chunk in tone(4.0).chunks(320) {
            writer.write(chunk).unwrap();
        }
        writer.finish().unwrap();
        drop(writer);
        let opened = persist::OpenedHere::default();
        for _ in 0..2 {
            persist::recover_unfinished_in(&library, &opened, &root);
            let (settled, pending) =
                persist::settle_and_sweep_at_launch(&library, &root, keep, &opened);
            assert!(settled.is_empty());
            assert_eq!(pending, vec![meta.id.clone()]);
            assert!(path.is_file());
            let (transcript, _) =
                Transcript::load_jsonl(&library.transcript_path(&meta.id).unwrap()).unwrap();
            assert_eq!(transcript.gaps().len(), 1);
            let saved = library.load(&meta.id).unwrap();
            assert!(!persist::flag(&saved, persist::RECOVERED_KEY));
            assert_eq!(
                saved.meeting.as_ref().unwrap().ended_at,
                meta.meeting.as_ref().unwrap().ended_at
            );
            assert_eq!(
                saved.meeting.unwrap().stop_reason,
                Some(cap_meetings::session::StopReason::User)
            );
        }
        let mut saved = library.load(&meta.id).unwrap();
        assert_eq!(
            persist::after_drain(&mut saved, &[], true, None),
            (true, false)
        );
        library.save(&saved).unwrap();
        assert!(persist::pending_repairs(&library).is_empty());
        assert!(persist::settle_finished(&library, &root, keep, &opened).is_empty());
        assert!(path.is_file());
        assert_eq!(
            persist::after_drain(&mut saved, &[], false, None),
            (false, false)
        );
        library.save(&saved).unwrap();
        assert!(persist::recover_unfinished_in(&library, &opened, &root).is_empty());
        assert_eq!(
            persist::settle_finished(&library, &root, keep, &opened),
            vec![meta.id]
        );
        assert_eq!(path.is_file(), keep);
    }
}

#[test]
fn recovery_finds_short_speech_before_a_later_gap_and_only_adds_it_once() {
    use cap_meetings::transcript::Gap;
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 24).unwrap();
    let mut details = MeetingDetails {
        started_at: Some(Utc::now()),
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    };
    details.extra.insert(
        persist::AUDIO_PARTS_KEY.into(),
        serde_json::json!([{"file":"audio/you.ogg","source":"mic","offsetMs":0}]),
    );
    meta.meeting = Some(details);
    persist::mark_finishing(&mut meta);
    let audio = library.audio_dir(&meta.id).unwrap().join("you.ogg");
    let mut writer = OpusOggWriter::create(&audio).unwrap();
    for chunk in tone(4.0).chunks(320) {
        writer.write(chunk).unwrap();
    }
    writer.finish().unwrap();
    drop(writer);
    let path = library.transcript_path(&meta.id).unwrap();
    let gap = |start, end| LogLine::Gap {
        gap: Gap {
            id: Gap::id_for(Source::Mic, start),
            source: Source::Mic,
            start_sample: start,
            end_sample: end,
            segments: vec![(start, end - start)],
            ..Gap::default()
        },
    };
    append_jsonl(&path, &[gap(32_000, 64_000), gap(8_000, 24_000)]).unwrap();
    for _ in 0..2 {
        library.save(&meta).unwrap();
        persist::recover_unfinished(&library, &persist::OpenedHere::default());
        let (transcript, report) = Transcript::load_jsonl(&path).unwrap();
        let mut spans: Vec<_> = transcript
            .gaps()
            .iter()
            .map(|g| (g.start_sample, g.end_sample))
            .collect();
        spans.sort_unstable();
        assert_eq!(
            spans,
            [
                (0, 8_000),
                (8_000, 24_000),
                (24_000, 32_000),
                (32_000, 64_000)
            ]
        );
        assert_eq!(report.lines, 4);
    }
}

#[test]
fn an_unreadable_scratch_track_waits_for_another_scan_without_claiming_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 25).unwrap();
    let mut details = MeetingDetails {
        started_at: Some(Utc::now()),
        ended_at: Some(Utc::now()),
        stop_reason: Some(cap_meetings::session::StopReason::Quit),
        ..MeetingDetails::default()
    };
    details.extra.insert(
        persist::SCRATCH_PARTS_KEY.into(),
        serde_json::json!([{"file":"you.ogg","source":"mic","offsetMs":0}]),
    );
    meta.meeting = Some(details);
    persist::set_flag(&mut meta, persist::SCRATCH_KEY, true);
    persist::mark_finishing(&mut meta);
    library.save(&meta).unwrap();
    let root = dir.path().join("scratch");
    let folder = persist::scratch_dir_in(&root, &meta.id);
    std::fs::create_dir_all(&folder).unwrap();
    let audio = folder.join("you.ogg");
    std::fs::write(&audio, b"incomplete").unwrap();
    let opened = persist::OpenedHere::default();
    let mut interrupted = meta.clone();
    interrupted.meeting.as_mut().unwrap().ended_at = None;
    persist::set_flag(&mut interrupted, persist::FINISH_KEY, false);
    persist::set_flag(&mut interrupted, persist::REPAIR_KEY, false);
    library.save(&interrupted).unwrap();
    persist::recover_unfinished_in(&library, &opened, &root);
    let interrupted = library.load(&meta.id).unwrap();
    assert!(persist::flag(&interrupted, persist::FINISH_KEY));
    assert!(persist::scan_pending(&interrupted));
    library.save(&meta).unwrap();
    persist::recover_unfinished_in(&library, &opened, &root);
    let (settled, pending) = persist::settle_and_sweep_at_launch(&library, &root, false, &opened);
    assert!(settled.is_empty() && pending.is_empty());
    assert_eq!(std::fs::read(&audio).unwrap(), b"incomplete");
    let saved = library.load(&meta.id).unwrap();
    assert!(persist::flag(&saved, persist::FINISH_KEY));
    assert!(!persist::flag(&saved, persist::RECOVERED_KEY));
    std::fs::remove_file(&audio).unwrap();
    let mut writer = OpusOggWriter::create(&audio).unwrap();
    for chunk in tone(1.0).chunks(320) {
        writer.write(chunk).unwrap();
    }
    writer.finish().unwrap();
    drop(writer);
    persist::recover_unfinished_in(&library, &opened, &root);
    assert_eq!(persist::pending_repairs(&library), vec![meta.id.clone()]);
    let saved = library.load(&meta.id).unwrap();
    assert!(!persist::flag(&saved, persist::RECOVERED_KEY));
}

#[test]
fn recovery_releases_readable_tracks_while_another_track_waits() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 26).unwrap();
    let mut meeting = MeetingDetails {
        started_at: Some(Utc::now()),
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    };
    meeting.extra.insert(
        persist::SCRATCH_PARTS_KEY.into(),
        serde_json::json!([
            {"file":"you.ogg","source":"mic","offsetMs":0},
            {"file":"others.ogg","source":"system","offsetMs":0}
        ]),
    );
    meta.meeting = Some(meeting);
    persist::set_flag(&mut meta, persist::SCRATCH_KEY, true);
    persist::mark_finishing(&mut meta);
    library.save(&meta).unwrap();
    let root = dir.path().join("scratch");
    let folder = persist::scratch_dir_in(&root, &meta.id);
    std::fs::create_dir_all(&folder).unwrap();
    let write = |name: &str| {
        let mut writer = OpusOggWriter::create(&folder.join(name)).unwrap();
        writer.write(&tone(1.0)).unwrap();
        writer.finish().unwrap();
    };
    std::fs::write(folder.join("you.ogg"), b"incomplete").unwrap();
    write("others.ogg");
    let opened = persist::OpenedHere::default();
    let path = library.transcript_path(&meta.id).unwrap();
    let scan = || {
        persist::recover_unfinished_in(&library, &opened, &root);
        Transcript::load_jsonl(&path).unwrap().0
    };
    let first = scan();
    assert_eq!(first.gaps().len(), 1);
    assert_eq!(first.gaps()[0].source, Source::System);
    assert_eq!(persist::pending_repairs(&library), vec![meta.id.clone()]);
    let partially_scanned = library.load(&meta.id).unwrap();
    let mut waiting = first.gaps()[0].clone();
    waiting.source = Source::Mic;
    waiting.id = cap_meetings::transcript::Gap::id_for(Source::Mic, waiting.start_sample);
    assert_eq!(
        persist::excluded_from_repair(
            &partially_scanned,
            &[first.gaps()[0].clone(), waiting.clone()],
            &persist::audio_parts_with(&library, &partially_scanned, &root)
        ),
        vec![waiting]
    );
    let mut last_try = library.load(&meta.id).unwrap();
    for _ in 1..persist::REPAIR_TRIES_MAX {
        assert_eq!(
            persist::after_drain(
                &mut last_try,
                &[(first.gaps()[0].id.clone(), true)],
                false,
                None
            ),
            (true, false)
        );
    }
    assert_eq!(
        persist::after_drain(
            &mut last_try,
            &[(first.gaps()[0].id.clone(), true)],
            false,
            None
        ),
        (true, false)
    );
    assert!(persist::scan_pending(&last_try));
    assert!(persist::pending_gaps(&last_try, first.gaps()).is_empty());
    assert!(persist::only_exhausted_gaps(
        &last_try,
        first.gaps(),
        &persist::audio_parts_with(&library, &last_try, &root)
    ));
    assert!(persist::flag(&last_try, persist::FINISH_KEY));
    let prior = library.load(&meta.id).unwrap();
    library.save(&last_try).unwrap();
    assert!(persist::settle_finished(&library, &root, false, &opened).is_empty());
    assert_eq!(scan().gaps().len(), 1);
    assert!(persist::pending_repairs(&library).is_empty());
    std::fs::remove_file(folder.join("you.ogg")).unwrap();
    write("you.ogg");
    let ready = scan();
    assert_eq!(ready.gaps().len(), 2);
    let mut resumed = library.load(&meta.id).unwrap();
    assert!(!persist::scan_pending(&resumed));
    assert!(persist::flag(&resumed, persist::REPAIR_KEY));
    let resumed_meeting = resumed.meeting.as_mut().unwrap();
    resumed_meeting.ended_at = None;
    resumed_meeting
        .extra
        .get_mut(persist::SCRATCH_PARTS_KEY)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"file":"others.2.ogg","source":"system","offsetMs":2000}));
    write("others.2.ogg");
    library.save(&resumed).unwrap();
    let extended = scan();
    assert_eq!(extended.gaps().len(), 3);
    let mut resumed = library.load(&meta.id).unwrap();
    assert!(
        persist::audio_parts(&library, &resumed)
            .iter()
            .any(|p| p.source == Source::System && p.offset_samples == 32_000)
    );
    let eligible = persist::pending_gaps(&resumed, extended.gaps());
    assert_eq!(eligible.len(), 2);
    assert!(!eligible.iter().any(|g| g.id == first.gaps()[0].id));
    let restored_mic = extended
        .gaps()
        .iter()
        .find(|g| g.source == Source::Mic)
        .unwrap();
    let new_system = extended
        .gaps()
        .iter()
        .find(|g| g.start_sample == 32_000)
        .unwrap();
    append_jsonl(
        &path,
        &[LogLine::GapClosed {
            ids: vec![restored_mic.id.clone()],
        }],
    )
    .unwrap();
    assert_eq!(
        persist::after_drain(
            &mut resumed,
            &[(new_system.id.clone(), false)],
            false,
            Some(engine::RepairWait::Unavailable)
        ),
        (true, false)
    );
    library.save(&resumed).unwrap();
    assert!(persist::settle_finished(&library, &root, false, &opened).is_empty());
    assert!(folder.join("others.2.ogg").is_file());
    append_jsonl(
        &path,
        &[LogLine::GapClosed {
            ids: vec![new_system.id.clone()],
        }],
    )
    .unwrap();
    let mut settled = library.load(&meta.id).unwrap();
    let closed = Transcript::load_jsonl(&path).unwrap().0;
    assert!(persist::pending_gaps(&settled, closed.gaps()).is_empty());
    assert_eq!(
        persist::after_drain(&mut settled, &[], false, None),
        (false, false)
    );
    library.save(&settled).unwrap();
    persist::settle_finished(&library, &root, false, &opened);
    assert!(!folder.join("others.2.ogg").exists());
    std::fs::create_dir_all(&folder).unwrap();
    write("others.ogg");
    std::fs::write(folder.join("you.ogg"), b"incomplete").unwrap();
    library.save(&prior).unwrap();
    append_jsonl(
        &path,
        &[LogLine::GapClosed {
            ids: vec![first.gaps()[0].id.clone()],
        }],
    )
    .unwrap();
    let mut saved = library.load(&meta.id).unwrap();
    assert_eq!(
        persist::after_drain(&mut saved, &[], false, None),
        (true, false)
    );
    library.save(&saved).unwrap();
    assert!(persist::settle_finished(&library, &root, false, &opened).is_empty());
    assert!(scan().gaps().is_empty());
    assert!(persist::pending_repairs(&library).is_empty());
    std::fs::remove_file(folder.join("you.ogg")).unwrap();
    write("you.ogg");
    let repaired = scan();
    assert_eq!(repaired.gaps().len(), 1);
    assert_eq!(repaired.gaps()[0].source, Source::Mic);
    assert_eq!(persist::pending_repairs(&library), vec![meta.id.clone()]);
    let mut saved = library.load(&meta.id).unwrap();
    assert_eq!(
        persist::after_drain(&mut saved, &[], false, None),
        (false, false)
    );
}

#[test]
fn recovery_keeps_a_short_reply_before_a_later_file_with_final_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut parts = Vec::new();
    for (name, offset_ms, seconds) in [("you.ogg", 0, 0.4), ("you.r1.ogg", 10_000, 1.0)] {
        let path = dir.path().join(name);
        let mut writer = OpusOggWriter::create(&path).unwrap();
        writer.write(&tone(seconds)).unwrap();
        writer.finish().unwrap();
        parts.push(engine::AudioPart {
            source: Source::Mic,
            path,
            offset_samples: timeline::ms_to_samples(offset_ms),
        });
    }
    let mut transcript = Transcript::new();
    transcript.upsert(utterance("m1", Source::Mic, 10_000, "After the jump"));
    let (gaps, unreadable, _) = persist::tail_gaps(&parts, &transcript);
    assert!(unreadable.is_empty());
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].start_sample, 0);
    assert!((6_400..=6_720).contains(&gaps[0].end_sample));
    transcript.apply(LogLine::Gap {
        gap: gaps.into_iter().next().unwrap(),
    });
    assert!(persist::tail_gaps(&parts, &transcript).0.is_empty());
}

fn interrupted_take(library: &Library, root: &std::path::Path, keep: bool) -> DocMeta {
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 27).unwrap();
    let mut details = MeetingDetails {
        started_at: Some(Utc::now()),
        ..MeetingDetails::default()
    };
    let (key, file, folder) = if keep {
        (
            persist::AUDIO_PARTS_KEY,
            "audio/you.ogg",
            library.audio_dir(&meta.id).unwrap(),
        )
    } else {
        (
            persist::SCRATCH_PARTS_KEY,
            "you.ogg",
            persist::scratch_dir_in(root, &meta.id),
        )
    };
    std::fs::create_dir_all(&folder).unwrap();
    let mut writer = OpusOggWriter::create(&folder.join("you.ogg")).unwrap();
    writer.write(&tone(10.0)).unwrap();
    writer.finish().unwrap();
    details.extra.insert(
        key.into(),
        serde_json::json!([{"file":file,"source":"mic","offsetMs":0}]),
    );
    meta.meeting = Some(details);
    persist::set_flag(&mut meta, persist::SCRATCH_KEY, !keep);
    library.save(&meta).unwrap();
    meta
}

#[gpui::test]
fn recovery_precedes_recording_more_into_an_interrupted_take(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    for keep in [false, true] {
        let library = Library::open(dir.path().join(format!("documents-{keep}"))).unwrap();
        let meta = interrupted_take(&library, dir.path(), keep);
        let origin = super::Origin {
            resume_doc: Some(meta.id.clone()),
            ..Default::default()
        };
        meetings.update(cx, |m, _| {
            m.library = Some(library.clone());
            assert!(m.open_doc(&origin).is_err());
            persist::recover_unfinished_in(&library, &m.opened_here, dir.path());
            let recovered = library.load(&meta.id).unwrap();
            assert!(persist::flag(&recovered, persist::REPAIR_KEY));
            assert!(m.open_doc(&origin).is_ok());
        });
    }
}

#[test]
fn recovery_distinguishes_an_empty_writer_from_an_unknown_track() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("you.ogg");
    let writer = OpusOggWriter::create(&path).unwrap();
    let copy = dir.path().join("snapshot.ogg");
    std::fs::copy(&path, &copy).unwrap();
    drop(writer);
    let part = engine::AudioPart {
        source: Source::Mic,
        path: copy.clone(),
        offset_samples: 0,
    };
    let scan = || persist::tail_gaps(std::slice::from_ref(&part), &Transcript::default());
    let mut bytes = std::fs::read(&copy).unwrap();
    assert!(!bytes.is_empty());
    assert!(scan().1.is_empty());
    bytes.push(1);
    std::fs::write(&copy, &bytes).unwrap();
    assert_eq!(scan().1, [(Source::Mic, 0)]);
    let _ = bytes.pop();
    bytes[22] ^= 1;
    std::fs::write(&copy, &bytes).unwrap();
    assert_eq!(scan().1, [(Source::Mic, 0)]);
}

#[test]
fn recovery_preserves_attempts_while_a_track_waits_for_a_scan() {
    let mut meta = DocMeta::new("doc".into(), DocKind::Meeting, Utc::now());
    meta.meeting = Some(MeetingDetails::default());
    for _ in 1..persist::REPAIR_TRIES_MAX {
        persist::after_repair(&mut meta, true);
    }
    meta.meeting
        .as_mut()
        .unwrap()
        .extra
        .insert("tailScanParts".into(), serde_json::json!([["mic", 0]]));
    assert_eq!(
        persist::after_drain(&mut meta, &[], false, None),
        (true, false)
    );
    meta.meeting.as_mut().unwrap().extra.remove("tailScanParts");
    assert_eq!(persist::after_repair(&mut meta, true), (false, true));
}

#[gpui::test]
fn recovery_refuses_unreadable_ledgers_but_allows_an_absent_one(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = interrupted_take(&library, dir.path(), false);
    meta.meeting.as_mut().unwrap().ended_at = Some(Utc::now());
    persist::set_flag(&mut meta, persist::REPAIR_KEY, true);
    library.save(&meta).unwrap();
    let audio = persist::scratch_dir_in(dir.path(), &meta.id).join("you.ogg");
    let original = std::fs::read(&audio).unwrap();
    let path = library.transcript_path(&meta.id).unwrap();
    std::fs::create_dir(&path).unwrap();
    let before = library.load(&meta.id).unwrap();
    meetings.update(cx, |m, _| {
        m.library = Some(library.clone());
        let origin = super::Origin {
            resume_doc: Some(meta.id.clone()),
            ..Default::default()
        };
        assert!(matches!(
            m.open_doc(&origin),
            Err(super::MeetingError::Library(_))
        ));
        assert_eq!(library.load(&meta.id).unwrap(), before);
        assert_eq!(std::fs::read(&audio).unwrap(), original);
        std::fs::remove_dir(&path).unwrap();
        assert!(m.open_doc(&origin).is_ok());
        let plain = library.create(DocKind::Note, Utc::now(), 28).unwrap();
        let plain_origin = super::Origin {
            resume_doc: Some(plain.id),
            ..Default::default()
        };
        assert!(m.open_doc(&plain_origin).is_ok());
    });
}

#[gpui::test]
fn recovery_allows_another_resume_after_the_devices_refuse_to_open(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = interrupted_take(&library, dir.path(), true);
    let ended = Utc::now();
    let meeting = meta.meeting.as_mut().unwrap();
    meeting.ended_at = Some(ended);
    meeting.stop_reason = Some(cap_meetings::session::StopReason::Quit);
    meeting.duration_ms = 10_000;
    library.save(&meta).unwrap();
    let origin = super::Origin {
        resume_doc: Some(meta.id.clone()),
        ..Default::default()
    };
    meetings.update(cx, |m, cx| {
        m.library = Some(library.clone());
        m.open_doc(&origin).unwrap();
        m.fail_start(super::MeetingError::NoAudioSource("unavailable".into()), cx);
        let retry = m.open_doc(&origin).unwrap();
        assert_eq!(retry.2, 10_000 + super::RESUME_GAP_MS);
        let mut accepted = library.load(&meta.id).unwrap();
        let saved = accepted.meeting.as_mut().unwrap();
        assert_eq!(saved.ended_at, Some(ended));
        assert_eq!(
            saved.stop_reason,
            Some(cap_meetings::session::StopReason::Quit)
        );
        let path = library
            .doc_dir(&meta.id)
            .unwrap()
            .join(cap_meetings::library::DOC_FILE);
        let original = path.with_extension("original");
        std::fs::rename(&path, &original).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(persist::register_capture(&library, &mut accepted).is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(&original, &path).unwrap();
        assert_eq!(
            library.load(&meta.id).unwrap().meeting.unwrap().ended_at,
            Some(ended)
        );
        persist::register_capture(&library, &mut accepted).unwrap();
        let active = library.load(&meta.id).unwrap();
        assert!(persist::resume_pending(&active));
        assert!(active.meeting.unwrap().stop_reason.is_none());
    });
}

#[gpui::test]
fn recovery_resumes_after_the_last_gap_even_with_an_old_zero_duration(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    for keep in [false, true] {
        let library = Library::open(dir.path().join(format!("documents-{keep}"))).unwrap();
        let meta = interrupted_take(&library, dir.path(), keep);
        let path = library.transcript_path(&meta.id).unwrap();
        let recover = || {
            persist::recover_unfinished_in(&library, &persist::OpenedHere::default(), dir.path());
            Transcript::load_jsonl(&path).unwrap().0
        };
        let first = recover();
        assert_eq!(first.gaps().len(), 1);
        let end_ms = timeline::samples_to_ms(first.gaps()[0].end_sample);
        assert!((10_000..=10_020).contains(&end_ms));
        let mut recovered = library.load(&meta.id).unwrap();
        let saved_ms = std::mem::take(&mut recovered.meeting.as_mut().unwrap().duration_ms);
        library.save(&recovered).unwrap();
        let opened = meetings.update(cx, |m, _| {
            m.library = Some(library.clone());
            m.open_doc(&super::Origin {
                resume_doc: Some(meta.id.clone()),
                ..Default::default()
            })
            .unwrap()
        });
        let offset_ms = opened.2;
        let name = super::capture::audio_file_name(Source::Mic, &opened.3);
        let (key, file, folder) = if keep {
            (
                persist::AUDIO_PARTS_KEY,
                format!("audio/{name}"),
                library.audio_dir(&meta.id).unwrap(),
            )
        } else {
            (
                persist::SCRATCH_PARTS_KEY,
                name.clone(),
                persist::scratch_dir_in(dir.path(), &meta.id),
            )
        };
        let mut writer = OpusOggWriter::create(&folder.join(&name)).unwrap();
        writer.write(&tone(0.4)).unwrap();
        writer.finish().unwrap();
        drop(writer);
        let mut resumed = library.load(&meta.id).unwrap();
        resumed
            .meeting
            .as_mut()
            .unwrap()
            .extra
            .get_mut(key)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"file":file,"source":"mic","offsetMs":offset_ms}));
        persist::register_capture(&library, &mut resumed).unwrap();
        let second = recover();
        assert_eq!(second.gaps().len(), 2, "resume offset {offset_ms} ms");
        assert_eq!(offset_ms, end_ms + super::RESUME_GAP_MS);
        assert_eq!(saved_ms, end_ms);
        assert_eq!(second.gaps()[0], first.gaps()[0]);
        let reply = &second.gaps()[1];
        assert_eq!(reply.start_sample, timeline::ms_to_samples(offset_ms));
        assert!((6_400..=6_720).contains(&(reply.end_sample - reply.start_sample)));
        assert_eq!(recover().gaps(), second.gaps());
    }
}

#[test]
fn recovery_puts_the_untranscribed_end_in_the_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let started = Utc::now() - chrono::Duration::minutes(5);
    let mut meta = library.create(DocKind::Meeting, started, 9).unwrap();
    let audio = library.audio_dir(&meta.id).unwrap();
    let mut writer = OpusOggWriter::create(&audio.join("you.ogg")).unwrap();
    for chunk in tone(4.0).chunks(320) {
        writer.write(chunk).unwrap();
    }
    writer.finish().unwrap();
    let mut details = MeetingDetails {
        started_at: Some(started),
        ..MeetingDetails::default()
    };
    details.extra.insert(
        persist::AUDIO_PARTS_KEY.into(),
        serde_json::json!([{ "file": "audio/you.ogg", "source": "mic", "offsetMs": 0 }]),
    );
    meta.meeting = Some(details);
    library.save(&meta).unwrap();
    let path = library.transcript_path(&meta.id).unwrap();
    let mut line = utterance("m1", Source::Mic, 0, "said before the crash");
    line.end_ms = 1_000;
    append_jsonl(&path, &[LogLine::Upsert { utterance: line }]).unwrap();

    assert_eq!(persist::recover_unfinished(&library, &persist::OpenedHere::default()), vec![meta.id.clone()]);
    let (transcript, _) = Transcript::load_jsonl(&path).unwrap();
    let gaps = transcript.gaps();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    assert_eq!(gaps[0].source, Source::Mic);
    assert_eq!(gaps[0].start_sample, timeline::ms_to_samples(1_300));
    let end_ms = timeline::samples_to_ms(gaps[0].end_sample);
    assert!((3_900..=4_100).contains(&end_ms), "{end_ms}");
    assert!(gaps[0].segments.is_empty(), "the speech is found again in the span");
    assert_eq!(persist::pending_repairs(&library), vec![meta.id.clone()]);
    let parts = persist::audio_parts(&library, &library.load(&meta.id).unwrap());
    assert_eq!(parts.len(), 1);
    assert!(parts[0].path.ends_with("audio/you.ogg"));
}

#[test]
fn audio_parts_never_leave_the_meeting_folder() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 3).unwrap();
    let mut details = MeetingDetails::default();
    details.extra.insert(
        persist::AUDIO_PARTS_KEY.into(),
        serde_json::json!([
            { "file": "../../elsewhere.ogg", "source": "mic", "offsetMs": 0 },
            { "file": "/tmp/x.ogg", "source": "mic", "offsetMs": 0 },
            { "file": "audio/others-2.ogg", "source": "system", "offsetMs": 61000 }
        ]),
    );
    meta.meeting = Some(details);
    let parts = persist::audio_parts(&library, &meta);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].source, Source::System);
    assert_eq!(parts[0].offset_samples, timeline::ms_to_samples(61_000));
}

#[test]
fn gaps_without_saved_audio_are_recorded_but_never_retried() {
    use cap_meetings::transcript::Gap;
    let gap = |source| Gap {
        id: Gap::id_for(source, 0),
        source,
        start_sample: 0,
        end_sample: 16_000,
        segments: vec![(0, 16_000)],
        reason: "busy".into(),
    };
    let parts = vec![engine::AudioPart {
        source: Source::Mic,
        path: "/tmp/x/you.ogg".into(),
        offset_samples: 0,
    }];
    let gaps = [gap(Source::Mic), gap(Source::System)];
    assert_eq!(persist::repairable(&gaps, &parts), vec![gap(Source::Mic)]);
    assert!(persist::repairable(&gaps, &[]).is_empty(), "audio not kept: nothing to fill");
}

#[test]
fn the_line_says_words_may_be_missing_only_when_nothing_can_bring_them_back() {
    use super::health::{Concern, concerns};
    let mut active = active_meeting();
    active.engine.gaps = 2;
    assert!(!concerns(&active).contains(&Concern::WordsMissing), "kept audio: repaired after Stop");
    active.engine.unrepairable = 2;
    assert!(concerns(&active).contains(&Concern::WordsMissing));
}

#[test]
fn scratch_audio_is_repairable_but_never_part_of_the_note() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let scratch_root = dir.path().join("scratch");
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 11).unwrap();
    let scratch = persist::scratch_dir_in(&scratch_root, &meta.id);
    let mut writer = OpusOggWriter::create(&scratch.join("others.ogg")).unwrap();
    for chunk in tone(2.0).chunks(320) {
        writer.write(chunk).unwrap();
    }
    writer.finish().unwrap();
    // Windows refuses to delete a file a writer still holds open.
    drop(writer);
    let mut details = MeetingDetails::default();
    details.extra.insert(persist::SCRATCH_KEY.into(), serde_json::json!(true));
    details.extra.insert(
        persist::SCRATCH_PARTS_KEY.into(),
        serde_json::json!([{ "file": "others.ogg", "source": "system", "offsetMs": 0 }]),
    );
    meta.meeting = Some(details);
    library.save(&meta).unwrap();
    // Repair reads it ...
    let parts = persist::audio_parts_with(&library, &meta, &scratch_root);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].path, scratch.join("others.ogg"));
    // ... the note never lists it.
    assert!(persist::audio_tracks(&library, &meta.id).is_empty());
    // Once the meeting is complete it goes, file and record.
    persist::drop_scratch_in(&scratch_root, &mut meta);
    assert!(!scratch.exists());
    assert!(!persist::flag(&meta, persist::SCRATCH_KEY));
    assert!(persist::audio_parts_with(&library, &meta, &scratch_root).is_empty());
}

/// A note whose earlier recording kept `you.ogg`, then a recording that
/// wrote `you-2.ogg` kept (`kept`) or as a scratch copy, and `others-2.ogg`
/// the other way.
fn note_recorded_both_ways(kept: bool) -> (tempfile::TempDir, Library, DocMeta, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let scratch_root = dir.path().join("scratch");
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 12).unwrap();
    let audio = library.audio_dir(&meta.id).unwrap();
    let scratch = persist::scratch_dir_in(&scratch_root, &meta.id);
    let (this_dir, other_dir) = if kept { (&audio, &scratch) } else { (&scratch, &audio) };
    for path in [audio.join("you.ogg"), this_dir.join("you-2.ogg"), other_dir.join("others-2.ogg")] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut writer = OpusOggWriter::create(&path).unwrap();
        for chunk in tone(1.0).chunks(320) {
            writer.write(chunk).unwrap();
        }
        writer.finish().unwrap();
        drop(writer);
    }
    let part = |file: &str, source: &str| serde_json::json!({ "file": file, "source": source, "offsetMs": 60_000 });
    let (this_key, other_key, this_file, other_file) = if kept {
        (persist::AUDIO_PARTS_KEY, persist::SCRATCH_PARTS_KEY, "audio/you-2.ogg", "others-2.ogg")
    } else {
        (persist::SCRATCH_PARTS_KEY, persist::AUDIO_PARTS_KEY, "you-2.ogg", "audio/others-2.ogg")
    };
    let mut details = MeetingDetails::default();
    details.extra.insert(persist::AUDIO_PARTS_KEY.into(), serde_json::json!([
        { "file": "audio/you.ogg", "source": "mic", "offsetMs": 0 }
    ]));
    for (key, file, source) in [(this_key, this_file, "mic"), (other_key, other_file, "system")] {
        let mut parts = details.extra.get(key).and_then(|v| v.as_array().cloned()).unwrap_or_default();
        parts.push(part(file, source));
        details.extra.insert(key.into(), serde_json::Value::Array(parts));
    }
    details.extra.insert(persist::SCRATCH_KEY.into(), serde_json::json!(true));
    details.extra.insert(persist::KEPT_FROM_KEY.into(), serde_json::json!(1));
    meta.meeting = Some(details);
    library.save(&meta).unwrap();
    (dir, library, meta, scratch_root)
}

fn ogg_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|e| e.filter_map(Result::ok).filter_map(|e| e.file_name().into_string().ok()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn keep_audio_as_it_is_when_the_note_finishes_decides_what_stays() {
    for kept in [true, false] {
        // Turned off before the note finished: only the earlier recording's
        // kept audio stays, and no scratch copy.
        let (_dir, library, mut meta, root) = note_recorded_both_ways(kept);
        assert!(persist::settle_audio_in(&library, &root, &mut meta, false));
        assert_eq!(ogg_names(&library.audio_dir(&meta.id).unwrap()), vec!["you.ogg"], "kept={kept}");
        assert!(!persist::scratch_dir_in(&root, &meta.id).exists());
        let parts = persist::audio_parts_with(&library, &meta, &root);
        assert_eq!(parts.len(), 1);
        assert!(parts[0].path.ends_with("audio/you.ogg"));
        assert_eq!(meta.meeting.as_ref().unwrap().audio.len(), 1);
        assert!(!persist::flag(&meta, persist::SCRATCH_KEY));

        // Turned on before the note finished: every file joins the note.
        let (_dir, library, mut meta, root) = note_recorded_both_ways(kept);
        assert!(persist::settle_audio_in(&library, &root, &mut meta, true));
        assert_eq!(
            ogg_names(&library.audio_dir(&meta.id).unwrap()),
            vec!["others-2.ogg", "you-2.ogg", "you.ogg"],
            "kept={kept}"
        );
        assert!(!persist::scratch_dir_in(&root, &meta.id).exists());
        let parts = persist::audio_parts_with(&library, &meta, &root);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.path.parent() == Some(library.audio_dir(&meta.id).unwrap().as_path())));
        assert!(parts.iter().skip(1).all(|p| p.offset_samples == timeline::ms_to_samples(60_000)));
        let audio = &meta.meeting.as_ref().unwrap().audio;
        assert_eq!(audio.len(), 3);
        assert!(audio.iter().all(|a| a.duration_ms > 900), "{audio:?}");
        assert!(!persist::flag(&meta, persist::SCRATCH_KEY));
        assert!(!meta.meeting.as_ref().unwrap().extra.contains_key(persist::KEPT_FROM_KEY));

        // Settled once: a later pass finds nothing to do.
        assert!(!persist::settle_audio_in(&library, &root, &mut meta, false));
        assert_eq!(ogg_names(&library.audio_dir(&meta.id).unwrap()).len(), 3);
    }
}

#[test]
fn audio_moved_by_a_pass_whose_save_failed_is_still_kept() {
    let (_dir, library, meta, root) = note_recorded_both_ways(false);
    let unsaved = meta.clone();
    let mut first = meta;
    assert!(persist::settle_audio_in(&library, &root, &mut first, true));
    // The save did not land: the next pass starts from the old record.
    let mut again = unsaved;
    assert!(persist::settle_audio_in(&library, &root, &mut again, true));
    assert_eq!(persist::audio_parts_with(&library, &again, &root), persist::audio_parts_with(&library, &first, &root));
    assert_eq!(again.meeting.as_ref().unwrap().audio.len(), 3);
    assert!(!persist::flag(&again, persist::SCRATCH_KEY));
}

#[cfg(unix)]
#[test]
fn audio_that_could_not_be_deleted_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, library, mut meta, root) = note_recorded_both_ways(true);
    let audio = library.audio_dir(&meta.id).unwrap();
    std::fs::set_permissions(&audio, std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(persist::settle_audio_in(&library, &root, &mut meta, false));
    std::fs::set_permissions(&audio, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(ogg_names(&audio), vec!["you-2.ogg", "you.ogg"], "nothing could go");
    assert_eq!(meta.meeting.as_ref().unwrap().extra.get(persist::KEPT_FROM_KEY), Some(&serde_json::json!(1)));
    assert!(persist::settle_audio_in(&library, &root, &mut meta, false));
    assert_eq!(ogg_names(&audio), vec!["you.ogg"], "the earlier recording's audio stays");
    assert!(!meta.meeting.as_ref().unwrap().extra.contains_key(persist::KEPT_FROM_KEY));
}

#[test]
fn a_launch_settles_notes_an_earlier_run_finished_but_not_the_rest() {
    let (_dir, library, meta, root) = note_recorded_both_ways(false);
    let mut finished = meta.clone();
    finished.meeting.as_mut().unwrap().ended_at = Some(Utc::now());
    library.save(&finished).unwrap();
    let mut repairing = library.create(DocKind::Meeting, Utc::now(), 14).unwrap();
    let mut details = MeetingDetails { ended_at: Some(Utc::now()), ..Default::default() };
    details.extra.insert(persist::SCRATCH_KEY.into(), serde_json::json!(true));
    details.extra.insert(persist::REPAIR_KEY.into(), serde_json::json!(true));
    repairing.meeting = Some(details);
    library.save(&repairing).unwrap();
    let mut recording = library.create(DocKind::Meeting, Utc::now(), 15).unwrap();
    let mut details = MeetingDetails::default();
    details.extra.insert(persist::KEPT_FROM_KEY.into(), serde_json::json!(0));
    recording.meeting = Some(details);
    library.save(&recording).unwrap();

    let opened = persist::OpenedHere::default();
    assert_eq!(persist::settle_finished(&library, &root, true, &opened), vec![finished.id.clone()]);
    let settled = library.load(&finished.id).unwrap();
    assert_eq!(ogg_names(&library.audio_dir(&settled.id).unwrap()).len(), 3);
    assert!(!persist::flag(&settled, persist::SCRATCH_KEY));
    assert!(persist::flag(&library.load(&repairing.id).unwrap(), persist::SCRATCH_KEY), "its repair still reads it");
    assert!(library.load(&recording.id).unwrap().meeting.unwrap().extra.contains_key(persist::KEPT_FROM_KEY));
    assert!(persist::settle_finished(&library, &root, true, &opened).is_empty(), "once");
}

#[test]
fn a_note_from_before_keeps_its_audio_whatever_keep_audio_says() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let root = dir.path().join("scratch");
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 13).unwrap();
    let audio = library.audio_dir(&meta.id).unwrap();
    std::fs::create_dir_all(&audio).unwrap();
    std::fs::write(audio.join("you.ogg"), b"x").unwrap();
    let mut details = MeetingDetails::default();
    details.extra.insert(persist::AUDIO_PARTS_KEY.into(), serde_json::json!([
        { "file": "audio/you.ogg", "source": "mic", "offsetMs": 0 }
    ]));
    meta.meeting = Some(details);
    let before = serde_json::to_value(&meta).unwrap();
    assert!(!persist::settle_audio_in(&library, &root, &mut meta, false));
    assert_eq!(serde_json::to_value(&meta).unwrap(), before);
    assert!(audio.join("you.ogg").exists());
}

#[test]
fn stale_scratch_goes_but_a_pending_repair_or_a_live_recording_keeps_its_copy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("scratch");
    for id in ["old-done", "old-pending", "recording-now"] {
        std::fs::create_dir_all(root.join(id)).unwrap();
        std::fs::write(root.join(id).join("you.ogg"), b"x").unwrap();
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    for id in ["old-done", "old-pending"] {
        let f = std::fs::File::options().write(true).open(root.join(id).join("you.ogg")).unwrap();
        f.set_modified(old).unwrap();
    }
    let removed = persist::drop_stale_scratch_in(&root, |id| id == "old-pending");
    assert_eq!(removed, vec!["old-done".to_string()]);
    assert!(root.join("old-pending").exists(), "a repair still needs it");
    assert!(root.join("recording-now").exists(), "written to just now");
}

#[test]
fn a_launch_keeps_scratch_audio_a_finished_note_could_not_take_in() {
    let (_dir, library, mut meta, root) = note_recorded_both_ways(true);
    meta.meeting.as_mut().unwrap().ended_at = Some(Utc::now());
    library.save(&meta).unwrap();
    let audio = library.audio_dir(&meta.id).unwrap();
    std::fs::write(audio.join("others-2.ogg"), b"other").unwrap();
    let scratch = persist::scratch_dir_in(&root, &meta.id);
    std::fs::create_dir_all(root.join("forgotten")).unwrap();
    std::fs::write(root.join("forgotten").join("you.ogg"), b"x").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    for file in [scratch.join("others-2.ogg"), root.join("forgotten").join("you.ogg")] {
        let f = std::fs::File::options().write(true).open(file).unwrap();
        f.set_modified(old).unwrap();
    }

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);

    let after = library.load(&meta.id).unwrap();
    assert!(persist::flag(&after, persist::SCRATCH_KEY), "the note still lists its scratch audio");
    assert!(scratch.join("others-2.ogg").exists(), "audio the person chose to keep is not deleted");
    assert!(!root.join("forgotten").exists(), "scratch nothing lists still goes");

    std::fs::remove_file(audio.join("others-2.ogg")).unwrap();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);
    let after = library.load(&meta.id).unwrap();
    assert!(!persist::flag(&after, persist::SCRATCH_KEY));
    assert_eq!(ogg_names(&audio), vec!["others-2.ogg", "you-2.ogg", "you.ogg"]);
    assert!(!scratch.exists());
}

fn old_scratch(root: &std::path::Path, id: &str) -> std::path::PathBuf {
    aged_scratch(root, id, 600)
}

fn aged_scratch(root: &std::path::Path, id: &str, secs: u64) -> std::path::PathBuf {
    let dir = persist::scratch_dir_in(root, id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("you.ogg"), b"x").unwrap();
    // Every file: one fresh file keeps a folder as if it were in use.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
    for entry in std::fs::read_dir(&dir).unwrap() {
        let file = std::fs::File::options()
            .write(true)
            .open(entry.unwrap().path())
            .unwrap();
        file.set_modified(old).unwrap();
    }
    dir
}

#[test]
fn a_launch_keeps_the_scratch_audio_of_a_note_whose_record_cannot_be_read() {
    let (_dir, library, meta, root) = note_recorded_both_ways(true);
    let unread = old_scratch(&root, &meta.id);
    let forgotten = old_scratch(&root, "forgotten");
    let record = library
        .doc_dir(&meta.id)
        .unwrap()
        .join(cap_meetings::library::DOC_FILE);
    std::fs::write(&record, b"{ not a record").unwrap();
    assert!(library.load(&meta.id).is_err(), "the record is unreadable");

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);

    assert!(
        unread.join("you.ogg").exists(),
        "what an unreadable note needs is unknown"
    );
    assert!(!forgotten.exists(), "scratch no note has still goes");

    // Kept only for as long as that note is there.
    library.delete_permanently(&meta.id).unwrap();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);
    assert!(!unread.exists(), "the next launch sweeps it");
}

#[cfg(unix)]
#[test]
fn a_launch_keeps_the_scratch_audio_of_a_note_the_list_passes_over() {
    use cap_meetings::library::{ListFilter, TrashFilter};
    let (dir, library, meta, root) = note_recorded_both_ways(true);
    let unlisted = old_scratch(&root, &meta.id);
    // The list passes over an entry that is not a plain folder; the note
    // is still there behind it.
    let place = library.doc_dir(&meta.id).unwrap();
    let moved = dir.path().join("elsewhere");
    std::fs::rename(&place, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &place).unwrap();
    let listing = library
        .list(&ListFilter {
            kind: None,
            trash: TrashFilter::Include,
            folder_id: None,
        })
        .unwrap();
    assert!(listing.docs.is_empty() && listing.broken.is_empty());

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);
    assert!(
        unlisted.join("you.ogg").exists(),
        "what a note the list does not show needs is unknown"
    );

    // Gone for sure: the next launch sweeps it.
    std::fs::remove_file(&place).unwrap();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);
    assert!(!unlisted.exists());
}

#[test]
fn a_launch_stops_keeping_scratch_audio_it_learnt_nothing_about_for_a_month() {
    let (_dir, library, meta, root) = note_recorded_both_ways(true);
    let unread = aged_scratch(&root, &meta.id, 31 * 24 * 60 * 60);
    let record = library
        .doc_dir(&meta.id)
        .unwrap()
        .join(cap_meetings::library::DOC_FILE);
    std::fs::write(&record, b"{ not a record").unwrap();

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);

    assert!(record.exists(), "the note is still there, unread");
    assert!(!unread.exists(), "kept for a month, not for good");
}

#[test]
fn a_launch_keeps_scratch_audio_a_note_still_lists_however_old() {
    let (_dir, library, meta, root) = note_recorded_both_ways(true);
    let listed = aged_scratch(&root, &meta.id, 90 * 24 * 60 * 60);
    let forgotten = aged_scratch(&root, "forgotten", 90 * 24 * 60 * 60);

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);

    assert!(!forgotten.exists(), "scratch as old that no note has goes");
    assert!(persist::flag(
        &library.load(&meta.id).unwrap(),
        persist::SCRATCH_KEY
    ));
    assert!(
        listed.join("others-2.ogg").exists(),
        "a month is the limit for a note nothing was learnt about, not for this one"
    );
}

#[test]
fn a_launch_sweeps_the_scratch_audio_of_a_note_folder_with_no_record() {
    let (_dir, library, meta, root) = note_recorded_both_ways(true);
    let left = old_scratch(&root, &meta.id);
    // What a delete that did not finish leaves: the folder, no record.
    let place = library.doc_dir(&meta.id).unwrap();
    std::fs::remove_file(place.join(cap_meetings::library::DOC_FILE)).unwrap();
    assert!(place.exists());

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);

    assert!(!left.exists(), "no note stands there any more");
}

#[test]
fn a_launch_deletes_no_scratch_audio_when_the_notes_cannot_be_listed() {
    let (dir, library, meta, root) = note_recorded_both_ways(true);
    let kept = old_scratch(&root, &meta.id);
    let forgotten = old_scratch(&root, "forgotten");
    let notes = dir.path().join("documents");
    let moved = dir.path().join("moved-away");
    std::fs::rename(&notes, &moved).unwrap();

    let opened = persist::OpenedHere::default();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);

    assert!(kept.join("you.ogg").exists());
    assert!(
        forgotten.join("you.ogg").exists(),
        "nothing is deleted on an unread list"
    );

    // The next launch that can list the notes sweeps as before.
    std::fs::rename(&moved, &notes).unwrap();
    persist::settle_and_sweep_at_launch(&library, &root, true, &opened);
    assert!(!forgotten.exists(), "scratch no note has goes");
    assert!(kept.join("you.ogg").exists(), "a note still lists this one");
}

#[test]
fn saved_audio_keeps_every_sample_up_to_a_partial_last_frame() {
    // Opus frames are 20 ms (320 samples here); a meeting stops anywhere.
    for n in [16_000 + 390, 16_000 + 96, 16_000 + 319, 32_000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio/others.ogg");
        let mut writer = OpusOggWriter::create(&path).unwrap();
        for chunk in tone(3.0)[..n].chunks(480) {
            writer.write(chunk).unwrap();
        }
        writer.finish().unwrap();
        drop(writer);
        let mut reader = super::audio_file::TrackReader::open(&path).unwrap();
        assert_eq!(reader.read(0, n as u64 + 5_000).unwrap().len(), n, "{n} samples written");
    }
}

#[test]
fn quota_and_sign_in_waits_leave_the_last_repair_attempt_available() {
    use super::engine::RepairWait;
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 12).unwrap();
    meta.meeting = Some(MeetingDetails::default());
    for _ in 1..persist::REPAIR_TRIES_MAX {
        assert_eq!(
            persist::after_drain(&mut meta, &[("gap".into(), true)], false, None),
            (true, false)
        );
    }
    let now = Utc::now().timestamp();
    for wait in [RepairWait::SignIn, RepairWait::DailyLimit(now + 3600)] {
        for _ in 0..4 {
            assert_eq!(
                persist::after_drain(&mut meta, &[("gap".into(), false)], false, Some(wait)),
                (true, false)
            );
            library.save(&meta).unwrap();
            meta = library.load(&meta.id).unwrap();
            assert_eq!(
                persist::waiting_for_reset(&meta),
                matches!(wait, RepairWait::DailyLimit(_))
            );
            assert!(persist::flag(&meta, persist::REPAIR_KEY));
        }
    }
    persist::after_drain(
        &mut meta,
        &[("gap".into(), false)],
        false,
        Some(RepairWait::DailyLimit(now - 1)),
    );
    assert!(!persist::waiting_for_reset(&meta));
    assert_eq!(
        persist::after_drain(&mut meta, &[("gap".into(), true)], false, None),
        (false, true)
    );
}

#[test]
fn a_repair_that_never_fills_stops_after_a_few_launches() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 9).unwrap();
    meta.meeting = Some(MeetingDetails::default());
    for _ in 1..persist::REPAIR_TRIES_MAX {
        assert_eq!(persist::after_repair(&mut meta, true), (true, false));
        assert!(persist::flag(&meta, persist::REPAIR_KEY));
    }
    assert_eq!(
        persist::after_repair(&mut meta, true),
        (false, true),
        "given up"
    );
    assert!(
        !persist::flag(&meta, persist::REPAIR_KEY),
        "no longer tried at launch"
    );
    // A repair that fills clears the count, so a later gap gets its own tries.
    assert_eq!(
        persist::after_drain(&mut meta, &[("new".into(), true)], false, None),
        (true, false)
    );
    assert_eq!(persist::after_repair(&mut meta, false), (false, false));
    assert!(!persist::flag(&meta, persist::REPAIR_KEY));
    let tries = meta.meeting.as_ref().unwrap().extra.get(persist::REPAIR_TRIES_KEY).cloned();
    assert_eq!(tries, None);
}

fn read(
    chunks: Vec<Result<&'static str, &'static str>>,
) -> (Result<(), NotesError>, Vec<SseEvent>) {
    let (tx, rx) = flume::unbounded();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let stream = futures_util::stream::iter(chunks);
    let result = runtime.block_on(generate::read_events(
        stream,
        std::time::Duration::from_secs(5),
        &tx,
    ));
    (result, rx.try_iter().collect())
}

#[test]
fn an_answer_that_stops_early_is_an_interruption_not_a_lost_connection() {
    let title = "event: title\ndata: {\"title\":\"Plan\"}\n\n";
    let delta = "event: delta\ndata: {\"text\":\"## Summary\\n\"}\n\n";
    let done = "event: done\ndata: {}\n\n";

    let (whole, events) = read(vec![Ok(title), Ok(delta), Ok(done)]);
    assert_eq!(whole, Ok(()));
    assert!(events.contains(&SseEvent::Done));

    let (cut, events) = read(vec![Ok(title), Ok(delta)]);
    assert!(matches!(cut, Err(NotesError::Interrupted(_))), "{cut:?}");
    assert_eq!(events.len(), 2, "what arrived is still delivered");

    let (broken, _) = read(vec![Ok(title), Err("connection reset")]);
    assert!(
        matches!(broken, Err(NotesError::Interrupted(_))),
        "{broken:?}"
    );

    for error in [
        NotesError::Interrupted("cut".into()),
        NotesError::Failed("HTTP 500".into()),
    ] {
        assert!(super::notes_retryable(&error));
        assert!(
            !super::waits_on_connection(&error),
            "{error:?} is not the connection"
        );
    }
    assert!(super::waits_on_connection(&NotesError::Offline(
        "dns".into()
    )));
}

#[test]
fn missed_audio_adds_up_on_the_note_and_survives_a_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 11).unwrap();
    meta.meeting = Some(MeetingDetails::default());

    // A clean recording leaves nothing.
    assert!(!persist::add_missed_audio(&mut meta, 0));
    assert_eq!(persist::missed_audio_ms(&meta), 0);

    // Two recordings into the same note, each held up once.
    assert!(persist::add_missed_audio(&mut meta, 20_141));
    assert!(persist::add_missed_audio(&mut meta, 15_002));
    library.save(&meta).unwrap();
    let reloaded = library.load(&meta.id).unwrap();
    assert_eq!(persist::missed_audio_ms(&reloaded), 35_143);

    // Dismissed: gone for good.
    let mut dismissed = reloaded;
    assert!(persist::clear_missed_audio(&mut dismissed));
    library.save(&dismissed).unwrap();
    assert_eq!(
        persist::missed_audio_ms(&library.load(&meta.id).unwrap()),
        0
    );
    assert!(!persist::clear_missed_audio(&mut dismissed));
}

#[test]
fn keep_audio_for_deletes_only_finished_meetings_nothing_still_needs() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let day = |d: u32| Utc.with_ymd_and_hms(2026, 3, d, 9, 0, 0).unwrap();
    let make = |entropy: u64, ended: Option<u32>, repair: bool| {
        let mut meta = library.create(DocKind::Meeting, day(1), entropy).unwrap();
        meta.meeting.as_mut().unwrap().ended_at = ended.map(day);
        persist::set_flag(&mut meta, persist::REPAIR_KEY, repair);
        library.save(&meta).unwrap();
        let audio = library.audio_dir(&meta.id).unwrap();
        std::fs::create_dir_all(&audio).unwrap();
        std::fs::write(audio.join("you.ogg"), b"ogg").unwrap();
        (meta.id, audio)
    };
    let old = make(1, Some(1), false);
    let recent = make(2, Some(9), false);
    let unfinished = make(3, None, false);
    let repairing = make(4, Some(1), true);
    let in_use = make(5, Some(1), false);

    let resumed = make(6, Some(1), false);
    // Resumed after the cleanup took its list of busy notes.
    let opened = persist::OpenedHere::default();
    opened.mark(&resumed.0);

    let swept =
        persist::sweep_old_audio(&library, day(10), 7, std::slice::from_ref(&in_use.0), &opened);
    assert_eq!(swept, vec![old.0]);
    assert!(!old.1.exists());
    for (what, kept) in [
        ("ended two days ago", recent.1),
        ("never ended", unfinished.1),
        ("waiting for a repair", repairing.1),
        ("in use", in_use.1),
        ("was resumed", resumed.1),
    ] {
        assert!(kept.exists(), "a meeting that {what} keeps its audio");
    }
}

#[test]
fn library_cleanup_waits_for_recovery_and_spares_what_is_in_use() {
    use super::CleanupPlan;
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    assert_eq!(
        super::Meetings::new(settings.clone()).cleanup_plan(Vec::new()),
        CleanupPlan::Run { audio_days: None, busy: Vec::new() },
        "the trash is emptied even when audio is kept forever"
    );

    settings.recording.audio_retention_days = Some(7);
    let mut meetings = super::Meetings::new(settings);
    meetings.repair_queue.push_back("repairing".into());
    meetings.resume_doc = Some("resuming".into());
    meetings.notes.insert(
        "writing notes".into(),
        super::NotesState { waiting: true, ..super::NotesState::default() },
    );
    meetings.notes.insert("notes done".into(), super::NotesState::default());
    assert_eq!(
        meetings.cleanup_plan(vec!["open".into()]),
        CleanupPlan::Run {
            audio_days: Some(7),
            busy: vec![
                "repairing".into(),
                "resuming".into(),
                "writing notes".into(),
                "open".into(),
            ],
        }
    );
    meetings.recovery = Some(gpui::Task::ready(()));
    assert_eq!(meetings.cleanup_plan(Vec::new()), CleanupPlan::Later);
}

#[test]
fn trash_older_than_thirty_days_goes_unless_it_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let day = |d: u32| Utc.with_ymd_and_hms(2026, 3, d, 9, 0, 0).unwrap();
    let trashed = |entropy: u64, at: u32| {
        let id = library.create(DocKind::Note, day(1), entropy).unwrap().id;
        library.trash(&id, day(at)).unwrap();
        id
    };
    let old = trashed(1, 1);
    let recent = trashed(2, 20);
    let open = trashed(3, 1);
    let resumed = trashed(5, 1);
    let kept = library.create(DocKind::Note, day(1), 4).unwrap().id;
    let opened = persist::OpenedHere::default();
    opened.mark(&resumed);

    let later = day(1) + chrono::Duration::days(31);
    let purged = persist::purge_old_trash(&library, later, std::slice::from_ref(&open), &opened);
    assert_eq!(purged, vec![old.clone()]);
    assert!(library.load(&old).is_err());
    for id in [recent, open, resumed, kept] {
        assert!(library.load(&id).is_ok(), "{id} stays");
    }
}

#[cfg(unix)]
#[test]
fn recovery_saves_earlier_attempts_before_adding_new_gaps() {
    use cap_meetings::transcript::Gap;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = interrupted_take(&library, dir.path(), false);
    meta.meeting
        .as_mut()
        .unwrap()
        .extra
        .insert(persist::REPAIR_TRIES_KEY.into(), 2.into());
    library.save(&meta).unwrap();
    let path = library.transcript_path(&meta.id).unwrap();
    let old = Gap {
        id: Gap::id_for(Source::Mic, 0),
        source: Source::Mic,
        start_sample: 0,
        end_sample: 16_000,
        ..Gap::default()
    };
    append_jsonl(&path, &[LogLine::Gap { gap: old.clone() }]).unwrap();
    let folder = library.doc_dir(&meta.id).unwrap();
    let scan =
        || persist::recover_unfinished_in(&library, &persist::OpenedHere::default(), dir.path());
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let failed = scan();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_empty());
    assert_eq!(
        Transcript::load_jsonl(&path).unwrap().0.gaps(),
        std::slice::from_ref(&old)
    );
    assert_eq!(scan(), vec![meta.id.clone()]);
    let transcript = Transcript::load_jsonl(&path).unwrap().0;
    let mut saved = library.load(&meta.id).unwrap();
    assert_eq!(transcript.gaps().len(), 2);
    let new = transcript.gaps().iter().find(|g| g.id != old.id).unwrap();
    assert_eq!(
        persist::after_drain(
            &mut saved,
            &[(old.id.clone(), true), (new.id.clone(), true)],
            false,
            None
        ),
        (true, false)
    );
    assert!(persist::exhausted(&saved, &old));
    assert!(!persist::exhausted(&saved, new));
}

#[gpui::test]
fn recovery_holds_the_repair_queue_until_a_waiting_start_is_refused(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    for seed in [1, 2] {
        let mut meta = library.create(DocKind::Meeting, Utc::now(), seed).unwrap();
        meta.meeting = Some(MeetingDetails {
            ended_at: Some(Utc::now()),
            ..MeetingDetails::default()
        });
        persist::set_flag(&mut meta, persist::REPAIR_KEY, true);
        library.save(&meta).unwrap();
    }
    let queued = persist::pending_repairs(&library);
    assert_eq!(queued.len(), 2);
    meetings.update(cx, |m, cx| {
        m.library = Some(library.clone());
        m.starting_doc = Some(queued[0].clone());
        m.repair_queue.extend(queued.clone());
        for id in &queued {
            let mut meta = library.load(id).unwrap();
            persist::set_flag(&mut meta, persist::REPAIR_KEY, false);
            library.save(&meta).unwrap();
        }
        m.next_repair(cx);
        assert!(m.repair_queue.iter().eq(queued.iter()));
        m.refuse_late_start(None, cx);
        assert!(m.repair_queue.iter().eq(queued.iter()));
        m.starting_doc = None;
        let error = super::MeetingError::NoAudioSource("No audio".into());
        m.refuse_late_start(Some(error), cx);
        assert!(m.repair_queue.is_empty());
        assert!(m.finishing.is_empty());
    });
}

#[gpui::test]
fn recovery_rechecks_a_queued_repair_before_opening_a_worker(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = interrupted_take(&library, dir.path(), true);
    meta.meeting.as_mut().unwrap().ended_at = Some(Utc::now());
    persist::set_flag(&mut meta, persist::REPAIR_KEY, true);
    library.save(&meta).unwrap();
    let queued = persist::pending_repairs(&library);
    assert_eq!(queued, vec![meta.id.clone()]);
    meetings.update(cx, |m, cx| {
        m.library = Some(library.clone());
        for (pending, finishing, ended) in [
            (true, true, true),
            (false, false, true),
            (true, false, false),
        ] {
            persist::set_flag(&mut meta, persist::REPAIR_KEY, pending);
            persist::set_flag(&mut meta, persist::FINISH_KEY, finishing);
            meta.meeting.as_mut().unwrap().ended_at = ended.then(Utc::now);
            library.save(&meta).unwrap();
            m.repair_queue.extend(queued.clone());
            m.next_repair(cx);
            assert!(
                m.finishing.is_empty(),
                "queued repair bypassed the latest state"
            );
            assert_eq!(library.load(&meta.id).unwrap(), meta);
        }
        persist::recover_unfinished_in(&library, &persist::OpenedHere::default(), dir.path());
        assert_eq!(persist::pending_repairs(&library), queued);
        assert!(
            !Transcript::load_jsonl(&library.transcript_path(&meta.id).unwrap())
                .unwrap()
                .0
                .gaps()
                .is_empty()
        );
    });
}

#[gpui::test]
fn recovery_avoids_a_single_existing_recording_and_unlisted_rollovers(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = interrupted_take(&library, dir.path(), true);
    let meeting = meta.meeting.as_mut().unwrap();
    meeting.ended_at = Some(Utc::now());
    meeting.extra.insert(
        persist::AUDIO_PARTS_KEY.into(),
        serde_json::json!([{"file":"audio/others-2.ogg","source":"system","offsetMs":0}]),
    );
    library.save(&meta).unwrap();
    let audio = library.audio_dir(&meta.id).unwrap();
    std::fs::write(audio.join("others-2.ogg"), b"first").unwrap();
    std::fs::write(audio.join("YOU-3.r2.ogg"), b"later").unwrap();
    meetings.update(cx, |m, _| {
        m.library = Some(library.clone());
        let origin = super::Origin {
            resume_doc: Some(meta.id.clone()),
            ..Default::default()
        };
        let opened = m.open_doc(&origin).unwrap();
        assert_eq!(opened.3, "-4");
        assert_eq!(std::fs::read(audio.join("others-2.ogg")).unwrap(), b"first");
    });
}

#[test]
fn each_resume_reserves_both_sources_and_rollovers_in_either_folder() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("audio");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let mut meeting = MeetingDetails::default();
    meeting.extra.insert(
        persist::SCRATCH_PARTS_KEY.into(),
        serde_json::json!([{"file":"others-2.ogg"}]),
    );
    assert_eq!(
        persist::resume_suffix(&meeting, &[&kept, &scratch]).unwrap(),
        "-3"
    );
    meeting.extra.insert(
        persist::AUDIO_PARTS_KEY.into(),
        serde_json::json!([{"file":"audio\\you-3.r1.ogg"}]),
    );
    for (folder, file) in [
        (&kept, "others-4.r2.ogg"),
        (&scratch, "you-5.ogg"),
        (&scratch, "others-7.ogg"),
    ] {
        let path = folder.join(file);
        std::fs::write(&path, b"prior").unwrap();
        assert!(OpusOggWriter::create(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"prior");
    }
    assert_eq!(
        persist::resume_suffix(&meeting, &[&kept, &scratch]).unwrap(),
        "-6"
    );
    assert!(persist::resume_suffix(&meeting, &[&scratch.join("you-5.ogg")]).is_err());
}

#[test]
fn each_resume_of_a_meeting_without_kept_audio_gets_its_own_files() {
    let mut meeting = MeetingDetails::default();
    let mut seen = Vec::new();
    for (key, sources) in [
        (persist::SCRATCH_PARTS_KEY, 2),
        (persist::SCRATCH_PARTS_KEY, 2),
        (persist::SCRATCH_PARTS_KEY, 1),
        (persist::AUDIO_PARTS_KEY, 2),
        (persist::SCRATCH_PARTS_KEY, 2),
    ] {
        let suffix = persist::resume_suffix(&meeting, &[]).unwrap();
        assert!(!seen.contains(&suffix), "{suffix} reused after {seen:?}");
        seen.push(suffix);
        let parts = meeting.extra.entry(key.to_string()).or_insert_with(|| serde_json::json!([]));
        for _ in 0..sources {
            parts.as_array_mut().unwrap().push(serde_json::json!({ "file": "x.ogg" }));
        }
    }
    assert_eq!(
        persist::resume_suffix(&MeetingDetails::default(), &[]).unwrap(),
        "-2"
    );
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn a_failed_pactl_start_leaves_detection_free_to_retry(cx: &mut gpui::TestAppContext) {
    use std::os::unix::fs::PermissionsExt;

    const CHILD: &str = "CAP_TEST_PACTL_EXEC_FAILURE";
    let dir = tempfile::tempdir().unwrap();
    if std::env::var_os(CHILD).is_none() {
        for script in [
            "#!/no-such-interpreter\n",
            "exit 42\n",
            "echo unexpected > \"$CAP_TEST_PACTL_MARKER\"\nexec /bin/sleep 1\n",
            "echo unexpected > \"$CAP_TEST_PACTL_MARKER\"\n/bin/sleep 1\nexit $?\n",
        ] {
            let pactl = dir.path().join("pactl");
            std::fs::write(&pactl, script).unwrap();
            std::fs::set_permissions(&pactl, std::fs::Permissions::from_mode(0o755)).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "meetings::tests::a_failed_pactl_start_leaves_detection_free_to_retry",
                    "--exact",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("CAP_TEST_PACTL_MARKER", dir.path().join("ran"))
                .env("PATH", dir.path())
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{script:?}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !dir.path().join("ran").exists(),
                "pactl ran through a shell"
            );
        }
        return;
    }

    cx.executor().allow_parking();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(Default::default(), dir.path().join("calendar"), cx)
    });
    meetings.update(cx, |m, cx| {
        m.start_watch(cx);
        assert!(m.watch.is_some());
    });
    let started = Instant::now();
    while meetings.read_with(cx, |m, _| m.watch.is_some())
        && started.elapsed() < Duration::from_secs(5)
    {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    meetings.read_with(cx, |m, _| {
        assert!(m.watch.is_none(), "the failed watcher still blocks retry");
        assert!(
            m.watcher_error()
                .is_some_and(|message| message.contains("pactl"))
        );
    });
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn a_lost_pactl_subscription_reports_an_error_until_detection_restarts(
    cx: &mut gpui::TestAppContext,
) {
    use std::os::unix::fs::PermissionsExt;

    const MARKER: &str = "CAP_TEST_PACTL_SUBSCRIPTION";
    let dir = tempfile::tempdir().unwrap();
    let Some(marker) = std::env::var_os(MARKER) else {
        let pactl = dir.path().join("pactl");
        std::fs::write(
            &pactl,
            r#"#!/bin/sh
if [ "$1" = subscribe ]; then
    if [ -e "$CAP_TEST_PACTL_SUBSCRIPTION" ]; then exec /bin/sleep 10; fi
    : > "$CAP_TEST_PACTL_SUBSCRIPTION"
    exit 42
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&pactl, std::fs::Permissions::from_mode(0o755)).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "meetings::tests::a_lost_pactl_subscription_reports_an_error_until_detection_restarts",
                "--exact",
                "--nocapture",
            ])
            .env(MARKER, dir.path().join("subscribed"))
            .env("PATH", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };

    cx.executor().allow_parking();
    let settings = cap_meetings::settings::MeetingSettings {
        enabled: true,
        ..Default::default()
    };
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let wait_for = |cx: &mut gpui::TestAppContext, ready: fn(&super::Meetings) -> bool| {
        let started = Instant::now();
        while !meetings.read_with(cx, |m, _| ready(m)) && started.elapsed() < Duration::from_secs(5)
        {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    meetings.update(cx, |m, cx| {
        m.calendar_active = true;
        m.apply_lifecycle(cx);
    });
    wait_for(cx, |m| m.watcher_error().is_some());
    meetings.update(cx, |m, cx| {
        assert!(std::path::Path::new(&marker).exists());
        assert!(m.latest_snapshot.as_ref().is_some_and(|s| s.attributed));
        assert!(
            m.watcher_error().is_some_and(|e| e.contains("pactl")),
            "lost subscription went unreported"
        );
        m.update_settings(|s| s.notifications.sound = false, cx);
        assert!(m.watch.is_some());
        assert!(m.watcher_error().is_some());
        assert!(m.prompts.is_empty());
        assert_eq!(m.session.state(), super::SessionState::Idle);
        m.update_settings(|s| s.notifications.detected = false, cx);
        assert!(m.watch.is_none());
        assert!(m.latest_snapshot.is_none());
        m.update_settings(|s| s.notifications.detected = true, cx);
    });
    wait_for(cx, |m| m.latest_snapshot.is_some());
    meetings.update(cx, |m, cx| {
        assert!(m.watch.is_some());
        assert!(m.watcher_error().is_none());
        assert!(m.latest_snapshot.as_ref().is_some_and(|s| s.attributed));
        assert!(m.prompts.is_empty());
        assert_eq!(m.session.state(), super::SessionState::Idle);
        m.update_settings(|s| s.notifications.detected = false, cx);
    });
}

/// Accepting a meeting prompt whose start fails reports why to the caller,
/// so the notes window can say so, through the real planner path. A failure
/// left by an earlier (automatic) start never counts for a later accept.
#[gpui::test]
fn accepting_a_prompt_whose_start_fails_reports_why(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    settings.notifications.scheduled = true;
    settings.notifications.lead_secs = 60;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    // The notes library's folder became a file: no new note can be saved.
    let root = dir.path().join("documents");
    let library = cap_meetings::library::Library::open(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::write(&root, b"not a folder").unwrap();
    let prompt = meetings.update(cx, |m, cx| {
        m.library = Some(library);
        let soon = Utc::now() + chrono::Duration::seconds(30);
        let event = cap_meetings::prompt::EventInfo {
            id: "planning".into(),
            title: "Planning".into(),
            start: soon,
            end: soon + chrono::Duration::minutes(30),
            has_link: true,
            link_provider_name: Some("Zoom".into()),
            attendee_count: 3,
        };
        let actions = m.planner.set_events(m.now_pair(), vec![event]);
        m.apply_prompt_actions(actions, cx);
        m.prompts.first().map(|p| p.id)
    });
    let prompt = prompt.expect("a prompt for the meeting about to start");

    let accepted = meetings.update(cx, |m, cx| m.accept_prompt(prompt, false, cx));
    assert!(
        matches!(accepted, Err(super::MeetingError::Library(_))),
        "{accepted:?}"
    );
    assert!(meetings.read_with(cx, |m, _| m.recording.is_none()));

    // An automatic start that failed earlier left its error behind: an accept
    // that starts nothing must not report it.
    let accepted = meetings.update(cx, |m, cx| {
        m.prompt_start_error = Some(super::MeetingError::Library("an older failure".into()));
        m.accept_prompt(prompt + 1000, false, cx)
    });
    assert_eq!(accepted, Ok(()));
}

/// A start Cap made by itself (a scheduled meeting's auto record) that fails
/// says so through `AutoStartFailed`, so the app can show a notification. A
/// failed accept reports to its caller instead and raises no such event.
#[gpui::test]
fn an_automatic_start_that_fails_is_reported_but_an_accept_is_not(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    settings.notifications.scheduled = true;
    settings.notifications.lead_secs = 60;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    // The notes library's folder became a file: no new note can be saved.
    let root = dir.path().join("documents");
    let library = cap_meetings::library::Library::open(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::write(&root, b"not a folder").unwrap();
    let failures = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        let failures = failures.clone();
        cx.subscribe(&meetings, move |_, event: &super::MeetingEvent, _| {
            if let super::MeetingEvent::AutoStartFailed { error } = event {
                failures.borrow_mut().push(error.clone());
            }
        })
    });
    let prompt = meetings.update(cx, |m, cx| {
        m.library = Some(library);
        let soon = Utc::now() + chrono::Duration::seconds(30);
        let event = cap_meetings::prompt::EventInfo {
            id: "planning".into(),
            title: "Planning".into(),
            start: soon,
            end: soon + chrono::Duration::minutes(30),
            has_link: true,
            link_provider_name: Some("Zoom".into()),
            attendee_count: 3,
        };
        let actions = m.planner.set_events(m.now_pair(), vec![event]);
        m.apply_prompt_actions(actions, cx);
        m.prompts.first().map(|p| p.id)
    });
    let prompt = prompt.expect("a prompt for the meeting about to start");

    let accepted = meetings.update(cx, |m, cx| m.accept_prompt(prompt, false, cx));
    assert!(accepted.is_err(), "{accepted:?}");
    cx.run_until_parked();
    assert!(
        failures.borrow().is_empty(),
        "an accept tells its caller, not a notification"
    );

    meetings.update(cx, |m, cx| {
        let start = cap_meetings::prompt::PromptAction::StartRecording {
            source: cap_meetings::prompt::RecordSource::Scheduled {
                event_id: "planning".into(),
            },
        };
        m.apply_prompt_actions(vec![start], cx);
    });
    cx.run_until_parked();
    let failures = failures.borrow();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        matches!(failures[0], super::MeetingError::Library(_)),
        "{failures:?}"
    );
    assert!(meetings.read_with(cx, |m, _| m.recording.is_none()));
}

/// "Leave this voice out of the notes" and "That's not me" through
/// Meetings on a finished meeting: each choice is saved in the meeting's
/// transcript, the transcript keeps every line, the next notes and Ask
/// requests leave the voice out, and undo puts things back.
#[gpui::test]
fn speaker_voice_choices_reach_the_notes_and_undo(cx: &mut gpui::TestAppContext) {
    use cap_diarize::{SpeakerId, SpeakerInfo, SpeakerNames, Track};
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 5).unwrap();
    meta.meeting = Some(MeetingDetails {
        started_at: Some(Utc::now()),
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();
    let mut names = SpeakerNames::new(None);
    let voice = |id: u32, first_ms: u64, is_user: bool| SpeakerInfo {
        id: SpeakerId(id),
        track: Track::Mic,
        first_ms,
        speech_ms: 1_000,
        is_user,
    };
    names.observe(&[voice(1, 0, true), voice(2, 4_000, false)]);
    append_jsonl(
        &library.transcript_path(&meta.id).unwrap(),
        &[
            LogLine::SpeakerNames { names },
            LogLine::Upsert {
                utterance: Utterance {
                    speaker_id: Some(1),
                    ..utterance("m1", Source::Mic, 0, "Let's go over the budget.")
                },
            },
            LogLine::Upsert {
                utterance: Utterance {
                    speaker_id: Some(2),
                    ..utterance("m2", Source::Mic, 4_000, "Dinner is ready, come and eat!")
                },
            },
        ],
    )
    .unwrap();
    let doc = meta.id.clone();
    meetings.update(cx, |m, _| m.library = Some(library));
    let saved = |cx: &mut gpui::TestAppContext| {
        assert!(crate::meetings_ui::documents::flush_writer(
            std::time::Duration::from_secs(5)
        ));
        meetings.update(cx, |m, _| m.transcript(&doc).unwrap().into_owned())
    };
    let prompt = |t: &Transcript| t.labelled_for_prompt(usize::MAX, None).text;

    let undo = meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Id(2), true, cx)
        })
        .expect("the voice was in the notes");
    let t = saved(cx);
    assert_eq!(t.len(), 2, "every line stays in the transcript");
    assert!(
        prompt(&t).contains("budget") && !prompt(&t).contains("Dinner"),
        "{}",
        prompt(&t)
    );
    let ask = generate::ask_body(&doc, "Budget", &t, "", "What was said?", &[], None, &[]).unwrap();
    assert!(!ask["transcript"].as_str().unwrap().contains("Dinner"));
    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, undo, cx));
    assert!(prompt(&saved(cx)).contains("Dinner"));

    let undo = meetings
        .update(cx, |m, cx| m.set_not_me(&doc, 1, true, cx))
        .expect("the voice was the user");
    let t = saved(cx);
    let names = t.names().unwrap();
    assert_eq!(names.user(), None);
    assert!(names.is_not_user(SpeakerId(1)));
    assert!(prompt(&t).starts_with("Person "), "{}", prompt(&t));
    assert!(
        meetings
            .update(cx, |m, cx| m.set_not_me(&doc, 1, true, cx))
            .is_none(),
        "nothing to do twice"
    );
    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, undo, cx));
    assert_eq!(saved(cx).names().unwrap().user(), Some(SpeakerId(1)));
}

/// `write` runs on another thread while this one holds the meta lock between
/// its own load and save, as the notes window's writer does when a rename
/// lands. A writer that takes the lock waits, then reads the rename; one that
/// does not finishes first and the rename's save undoes its change.
fn writes_under_the_meta_lock(write: impl FnOnce(Library, String) + Send + 'static) -> DocMeta {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 11).unwrap();
    meta.title = "Zoom at 9:30 AM".into();
    meta.title_is_auto = true;
    meta.meeting = Some(MeetingDetails {
        started_at: Some(Utc::now()),
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();

    let lock = cap_meetings::library::lock_meta();
    let mut renamed = library.load(&meta.id).unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let writer = std::thread::spawn({
        let (library, id) = (library.clone(), meta.id.clone());
        move || {
            write(library, id);
            let _ = done.send(());
        }
    });
    assert!(
        finished
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "the writer saved while another held the meta lock"
    );
    renamed.title = "Pricing review".into();
    renamed.title_is_auto = false;
    library.save(&renamed).unwrap();
    drop(lock);
    writer.join().unwrap();
    library.load(&meta.id).unwrap()
}

#[test]
fn a_call_joined_mid_meeting_keeps_a_rename_made_at_the_same_moment() {
    let saved = writes_under_the_meta_lock(|library, id| {
        super::save_meeting_app(&library, &id, Some("zoom".into()), Some("Zoom".into()));
    });
    assert_eq!(saved.title, "Pricing review");
    assert!(!saved.title_is_auto, "the person's title stays theirs");
    assert_eq!(
        saved.meeting.unwrap().app_name.as_deref(),
        Some("Zoom"),
        "and the call is still recorded"
    );
}

#[test]
fn speaker_suggestions_keep_a_rename_made_at_the_same_moment() {
    let saved = writes_under_the_meta_lock(|library, id| {
        speakers::remember_suggestions(&id, &[(2, "Ana".into())], Some(&library));
    });
    assert_eq!(saved.title, "Pricing review");
    assert!(
        saved
            .meeting
            .unwrap()
            .extra
            .contains_key(speakers::APP_NAMES_KEY),
        "and the suggestions are kept"
    );
}

#[test]
fn the_listening_cue_shows_only_on_a_slow_computer_while_someone_speaks_unanswered() {
    let started = Instant::now();
    let at = |secs: f64| started + Duration::from_secs_f64(secs);
    // Someone spoke just now, nothing has shown for 5 s: said on a slow
    // computer, never on a capable one.
    assert!(listening_cue(
        true,
        at(10.),
        started,
        Some(at(9.5)),
        Some(at(5.))
    ));
    assert!(!listening_cue(
        false,
        at(10.),
        started,
        Some(at(9.5)),
        Some(at(5.))
    ));
    // Words arrived 3 s ago: nothing to explain yet.
    assert!(!listening_cue(
        true,
        at(10.),
        started,
        Some(at(9.5)),
        Some(at(7.))
    ));
    // Silence for 2 s: nobody to wait for.
    assert!(!listening_cue(
        true,
        at(10.),
        started,
        Some(at(8.)),
        Some(at(2.))
    ));
    // Nothing shown yet counts from the start, so the first seconds stay calm.
    assert!(!listening_cue(true, at(3.), started, Some(at(2.9)), None));
    assert!(listening_cue(true, at(4.5), started, Some(at(4.4)), None));
    // Never anyone speaking: no cue.
    assert!(!listening_cue(true, at(30.), started, None, None));
}

/// A finished meeting with two told-apart voices on the microphone (1 the
/// user, 2 someone in the room) and one unidentified line on the call.
pub(crate) fn voice_choice_meeting(
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::Meetings>, String, tempfile::TempDir) {
    use cap_diarize::{SpeakerId, SpeakerInfo, SpeakerNames, Track};
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 5).unwrap();
    meta.meeting = Some(MeetingDetails {
        started_at: Some(Utc::now()),
        ..MeetingDetails::default()
    });
    library.save(&meta).unwrap();
    let voice = |id: u32, first_ms: u64, is_user: bool| SpeakerInfo {
        id: SpeakerId(id),
        track: Track::Mic,
        first_ms,
        speech_ms: 1_000,
        is_user,
    };
    let mut names = SpeakerNames::new(None);
    names.observe(&[voice(1, 0, true), voice(2, 4_000, false)]);
    append_jsonl(
        &library.transcript_path(&meta.id).unwrap(),
        &[
            LogLine::SpeakerNames { names },
            LogLine::Upsert {
                utterance: Utterance {
                    speaker_id: Some(1),
                    ..utterance("m1", Source::Mic, 0, "Let's go over the budget.")
                },
            },
            LogLine::Upsert {
                utterance: Utterance {
                    speaker_id: Some(2),
                    ..utterance("m2", Source::Mic, 4_000, "Dinner is ready, come and eat!")
                },
            },
            LogLine::Upsert {
                utterance: utterance("s1", Source::System, 8_000, "The lift is broken again."),
            },
        ],
    )
    .unwrap();
    let doc = meta.id.clone();
    meetings.update(cx, |m, _| m.library = Some(library));
    (meetings, doc, dir)
}

#[gpui::test]
fn auto_share_uses_only_the_transcript_and_rechecks_the_choice(cx: &mut gpui::TestAppContext) {
    use super::share::{AutoShare, Call, Published, ShareState, Sharing};
    let (meetings, doc, dir) = voice_choice_meeting(cx);
    crate::store::set_test_tauri_store_path(Some(dir.path().join("store")));
    assert!(crate::store::set_auth(Some(serde_json::json!({
        "user_id": "user",
        "secret": { "api_key": "key" },
        "plan": { "upgraded": true }
    }))));
    let library = meetings.read_with(cx, |m, _| m.library.clone().unwrap());
    library
        .write_notes(
            &doc,
            &cap_notes::Document::from_markdown("Personal reminder").to_json(),
        )
        .unwrap();
    let script = cx.update(Sharing::script);
    let prepare = |enabled, transcript, cx: &mut gpui::TestAppContext| {
        meetings.update(cx, |m, _| {
            m.settings.notes.auto_share = enabled;
            m.settings.notes.auto_share_transcript = transcript;
            m.prepare_notes(&doc, &super::GenerateOptions::default(), AutoShare::new(m))
                .unwrap()
        })
    };
    let private = prepare(false, true, cx);
    assert!(private.auto_share.is_none());
    assert!(
        private.body["rawNotesMarkdown"]
            .as_str()
            .unwrap()
            .contains("Personal reminder")
    );
    let settle = |cx: &mut gpui::TestAppContext| {
        for _ in 0..4 {
            cx.run_until_parked();
            assert!(crate::meetings_ui::documents::flush_writer(
                Duration::from_secs(5)
            ));
        }
        cx.run_until_parked();
    };
    let pending = prepare(true, true, cx).auto_share.unwrap();
    meetings.update(cx, |m, cx| {
        m.settings.notes.auto_share = false;
        pending.publish(m, doc.clone(), cx);
    });
    settle(cx);
    assert!(script.calls().is_empty());

    library
        .write_enhanced(
            &doc,
            &cap_notes::Document::from_markdown("Public summary").to_json(),
        )
        .unwrap();
    let queued = prepare(true, true, cx).auto_share.unwrap();
    meetings.update(cx, |m, cx| {
        queued.publish(m, doc.clone(), cx);
        m.settings.notes.auto_share = false;
    });
    settle(cx);
    assert!(script.calls().is_empty());

    for (index, (before, after, at_send)) in [
        (false, false, false),
        (true, false, true),
        (false, true, true),
        (true, true, false),
        (true, true, true),
    ]
    .into_iter()
    .enumerate()
    {
        let prepared = prepare(true, before, cx);
        assert_eq!(prepared.body["rawNotesMarkdown"], "");
        assert!(!prepared.body.to_string().contains("Personal reminder"));
        script.answer_now(Ok(Some(Published {
            id: "cap1".into(),
            share_url: "https://cap.test/s/cap1".into(),
            created: true,
        })));
        meetings.update(cx, |m, cx| {
            m.settings.notes.auto_share_transcript = after;
            prepared.auto_share.unwrap().publish(m, doc.clone(), cx);
            m.settings.notes.auto_share_transcript = at_send;
        });
        settle(cx);
        let calls = script.calls();
        assert_eq!(calls.len(), index + 1);
        let Call::Publish(note) = &calls[index] else {
            panic!("expected a new link")
        };
        assert_eq!(note.transcript.is_some(), before && after && at_send);
        assert!(note.notes_markdown.is_empty());
        let mut meta = library.load(&doc).unwrap();
        let state = ShareState::of(&meta);
        assert!(state.link.is_some());
        assert_eq!(state.include_transcript, before && after && at_send);
        assert!(!state.include_my_notes);
        ShareState::default().store(&mut meta);
        library.save(&meta).unwrap();
    }
    meetings.update(cx, |m, cx| {
        m.set_capabilities_for_tests(super::Capabilities::default(), cx);
    });
    let unsupported = prepare(true, true, cx);
    assert!(unsupported.auto_share.is_none());
    assert!(
        unsupported.body["rawNotesMarkdown"]
            .as_str()
            .unwrap()
            .contains("Personal reminder")
    );
    meetings.update(cx, |m, cx| {
        m.set_capabilities_for_tests(
            super::Capabilities {
                note_sharing: true,
                ..super::Capabilities::default()
            },
            cx,
        );
    });
    std::fs::write(library.transcript_path(&doc).unwrap(), "").unwrap();
    let unspoken = prepare(true, true, cx);
    assert!(unspoken.auto_share.is_none());
    assert!(
        unspoken.body["rawNotesMarkdown"]
            .as_str()
            .unwrap()
            .contains("Personal reminder")
    );
    crate::store::set_test_tauri_store_path(None);
}

fn saved_transcript(
    meetings: &gpui::Entity<super::Meetings>,
    doc: &str,
    cx: &mut gpui::TestAppContext,
) -> Transcript {
    assert!(crate::meetings_ui::documents::flush_writer(
        Duration::from_secs(5)
    ));
    meetings.update(cx, |m, _| m.transcript(doc).unwrap().into_owned())
}

/// Two speaker choices made while the documents writer is still busy both
/// stick (each is applied to the latest names, not the ones read before),
/// and undoing the first takes back only the first.
#[gpui::test]
fn quick_speaker_choices_keep_each_other(cx: &mut gpui::TestAppContext) {
    use cap_diarize::SpeakerId;
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let prompt = |t: &Transcript| t.labelled_for_prompt(usize::MAX, None).text;

    crate::meetings_ui::documents::hold_writer();
    let first = meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Id(2), true, cx)
        })
        .expect("voice 2 was in the notes");
    let second = meetings
        .update(cx, |m, cx| m.set_not_me(&doc, 1, true, cx))
        .expect("voice 1 was the user");
    crate::meetings_ui::documents::release_writer();
    let t = saved_transcript(&meetings, &doc, cx);
    let names = t.names().unwrap();
    assert!(names.is_left_out(SpeakerId(2)), "the first choice stuck");
    assert!(names.is_not_user(SpeakerId(1)) && names.user().is_none());
    assert!(!prompt(&t).contains("Dinner"), "{}", prompt(&t));

    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, first, cx));
    let t = saved_transcript(&meetings, &doc, cx);
    let names = t.names().unwrap();
    assert_eq!(names.left_out(SpeakerId(2)), None, "back to no choice");
    assert!(names.is_not_user(SpeakerId(1)), "the second choice stays");
    assert!(prompt(&t).contains("Dinner"));

    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, second, cx));
    let t = saved_transcript(&meetings, &doc, cx);
    assert_eq!(t.names().unwrap().user(), Some(SpeakerId(1)));
    assert!(!t.names().unwrap().is_not_user(SpeakerId(1)));
}

/// With the call's track left out from its unidentified line, a told-apart
/// voice with no choice of its own follows the track, and "Put this voice
/// back in the notes" on it works; undo puts back exactly what was there.
#[gpui::test]
fn a_voice_put_back_in_beats_its_tracks_choice(cx: &mut gpui::TestAppContext) {
    use cap_diarize::SpeakerId;
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let prompt = |t: &Transcript| t.labelled_for_prompt(usize::MAX, None).text;
    let track = meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Source(Source::Mic), true, cx)
        })
        .expect("the track was in the notes");
    let before = saved_transcript(&meetings, &doc, cx);
    assert!(!prompt(&before).contains("Dinner") && !prompt(&before).contains("budget"));

    let back = meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Id(2), false, cx)
        })
        .expect("putting the voice back changes something");
    let t = saved_transcript(&meetings, &doc, cx);
    assert!(prompt(&t).contains("Dinner") && !prompt(&t).contains("budget"));
    assert_eq!(t.names().unwrap().left_out(SpeakerId(2)), Some(false));

    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, back, cx));
    assert_eq!(saved_transcript(&meetings, &doc, cx), before);
    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, track, cx));
    let t = saved_transcript(&meetings, &doc, cx);
    assert_eq!(
        t.voice_choice(&cap_meetings::transcript::Voice::Source(Source::Mic)),
        None
    );
    assert!(prompt(&t).contains("Dinner") && prompt(&t).contains("budget"));
}

/// After a voice is left out, Ask is sent neither the summary written
/// before (it can quote the voice) nor answers given before, the note
/// offers to update its notes, and new notes bring the summary back.
#[gpui::test]
fn ask_leaves_out_a_summary_and_answers_older_than_the_choice(cx: &mut gpui::TestAppContext) {
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let library = meetings.read_with(cx, |m, _| m.library.clone().unwrap());
    let summary = cap_notes::Document::from_markdown("- Dinner is ready\n- Budget reviewed");
    library.write_enhanced(&doc, &summary.to_json()).unwrap();
    let mut meta = library.load(&doc).unwrap();
    meta.meeting.as_mut().unwrap().has_enhanced = true;
    library.save(&meta).unwrap();
    let turn = |content: &str, left_out: &str| generate::AskTurn {
        role: generate::AskRole::Assistant,
        content: content.into(),
        left_out: left_out.into(),
    };
    let ask = |meetings: &gpui::Entity<super::Meetings>,
               history: &[generate::AskTurn],
               cx: &mut gpui::TestAppContext| {
        meetings
            .update(cx, |m, _| m.ask_request(&doc, "What was said?", history))
            .unwrap()
    };

    let (body, _) = ask(&meetings, &[turn("They said dinner is ready.", "")], cx);
    assert!(body["notesMarkdown"].as_str().unwrap().contains("Dinner"));
    assert_eq!(body["history"].as_array().unwrap().len(), 1);

    meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Id(2), true, cx)
        })
        .unwrap();
    saved_transcript(&meetings, &doc, cx);
    let (body, left_out) = ask(&meetings, &[turn("They said dinner is ready.", "")], cx);
    let sent = body.to_string();
    assert!(
        !sent.contains("Dinner") && !sent.contains("dinner"),
        "{sent}"
    );
    assert!(body["transcript"].as_str().unwrap().contains("budget"));
    assert!(!left_out.is_empty());
    assert!(persist::flag(
        &library.load(&doc).unwrap(),
        persist::NOTES_STALE_KEY
    ));
    // Answers given since are sent again.
    let (body, _) = ask(&meetings, &[turn("The budget is fine.", &left_out)], cx);
    assert_eq!(body["history"].as_array().unwrap().len(), 1);

    // New notes, written with the voice left out, are sent again.
    meetings.update(cx, |m, cx| {
        m.notes.entry(doc.clone()).or_default().markdown = "- Budget reviewed".into();
        m.finish_notes(&doc, Ok(()), false, "default".into(), left_out.clone(), cx)
            .unwrap();
    });
    let (body, _) = ask(&meetings, &[], cx);
    assert!(body["notesMarkdown"].as_str().unwrap().contains("Budget"));
    assert!(!persist::flag(
        &library.load(&doc).unwrap(),
        persist::NOTES_STALE_KEY
    ));
}

#[gpui::test]
fn an_empty_summary_is_not_asked_for_again(cx: &mut gpui::TestAppContext) {
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let library = meetings.read_with(cx, |m, _| m.library.clone().unwrap());
    let title = library.load(&doc).unwrap().title;

    meetings.update(cx, |m, _| m.remember_unwritten(vec![doc.clone()]));
    assert!(
        super::access::unwritten_ids().contains(&doc),
        "it waits for its notes"
    );

    let outcome = meetings.update(cx, |m, cx| {
        let state = m.notes.entry(doc.clone()).or_default();
        state.title = Some("A title with no summary under it".into());
        state.markdown = " \n".into();
        m.finish_notes(&doc, Ok(()), true, "default".into(), String::new(), cx)
    });

    assert!(
        !super::access::unwritten_ids().contains(&doc),
        "nothing resumes it at the next launch"
    );
    let error = outcome.unwrap_err();
    assert!(matches!(error, NotesError::Failed(_)), "{error:?}");
    assert!(!super::notes_retryable(&error));
    assert!(
        super::notes_retryable(&NotesError::Failed("HTTP 500".into())),
        "any other failure still is"
    );
    let meta = library.load(&doc).unwrap();
    assert!(!meta.meeting.as_ref().unwrap().has_enhanced);
    assert_eq!(meta.title, title, "a title alone is not taken");
    let shown = meetings.read_with(cx, |m, _| m.notes.get(&doc).cloned().unwrap());
    assert!(!shown.running);
    assert_eq!(shown.error, Some(error));
}

/// Nemotron's after-Stop labels land on the latest names, on the documents
/// writer: a rename made while it ran stays, and a voice choice made after
/// builds on its labels instead of undoing them.
#[gpui::test]
fn after_stop_labels_keep_edits_made_meanwhile(cx: &mut gpui::TestAppContext) {
    use cap_diarize::{FinalPass, SpeakerId, SpeakerInfo, Track};
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let library = meetings.read_with(cx, |m, _| m.library.clone().unwrap());
    append_jsonl(
        &library.transcript_path(&doc).unwrap(),
        &[LogLine::Upsert {
            utterance: Utterance {
                speaker_id: Some(2),
                ..utterance("m3", Source::Mic, 6_000, "I'll take the notes.")
            },
        }],
    )
    .unwrap();
    let voice = |id: u32, first_ms: u64, is_user: bool| SpeakerInfo {
        id: SpeakerId(id),
        track: Track::Mic,
        first_ms,
        speech_ms: 1_000,
        is_user,
    };
    let late = super::voices::LateResult {
        voices: super::voices::FinalVoices {
            assign: vec![("m3".into(), 3)],
            pass: FinalPass {
                speakers: vec![
                    voice(1, 0, true),
                    voice(2, 4_000, false),
                    voice(3, 6_000, false),
                ],
                user: Some(SpeakerId(1)),
                ..FinalPass::default()
            },
        },
        expect: vec![("m3".into(), Some(2))],
    };

    crate::meetings_ui::documents::hold_writer();
    meetings.update(cx, |m, cx| {
        m.rename_speaker(&doc, super::SpeakerRef::Id(2), "Dana", cx)
    });
    meetings.update(cx, |m, cx| m.apply_late_voices(&doc, late, cx));
    meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Id(3), true, cx)
        })
        .expect("voice 3 was in the notes");
    crate::meetings_ui::documents::release_writer();
    let t = saved_transcript(&meetings, &doc, cx);
    cx.run_until_parked();

    assert_eq!(
        t.get("m3").unwrap().speaker_id,
        Some(3),
        "the late pass moved it"
    );
    assert_eq!(t.label(Source::Mic, None, Some(2), None), "Dana");
    assert!(
        t.label(Source::Mic, None, Some(3), None)
            .starts_with("Person ")
    );
    let names = t.names().unwrap();
    assert!(names.is_left_out(SpeakerId(3)));
    let prompt = t.labelled_for_prompt(usize::MAX, None).text;
    assert!(
        prompt.contains("Dinner") && !prompt.contains("take the notes"),
        "{prompt}"
    );
}

/// A voice left out while the notes were being written: the summary that
/// lands was written with its words, so it is offered for an update and Ask
/// does not use it, whether the choice was saved before the summary or was
/// still queued.
fn left_out_while_notes_are_written(queued: bool, cx: &mut gpui::TestAppContext) {
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let library = meetings.read_with(cx, |m, _| m.library.clone().unwrap());
    // The notes started with nothing left out.
    let started = saved_transcript(&meetings, &doc, cx).left_out_basis();
    if queued {
        crate::meetings_ui::documents::hold_writer();
    }
    meetings
        .update(cx, |m, cx| {
            m.leave_out_speaker(&doc, super::SpeakerRef::Id(2), true, cx)
        })
        .unwrap();
    if !queued {
        saved_transcript(&meetings, &doc, cx);
    }
    meetings.update(cx, |m, cx| {
        m.notes.entry(doc.clone()).or_default().markdown = "- Dinner is ready".into();
        m.finish_notes(&doc, Ok(()), false, "default".into(), started.clone(), cx)
            .unwrap();
    });
    if queued {
        crate::meetings_ui::documents::release_writer();
    }
    saved_transcript(&meetings, &doc, cx);
    cx.run_until_parked();
    let meta = library.load(&doc).unwrap();
    assert!(persist::flag(&meta, persist::NOTES_STALE_KEY));
    let (body, _) = meetings
        .update(cx, |m, _| m.ask_request(&doc, "What was said?", &[]))
        .unwrap();
    assert!(!body.to_string().contains("Dinner"), "{body}");
}

#[gpui::test]
fn a_voice_left_out_while_notes_are_written_leaves_them_stale(cx: &mut gpui::TestAppContext) {
    left_out_while_notes_are_written(false, cx);
}

#[gpui::test]
fn a_voice_left_out_queued_while_notes_land_leaves_them_stale(cx: &mut gpui::TestAppContext) {
    left_out_while_notes_are_written(true, cx);
}

/// A late speaker label lands while an edit to the summary is still queued
/// on the documents writer: the edit is kept and the label applied on top.
#[gpui::test]
fn a_late_label_keeps_a_summary_edit_still_being_saved(cx: &mut gpui::TestAppContext) {
    let (meetings, doc, _dir) = voice_choice_meeting(cx);
    let library = meetings.read_with(cx, |m, _| m.library.clone().unwrap());
    let summary = |markdown: &str| {
        let mut document = cap_notes::Document::from_markdown(markdown);
        for block in &mut document.blocks {
            block.origin = cap_notes::Origin::Generated;
        }
        document.to_json()
    };
    library
        .write_enhanced(&doc, &summary("- Person 2 will send the deck."))
        .unwrap();

    crate::meetings_ui::documents::hold_writer();
    let edited = summary("- Person 2 will send the deck.\n- Book the room for Friday.");
    {
        let (library, doc) = (library.clone(), doc.clone());
        crate::meetings_ui::documents::queue_after_saves(move || {
            library.write_enhanced(&doc, &edited).unwrap();
        });
    }
    meetings.update(cx, |m, cx| {
        m.follow_late_renames(&doc, vec![("Person 2".into(), "Dana".into())], cx)
    });
    crate::meetings_ui::documents::release_writer();
    cx.run_until_parked();

    let saved = library.read_enhanced(&doc).unwrap().unwrap();
    let text = cap_notes::Document::from_json(&saved)
        .unwrap()
        .to_markdown();
    assert!(
        text.contains("Book the room for Friday."),
        "the edit is kept: {text}"
    );
    assert!(
        text.contains("Dana will send the deck."),
        "the label follows: {text}"
    );
    assert!(!text.contains("Person 2"), "{text}");
}

#[test]
fn a_refused_microphone_reads_as_access_off() {
    // What the microphone feed reports when Windows refuses to reopen it
    // after microphone access was turned off in Privacy settings.
    assert!(super::mic_access_denied(
        "BuildStream: A backend-specific error has occurred: Access is denied. (0x80070005)"
    ));
    assert!(!super::mic_access_denied(
        "BuildStream: The requested device is no longer available. For example, it has been unplugged."
    ));
}

#[test]
fn d_a_start_with_no_microphone_goes_ahead_only_once_the_computer_audio_opens() {
    use super::{HealthIssue, MeetingError, no_mic_start};
    let refused = |reason: &str| Err(Some(MeetingError::NoAudioSource(reason.into())));
    assert_eq!(
        no_mic_start(true, Some(Ok(())), "No microphone is connected"),
        Ok(())
    );
    for first in [
        None,
        Some(Err(HealthIssue::DeviceNotOpening)),
        Some(Err(HealthIssue::NoInputDevice)),
        Some(Err(HealthIssue::Failed(
            "Computer audio capture failed: x".into(),
        ))),
    ] {
        assert_eq!(
            no_mic_start(true, first.clone(), "No microphone is connected"),
            refused("No microphone is connected"),
            "{first:?}"
        );
    }
    // Stopped or replaced while it waited: dropped quietly, whatever came.
    assert_eq!(no_mic_start(false, Some(Ok(())), "x"), Err(None));
    assert_eq!(no_mic_start(false, None, "x"), Err(None));
}

#[test]
fn d_a_refused_no_mic_start_takes_away_only_a_note_with_nothing_of_the_person_in_it() {
    use super::discardable;
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    // As the start makes it: an automatic title, nothing else.
    let note = |n: u64| {
        let mut meta = library.create(DocKind::Meeting, Utc::now(), n).unwrap();
        meta.title_is_auto = true;
        library.save(&meta).unwrap();
        meta
    };
    let fresh = note(1);
    assert!(discardable(&library, &fresh.id, &fresh.title));

    let typed = note(2);
    library
        .write_notes(
            &typed.id,
            r#"{"type":"doc","content":[{"text":"Agenda: budget"}]}"#,
        )
        .unwrap();
    assert!(
        !discardable(&library, &typed.id, "Meeting"),
        "notes typed before the refusal are kept"
    );

    let mut renamed = note(3);
    renamed.title = "Budget review".into();
    renamed.title_is_auto = false;
    library.save(&renamed).unwrap();
    assert!(
        !discardable(&library, &renamed.id, "Meeting"),
        "a title the person gave is kept"
    );

    let heard = note(4);
    std::fs::write(library.transcript_path(&heard.id).unwrap(), "{}\n").unwrap();
    assert!(
        !discardable(&library, &heard.id, "Meeting"),
        "a transcript is kept"
    );

    let attached = note(5);
    library
        .add_attachment(&attached.id, "slide.png", b"png")
        .unwrap();
    assert!(
        !discardable(&library, &attached.id, "Meeting"),
        "an attachment is kept"
    );

    assert!(
        !discardable(&library, "not-a-note", ""),
        "what cannot be read is kept"
    );

    // Started from a calendar event: the event's title, which is not the
    // person's, until they change it.
    let mut planned = note(6);
    planned.title = "Planning".into();
    planned.title_is_auto = false;
    library.save(&planned).unwrap();
    assert!(
        discardable(&library, &planned.id, "Planning"),
        "the event's own title is not the person's"
    );
    assert!(
        !discardable(&library, &planned.id, "Standup"),
        "a title other than the one the start gave is kept"
    );
}

#[gpui::test]
fn a_late_no_mic_refusal_is_told_and_lets_automatic_starts_come_again(
    cx: &mut gpui::TestAppContext,
) {
    use cap_meetings::prompt::RecordingState;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let failures = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        let failures = failures.clone();
        cx.subscribe(&meetings, move |_, event: &super::MeetingEvent, _| {
            if let super::MeetingEvent::AutoStartFailed { error } = event {
                failures.borrow_mut().push(error.clone());
            }
        })
    });
    // An automatic start is under way (the planner says so) when the
    // computer's audio never opens.
    meetings.update(cx, |m, cx| {
        let actions = m
            .planner
            .set_recording(m.now_pair(), RecordingState::Starting { event_id: None });
        m.apply_prompt_actions(actions, cx);
        assert_eq!(
            *m.planner.recording(),
            RecordingState::Starting { event_id: None }
        );
        let refused = super::MeetingError::NoAudioSource("No microphone is connected".into());
        m.refuse_late_start(Some(refused), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        failures.borrow().as_slice(),
        &[super::MeetingError::NoAudioSource(
            "No microphone is connected".into()
        )],
        "the refusal is told"
    );
    meetings.read_with(cx, |m, _| {
        assert_eq!(
            *m.planner.recording(),
            RecordingState::Idle,
            "an automatic start can come again"
        );
        assert!(m.recording.is_none());
    });
    // Stopped while it waited: nothing told, the planner idle too.
    meetings.update(cx, |m, cx| {
        let actions = m
            .planner
            .set_recording(m.now_pair(), RecordingState::Starting { event_id: None });
        m.apply_prompt_actions(actions, cx);
        m.refuse_late_start(None, cx);
        assert_eq!(*m.planner.recording(), RecordingState::Idle);
    });
    // Stopped while it waited, and a newer start is under way when the old
    // wait ends: the newer one keeps the planner.
    meetings.update(cx, |m, cx| {
        let newer = RecordingState::Starting {
            event_id: Some("standup".into()),
        };
        let actions = m.planner.set_recording(m.now_pair(), newer.clone());
        m.apply_prompt_actions(actions, cx);
        m.starting_doc = Some("newer-note".into());
        m.refuse_late_start(None, cx);
        assert_eq!(*m.planner.recording(), newer, "the newer start is kept");
        m.starting_doc = None;
    });
    cx.run_until_parked();
    assert_eq!(failures.borrow().len(), 1);
}

#[gpui::test]
fn stopping_during_a_no_mic_wait_settles_session_and_planner_immediately(
    cx: &mut gpui::TestAppContext,
) {
    use cap_meetings::prompt::RecordingState;
    use cap_meetings::session::{SessionState, StopReason};
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    meetings.update(cx, |m, cx| {
        let _ = m.session.start(m.now(), None);
        assert_eq!(m.session.state(), SessionState::Starting);
        let actions = m
            .planner
            .set_recording(m.now_pair(), RecordingState::Starting { event_id: None });
        m.apply_prompt_actions(actions, cx);
        m.starting_doc = Some("waiting-note".into());

        m.stop_recording(StopReason::User, cx);

        assert_eq!(m.session.state(), SessionState::Idle);
        assert_eq!(*m.planner.recording(), RecordingState::Idle);
        assert!(m.starting_doc.is_none());
    });
}

#[gpui::test]
fn a_stale_no_mic_wait_does_not_end_a_later_meetings_stopping_session(
    cx: &mut gpui::TestAppContext,
) {
    use cap_meetings::prompt::RecordingState;
    use cap_meetings::session::{SessionState, StopReason};
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    meetings.update(cx, |m, cx| {
        let _ = m.session.start(m.now(), None);
        let _ = m.session.on_capture_started(m.now());
        m.session_doc = Some("meeting-b".into());
        let actions = m.planner.set_recording(
            m.now_pair(),
            RecordingState::Recording { event_id: None },
        );
        m.apply_prompt_actions(actions, cx);
        let _ = m.session.stop(m.now(), StopReason::User);
        assert_eq!(m.session.state(), SessionState::Stopping);

        m.refuse_late_start(None, cx);

        assert_eq!(m.session.state(), SessionState::Stopping);
        assert_eq!(m.session_doc.as_deref(), Some("meeting-b"));
        assert_eq!(
            *m.planner.recording(),
            RecordingState::Recording { event_id: None }
        );
    });
}

#[gpui::test]
fn stopping_cancels_the_pending_no_mic_wait_task_immediately(cx: &mut gpui::TestAppContext) {
    use cap_meetings::prompt::RecordingState;
    use cap_meetings::session::{SessionState, StopReason};
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let (tx, rx) = flume::unbounded();
    let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    struct DropFlag(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let guard = DropFlag(dropped.clone());
    meetings.update(cx, |m, cx| {
        let _ = m.session.start(m.now(), None);
        let actions = m
            .planner
            .set_recording(m.now_pair(), RecordingState::Starting { event_id: None });
        m.apply_prompt_actions(actions, cx);
        m.wait_for_first_open(
            super::NoMicWait {
                doc_id: "waiting-note".into(),
                created: false,
                start_title: String::new(),
                restore_mic: None,
                first_open: rx,
                refused_reason: "No microphone is connected".into(),
            },
            move |_, _, _| {
                drop(guard);
                panic!("cancelled no-mic start must not run");
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));

    meetings.update(cx, |m, cx| {
        m.stop_recording(StopReason::User, cx);
        assert_eq!(m.session.state(), SessionState::Idle);
        assert_eq!(*m.planner.recording(), RecordingState::Idle);
        assert!(m.starting_doc.is_none());
        assert!(m.pending_first_open.is_none());
    });
    cx.run_until_parked();
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    assert!(tx.send(Ok(())).is_err());
}

#[gpui::test]
fn a_no_mic_wait_runs_the_start_once_computer_audio_opens(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let (tx, rx) = flume::unbounded();
    let ran = std::rc::Rc::new(std::cell::RefCell::new(None));
    let ran_clone = ran.clone();
    meetings.update(cx, |m, cx| {
        m.wait_for_first_open(
            super::NoMicWait {
                doc_id: "opened-note".into(),
                created: false,
                start_title: String::new(),
                restore_mic: Some((Some("prev".into()), Some("ours".into()))),
                first_open: rx,
                refused_reason: "No microphone is connected".into(),
            },
            move |_, restore_mic, _| {
                *ran_clone.borrow_mut() = Some(restore_mic);
            },
            cx,
        );
    });
    tx.send(Ok(())).unwrap();
    cx.run_until_parked();
    assert_eq!(
        *ran.borrow(),
        Some(Some((Some("prev".into()), Some("ours".into()))))
    );
    meetings.read_with(cx, |m, _| {
        assert!(m.starting_doc.is_none());
        assert!(m.pending_first_open.is_none());
    });
}

#[gpui::test]
fn stopping_while_idle_still_cancels_a_stray_pending_no_mic_wait(cx: &mut gpui::TestAppContext) {
    use cap_meetings::session::{SessionState, StopReason};
    let dir = tempfile::tempdir().unwrap();
    let mut settings = cap_meetings::settings::MeetingSettings::default();
    settings.enabled = true;
    let meetings = cx
        .update(|cx| super::Meetings::install_for_tests(settings, dir.path().join("calendar"), cx));
    let (tx, rx) = flume::unbounded();
    meetings.update(cx, |m, cx| {
        assert_eq!(m.session.state(), SessionState::Idle);
        m.wait_for_first_open(
            super::NoMicWait {
                doc_id: "stray-note".into(),
                created: false,
                start_title: String::new(),
                restore_mic: None,
                first_open: rx,
                refused_reason: "No microphone is connected".into(),
            },
            |_, _, _| panic!("cancelled stray wait must not run"),
            cx,
        );
    });
    cx.run_until_parked();
    meetings.update(cx, |m, cx| {
        m.stop_recording(StopReason::User, cx);
        assert!(m.starting_doc.is_none());
        assert!(m.pending_first_open.is_none());
    });
    cx.run_until_parked();
    assert!(tx.send(Ok(())).is_err());
}

#[test]
fn a_meeting_link_names_the_call_app_it_opens_in() {
    use cap_calendar::link::Provider;
    assert_eq!(super::link_call_app(Provider::Zoom), Some("zoom"));
    assert_eq!(super::link_call_app(Provider::Teams), Some("teams"));
    assert_eq!(
        super::link_call_app(Provider::GoogleMeet),
        Some("google-meet")
    );
    assert_eq!(super::link_call_app(Provider::GoToMeeting), Some("goto"));
    assert_eq!(super::link_call_app(Provider::Other), None);
    for provider in Provider::ALL {
        if let Some(id) = super::link_call_app(provider) {
            let app = cap_meetings::apps::app_by_id(id).unwrap();
            assert_ne!(
                app.kind,
                cap_meetings::apps::AppKind::Browser,
                "{provider:?}"
            );
        }
    }
}

/// "Join and take notes" (the accept that opened the meeting's link) marks
/// the meeting it starts as joining its call; a plain accept, an automatic
/// start and a detected call do not.
#[gpui::test]
fn join_and_take_notes_starts_a_meeting_joining_its_call(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            dir.path().join("calendar"),
            cx,
        )
    });
    let scheduled = cap_meetings::prompt::RecordSource::Scheduled {
        event_id: "planning".into(),
    };
    let detected = cap_meetings::prompt::RecordSource::DetectedCall {
        app_id: "zoom".into(),
        event_id: Some("planning".into()),
    };
    meetings.update(cx, |m, _| {
        assert!(!m.origin_for(&scheduled).joining);
        m.accepting = true;
        assert!(!m.origin_for(&scheduled).joining);
        m.accepting_join = true;
        assert!(m.origin_for(&scheduled).joining);
        assert!(!m.origin_for(&detected).joining);
        m.accepting = false;
        assert!(!m.origin_for(&scheduled).joining);
    });
}

/// A finished meeting's count of voices follows the transcript's edits (a
/// voice left out, labels moved after Stop), so the notes list stays right.
#[test]
fn a_finished_meetings_voice_count_follows_its_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 5).unwrap();
    let mut meeting = MeetingDetails {
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    };
    meeting.set_speaker_count(1);
    meta.meeting = Some(meeting);
    library.save(&meta).unwrap();
    let mut transcript = Transcript::new();
    transcript.upsert(utterance("m1", Source::Mic, 0, "Morning."));
    transcript.upsert(utterance("s1", Source::System, 1_000, "Hi there."));

    assert!(persist::follow_left_out(&library, &meta.id, &transcript));
    let count = |library: &Library| {
        library
            .load(&meta.id)
            .unwrap()
            .meeting
            .and_then(|m| m.speaker_count())
    };
    assert_eq!(count(&library), Some(2));
    assert!(
        !persist::follow_left_out(&library, &meta.id, &transcript),
        "nothing changed"
    );

    // still recording: the stop saves the count
    let mut live = library.create(DocKind::Meeting, Utc::now(), 6).unwrap();
    live.meeting = Some(MeetingDetails::default());
    library.save(&live).unwrap();
    assert!(!persist::follow_left_out(&library, &live.id, &transcript));
    assert_eq!(
        library.load(&live.id).unwrap().meeting.unwrap().speaker_count(),
        None
    );
}

/// Lines of a finished meeting deleted or moved to another voice: its count
/// of voices follows once the edit is written.
#[test]
fn a_finished_meetings_voice_count_follows_line_edits() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 7).unwrap();
    let mut meeting = MeetingDetails {
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    };
    meeting.set_speaker_count(2);
    meta.meeting = Some(meeting);
    library.save(&meta).unwrap();
    let mut transcript = Transcript::new();
    transcript.upsert(utterance("m1", Source::Mic, 0, "Morning."));
    transcript.upsert(utterance("s1", Source::System, 1_000, "Hi there."));
    assert!(!persist::follow_speakers(&library, &meta.id, &transcript));

    transcript.apply(LogLine::Delete {
        ids: vec!["s1".into()],
    });
    assert!(persist::follow_speakers(&library, &meta.id, &transcript));
    let count = library
        .load(&meta.id)
        .unwrap()
        .meeting
        .and_then(|m| m.speaker_count());
    assert_eq!(count, Some(1));
}

/// Through the app: deleting the only line of a finished meeting's second
/// voice is written on the documents writer first, and the count of voices
/// that follows reads it there (same writer, after the edit), then the notes
/// list is told.
#[gpui::test]
fn deleting_a_voices_lines_updates_the_notes_lists_count(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            dir.path().join("calendar"),
            cx,
        )
    });
    let library = Library::open(dir.path().join("documents")).unwrap();
    let mut meta = library.create(DocKind::Meeting, Utc::now(), 8).unwrap();
    let mut meeting = MeetingDetails {
        started_at: Some(Utc::now()),
        ended_at: Some(Utc::now()),
        ..MeetingDetails::default()
    };
    meeting.set_speaker_count(2);
    meta.meeting = Some(meeting);
    library.save(&meta).unwrap();
    append_jsonl(
        &library.transcript_path(&meta.id).unwrap(),
        &[
            LogLine::Upsert {
                utterance: utterance("m1", Source::Mic, 0, "Morning."),
            },
            LogLine::Upsert {
                utterance: utterance("s1", Source::System, 2_000, "Hi there."),
            },
        ],
    )
    .unwrap();
    let doc = meta.id.clone();
    meetings.update(cx, |m, _| m.library = Some(library.clone()));
    let told = std::rc::Rc::new(std::cell::Cell::new(false));
    let _subscription = cx.update(|cx| {
        let told = told.clone();
        cx.subscribe(&meetings, move |_, event: &super::MeetingEvent, _| {
            if matches!(event, super::MeetingEvent::LibraryChanged) {
                told.set(true);
            }
        })
    });

    // one action editing several lines queues one recount, behind its edits
    meetings.update(cx, |m, cx| {
        m.delete_utterances(&doc, vec!["s1".into()], cx);
        m.delete_utterances(&doc, vec!["s1".into()], cx);
        assert_eq!(m.speaker_recounts.len(), 1);
    });
    cx.run_until_parked();
    assert!(crate::meetings_ui::documents::flush_writer(
        Duration::from_secs(5)
    ));
    cx.run_until_parked();

    let count = library
        .load(&doc)
        .unwrap()
        .meeting
        .and_then(|m| m.speaker_count());
    assert_eq!(count, Some(1));
    assert!(told.get(), "the notes list hears the count changed");
}

#[gpui::test]
async fn generate_notes_returns_busy_when_already_running(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            dir.path().join("calendar"),
            cx,
        )
    });
    meetings.update(cx, |m, _| {
        m.notes.insert(
            "doc-busy".into(),
            super::NotesState {
                running: true,
                markdown: "partial".into(),
                ..super::NotesState::default()
            },
        );
    });
    let task = meetings.update(cx, |m, cx| {
        m.generate_notes("doc-busy", super::GenerateOptions::default(), cx)
    });
    assert_eq!(task.await, Err(NotesError::Busy));
    meetings.read_with(cx, |m, _| {
        let state = m.notes_state("doc-busy").expect("running state kept");
        assert!(state.running);
        assert_eq!(state.markdown, "partial");
        assert_eq!(state.error, None);
    });
}

static DEBUG_ACCESS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct DebugAccessGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Option<(super::access::AiAccess, bool)>,
}

impl DebugAccessGuard {
    fn ready() -> Self {
        let lock = DEBUG_ACCESS_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = super::access::debug_access();
        super::access::set_debug_access(Some((super::access::AiAccess::Ready, false)));
        Self {
            _lock: lock,
            previous,
        }
    }
}

impl Drop for DebugAccessGuard {
    fn drop(&mut self) {
        super::access::set_debug_access(self.previous);
    }
}

#[gpui::test]
fn auto_notes_for_while_running_does_not_block_cancel_notes(cx: &mut gpui::TestAppContext) {
    let _access = DebugAccessGuard::ready();
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            dir.path().join("calendar"),
            cx,
        )
    });
    meetings.update(cx, |m, cx| {
        m.library = Some(library);
        m.notes.insert(
            "doc-pane".into(),
            super::NotesState {
                running: true,
                ..super::NotesState::default()
            },
        );
        m.auto_notes_for("doc-pane".into(), cx);
        assert!(
            !m.auto_notes.contains_key("doc-pane"),
            "auto_notes_for must not insert a zombie task while pane generation is running"
        );
        m.cancel_notes("doc-pane", false, cx);
        assert!(
            !m.notes_state("doc-pane").is_some_and(|s| s.running),
            "cancel_notes must clear running after auto_notes_for ran during pane generation"
        );
    });
}

#[gpui::test]
fn failed_auto_notes_prepare_does_not_block_later_cancel_notes(cx: &mut gpui::TestAppContext) {
    let _access = DebugAccessGuard::ready();
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("documents")).unwrap();
    let meetings = cx.update(|cx| {
        super::Meetings::install_for_tests(
            cap_meetings::settings::MeetingSettings::default(),
            dir.path().join("calendar"),
            cx,
        )
    });
    meetings.update(cx, |m, cx| {
        m.library = Some(library);
        m.auto_notes_for("doc-missing".into(), cx);
        assert!(
            !m.auto_notes.contains_key("doc-missing"),
            "a missing document must not queue automatic notes"
        );
        assert!(m.notes_state("doc-missing").is_none());
        m.write_notes_now("doc-missing", cx);
        assert!(
            m.notes_state("doc-missing")
                .is_some_and(|s| !s.running && s.error.is_some()),
            "failed prepare_notes records an error without running"
        );
        assert!(
            !m.auto_notes.contains_key("doc-missing"),
            "failed prepare_notes in write_notes_now must not leave a zombie auto_notes entry"
        );
        m.update_notes("doc-missing", cx);
        assert!(
            !m.auto_notes.contains_key("doc-missing"),
            "failed prepare_notes in update_notes must not leave a zombie auto_notes entry"
        );
        m.notes.insert(
            "doc-missing".into(),
            super::NotesState {
                running: true,
                ..super::NotesState::default()
            },
        );
        m.cancel_notes("doc-missing", false, cx);
        assert!(
            !m.notes_state("doc-missing").is_some_and(|s| s.running),
            "cancel_notes must clear running for a later manual generation"
        );
    });
}
