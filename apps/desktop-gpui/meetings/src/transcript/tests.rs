use super::*;

fn utt(id: &str, source: Source, start: u64, end: u64, text: &str, is_final: bool) -> Utterance {
    Utterance {
        id: id.into(),
        source,
        speaker: None,
        speaker_id: None,
        start_ms: start,
        end_ms: end,
        text: text.into(),
        is_final,
        words: Vec::new(),
    }
}

fn ids(t: &Transcript) -> Vec<&str> {
    t.utterances().iter().map(|u| u.id.as_str()).collect()
}

#[test]
fn upsert_keeps_order_and_finals_replace_partials() {
    let mut t = Transcript::new();
    assert!(t.upsert(utt("b", Source::System, 2_000, 3_000, "hello", false)));
    assert!(t.upsert(utt("a", Source::Mic, 1_000, 1_500, "hi", true)));
    assert!(t.upsert(utt("c", Source::Mic, 2_000, 2_500, "same start", true)));
    assert_eq!(ids(&t), vec!["a", "c", "b"]);
    assert!(t.upsert(utt("b", Source::System, 1_900, 3_100, "hello there", true)));
    assert_eq!(ids(&t), vec!["a", "b", "c"]);
    assert!(!t.upsert(utt(
        "b",
        Source::System,
        1_900,
        3_100,
        "late partial",
        false
    )));
    assert_eq!(t.get("b").unwrap().text, "hello there");
    assert!(!t.upsert(utt("", Source::Mic, 0, 1, "no id", true)));
    assert!(t.upsert(utt(
        "bad",
        Source::Mic,
        5_000,
        4_000,
        "end before start",
        true
    )));
    assert_eq!(t.get("bad").unwrap().end_ms, 5_000);
}

#[test]
fn retract_remove_rename_and_labels() {
    let mut t = Transcript::new();
    t.upsert(utt("p1", Source::Mic, 0, 100, "par", false));
    t.upsert(utt("p2", Source::System, 0, 100, "tial", false));
    t.upsert(utt("f1", Source::System, 200, 300, "final", true));
    assert_eq!(t.retract_partials(Source::Mic), 1);
    assert_eq!(ids(&t), vec!["p2", "f1"]);
    assert_eq!(t.remove(&["p2", "missing"]), 1);
    let mut u = utt("s1", Source::System, 400, 500, "named", true);
    u.speaker = Some("Speaker 1".into());
    t.upsert(u);
    assert_eq!(t.rename_speaker("Speaker 1", "Dana"), 1);
    assert_eq!(t.get("s1").unwrap().speaker.as_deref(), Some("Dana"));
    t.set_speaker_label_for_source(Source::System, Some("  Acme team ".into()));
    assert_eq!(t.label(Source::System, None, None, None), "Acme team");
    assert_eq!(t.label(Source::System, Some("Dana"), None, None), "Dana");
    assert_eq!(t.label(Source::Mic, None, None, None), "You");
    assert_eq!(t.label(Source::Mic, None, None, Some("Richie")), "Richie");
    t.set_speaker_label_for_source(Source::System, Some("   ".into()));
    assert_eq!(t.label(Source::System, None, None, None), "Others");
}

#[test]
fn lookups_by_time() {
    let mut t = Transcript::new();
    t.upsert(utt("a", Source::Mic, 1_000, 2_000, "a", true));
    t.upsert(utt("b", Source::System, 1_500, 4_000, "b", true));
    t.upsert(utt("c", Source::Mic, 5_000, 6_000, "c", true));
    assert_eq!(t.utterance_at(500).map(|u| u.id.as_str()), None);
    assert_eq!(t.utterance_at(1_800).map(|u| u.id.as_str()), Some("b"));
    assert_eq!(t.utterance_at(1_200).map(|u| u.id.as_str()), Some("a"));
    assert_eq!(t.utterance_at(4_500).map(|u| u.id.as_str()), Some("b"));
    assert_eq!(t.utterance_at(10_000).map(|u| u.id.as_str()), Some("c"));
    let in_range: Vec<&str> = t.range(3_000, 5_500).map(|u| u.id.as_str()).collect();
    assert_eq!(in_range, vec!["b", "c"]);
}

#[test]
fn turns_merge_same_speaker_within_gap_only() {
    let mut t = Transcript::new();
    t.upsert(utt("1", Source::Mic, 0, 1_000, "Hello", true));
    t.upsert(utt("2", Source::Mic, 2_500, 3_000, "there.", true));
    t.upsert(utt("3", Source::Mic, 5_000, 6_000, "New turn.", true));
    t.upsert(utt("4", Source::System, 6_500, 7_000, "Hi!", true));
    t.upsert(utt("5", Source::Mic, 7_200, 7_500, "Back to me.", true));
    let mut a = utt("6", Source::System, 7_600, 8_000, "Alice here", true);
    a.speaker = Some("Alice".into());
    t.upsert(a);
    let mut b = utt("7", Source::System, 8_100, 8_500, "Bob here", true);
    b.speaker = Some("Bob".into());
    t.upsert(b);
    t.upsert(utt("8", Source::System, 8_600, 8_700, "   ", true));
    let turns = t.turns();
    let texts: Vec<&str> = turns.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "Hello there.",
            "New turn.",
            "Hi!",
            "Back to me.",
            "Alice here",
            "Bob here"
        ]
    );
    assert_eq!(turns[0].utterance_ids, vec!["1", "2"]);
    assert_eq!(turns[0].end_ms, 3_000);
}

#[test]
fn minute_groups_split_on_minute_boundaries() {
    let mut t = Transcript::new();
    t.upsert(utt("1", Source::Mic, 10_000, 11_000, "one", true));
    t.upsert(utt("2", Source::System, 59_000, 61_000, "two", true));
    t.upsert(utt("3", Source::Mic, 61_500, 62_000, "three", true));
    t.upsert(utt("4", Source::Mic, 185_000, 186_000, "four", true));
    let groups = t.minute_groups();
    let shape: Vec<(u64, usize)> = groups.iter().map(|g| (g.minute, g.turns.len())).collect();
    assert_eq!(shape, vec![(0, 2), (1, 1), (3, 1)]);
}

#[test]
fn plain_text_export() {
    let mut t = Transcript::new();
    t.upsert(utt("1", Source::Mic, 0, 1_000, "Morning all.", true));
    t.upsert(utt("2", Source::System, 65_000, 66_000, "Morning!", true));
    t.upsert(utt(
        "3",
        Source::System,
        3_700_000,
        3_701_000,
        "Wrapping up.",
        true,
    ));
    let header = Header {
        title: "Weekly sync".into(),
        date: Some("12 Nov 2026".into()),
        participants: vec!["Richie".into(), " ".into(), "Dana".into()],
        self_name: Some("Richie".into()),
    };
    assert_eq!(
        t.to_plain_text(&header),
        "Weekly sync\n12 Nov 2026\nParticipants: Richie, Dana\n\n[00:00] Richie: Morning all.\n[01:05] Others: Morning!\n[1:01:40] Others: Wrapping up.\n"
    );
    assert_eq!(
        t.to_plain_text(&Header::default()),
        "[00:00] You: Morning all.\n[01:05] Others: Morning!\n[1:01:40] Others: Wrapping up.\n"
    );
}

#[test]
fn prompt_budget_keeps_most_recent_text() {
    let mut t = Transcript::new();
    for i in 0..20u64 {
        let source = if i % 2 == 0 {
            Source::Mic
        } else {
            Source::System
        };
        t.upsert(utt(
            &format!("u{i}"),
            source,
            i * 10_000,
            i * 10_000 + 1_000,
            &format!("line number {i} with some words"),
            true,
        ));
    }
    let full = t.labelled_for_prompt(usize::MAX, None);
    assert!(!full.truncated);
    assert!(full.text.starts_with("You: line number 0"));
    assert!(
        full.text
            .ends_with("Others: line number 19 with some words")
    );

    let budget = 120;
    let cut = t.labelled_for_prompt(budget, Some("Richie"));
    assert!(cut.truncated);
    assert!(cut.text.chars().count() <= budget, "{}", cut.text);
    assert!(cut.text.ends_with("Others: line number 19 with some words"));
    assert!(cut.text.starts_with('\u{2026}'));
    assert!(!cut.text.contains("number 0 "));

    let tiny = t.labelled_for_prompt(1, None);
    assert!(tiny.truncated);
    assert!(tiny.text.is_empty());
    assert_eq!(Transcript::new().labelled_for_prompt(0, None).text, "");
}

#[test]
fn a_meeting_too_long_for_the_prompt_keeps_its_start_and_end() {
    let mut t = Transcript::new();
    for i in 0..1_000u64 {
        t.upsert(utt(
            &format!("u{i}"),
            if i % 2 == 0 {
                Source::Mic
            } else {
                Source::System
            },
            i * 10_000,
            i * 10_000 + 1_000,
            &format!("line number {i} with some words"),
            true,
        ));
    }
    let full = t.labelled_for_prompt(usize::MAX, None);
    let budget = full.text.chars().count() / 3;
    let cut = t.labelled_for_prompt(budget, None);
    assert!(cut.truncated);
    assert!(cut.text.chars().count() <= budget);
    let lines: Vec<&str> = cut.text.lines().collect();
    assert_eq!(lines[0], "You: line number 0 with some words");
    assert_eq!(
        *lines.last().unwrap(),
        "Others: line number 999 with some words"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|l| **l == super::MIDDLE_LEFT_OUT)
            .count(),
        1
    );
    let marker = lines
        .iter()
        .position(|l| *l == super::MIDDLE_LEFT_OUT)
        .unwrap();
    // Whole lines on both sides, about half the room each.
    assert!(lines.iter().all(|l| *l == super::MIDDLE_LEFT_OUT
        || l.starts_with("You: line number ")
        || l.starts_with("Others: line number ")));
    let start: usize = lines[..marker].iter().map(|l| l.len() + 1).sum();
    let end: usize = lines[marker + 1..].iter().map(|l| l.len() + 1).sum();
    assert!(start.abs_diff(end) < 100, "start {start} end {end}");
    assert!(!cut.text.contains("line number 500 "));

    // Just over the budget: still whole lines, nothing invented.
    let near = t.labelled_for_prompt(full.text.chars().count() - 1, None);
    assert!(near.truncated);
    assert!(near.text.contains(super::MIDDLE_LEFT_OUT));
    assert!(near.text.starts_with("You: line number 0 "));
    assert!(near.text.ends_with("line number 999 with some words"));

    // Within the budget nothing changes.
    let exact = t.labelled_for_prompt(full.text.chars().count(), None);
    assert!(!exact.truncated);
    assert_eq!(exact.text, full.text);
}

#[test]
fn search_is_case_insensitive_with_snippets() {
    let mut t = Transcript::new();
    t.upsert(utt(
        "1",
        Source::Mic,
        0,
        1_000,
        "We should ship the Ölfeld release on Friday",
        true,
    ));
    t.upsert(utt("2", Source::System, 2_000, 3_000, "Nothing here", true));
    let hits = t.search("ÖLFELD release");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].utterance_id, "1");
    let (start, end) = hits[0].byte_range;
    assert_eq!(&t.get("1").unwrap().text[start..end], "Ölfeld release");
    assert!(hits[0].snippet.contains("Ölfeld release"));
    assert!(t.search("   ").is_empty());
    assert!(t.search("absent").is_empty());
}

#[test]
fn stats_cover_sources() {
    let mut t = Transcript::new();
    t.upsert(utt("1", Source::Mic, 0, 1_000, "abc", true));
    t.upsert(utt("2", Source::System, 2_000, 4_500, "défg", true));
    let stats = t.stats();
    assert_eq!(stats.utterances, 2);
    assert_eq!(stats.total_chars, 7);
    assert_eq!(stats.mic_speech_ms, 1_000);
    assert_eq!(stats.system_speech_ms, 2_500);
    assert_eq!(stats.last_speech_end_ms, Some(4_500));
}

#[test]
fn echo_suppression_removes_loudspeaker_duplicates() {
    let mut t = Transcript::new();
    t.upsert(utt(
        "far1",
        Source::System,
        10_000,
        14_000,
        "So the plan is to launch on Tuesday, right?",
        true,
    ));
    t.upsert(utt(
        "echo1",
        Source::Mic,
        10_400,
        14_200,
        "so the plan is to launch Tuesday right",
        true,
    ));
    t.upsert(utt(
        "me1",
        Source::Mic,
        15_000,
        16_000,
        "Yes, Tuesday works for me.",
        true,
    ));
    t.upsert(utt("far2", Source::System, 20_000, 21_000, "Great.", true));
    t.upsert(utt(
        "long",
        Source::Mic,
        20_200,
        25_000,
        "Great. Also I wanted to raise the budget question before we finish today",
        true,
    ));
    t.upsert(utt(
        "far3",
        Source::System,
        30_000,
        31_000,
        "Can you hear me",
        true,
    ));
    t.upsert(utt(
        "late",
        Source::Mic,
        40_000,
        41_000,
        "can you hear me",
        true,
    ));
    t.upsert(utt(
        "far4a",
        Source::System,
        50_000,
        51_000,
        "First half of",
        true,
    ));
    t.upsert(utt(
        "far4b",
        Source::System,
        51_100,
        52_000,
        "a split sentence",
        true,
    ));
    t.upsert(utt(
        "echo2",
        Source::Mic,
        50_500,
        52_400,
        "first half of a split sentence",
        true,
    ));
    t.upsert(utt(
        "reordered",
        Source::Mic,
        30_000,
        31_000,
        "me hear you can",
        true,
    ));
    let removed = t.suppress_echo(&EchoConfig::default());
    assert_eq!(removed, vec!["echo1".to_string(), "echo2".to_string()]);
    assert!(t.get("me1").is_some());
    assert!(t.get("long").is_some());
    assert!(t.get("late").is_some());
    assert!(t.get("reordered").is_some());
    assert!(t.suppress_echo(&EchoConfig::default()).is_empty());
}

fn timed(id: &str, source: Source, start: u64, text: &str, word_ms: u64) -> Utterance {
    let words: Vec<Word> = text
        .split_whitespace()
        .enumerate()
        .map(|(i, w)| Word {
            text: w.into(),
            start_ms: start + i as u64 * word_ms,
            end_ms: start + (i as u64 + 1) * word_ms,
        })
        .collect();
    let end = words.last().map_or(start, |w| w.end_ms);
    Utterance {
        words,
        ..utt(id, source, start, end, text, true)
    }
}

#[test]
fn an_echo_and_a_reply_can_share_one_microphone_line() {
    for prefix in [true, false] {
        let mut t = Transcript::new();
        let (call_start, mic_text, reply_start) = if prefix {
            (10_120, "Can you hear us? Yes, clearly.", 10_800)
        } else {
            (10_520, "Yes, clearly. Can you hear us?", 10_000)
        };
        let call = timed("call", Source::System, call_start, "Can you hear us?", 200);
        t.upsert(call.clone());
        let mut mic = timed("mic", Source::Mic, 10_000, mic_text, 200);
        mic.speaker_id = Some(4);
        mic.speaker = Some("Drew".to_string());
        t.upsert(mic);
        let report = t.suppress_echo_report(&EchoConfig::default());
        assert_eq!(report.trimmed.len(), 1);
        assert!(report.heard && report.removed.is_empty());
        let reply = t.get("mic").unwrap();
        assert_eq!(reply.text, "Yes, clearly.");
        assert_eq!(reply.start_ms, reply_start);
        assert_eq!(reply.end_ms, reply_start + 400);
        assert_eq!(reply.words.len(), 2);
        assert_eq!(reply.speaker.as_deref(), Some("Drew"));
        assert_eq!(reply.speaker_id, Some(4));
        assert_eq!(t.get("call"), Some(&call));
        assert_eq!(t.utterances()[0].id, if prefix { "call" } else { "mic" });
        assert_eq!(
            t.suppress_echo_report(&EchoConfig::default()),
            EchoReport::default()
        );
    }
}

#[test]
fn alternate_affirmatives_need_four_more_simultaneous_matching_words() {
    for (call, mic, trim) in [
        (
            "Yes, is the screen visible?",
            "Yeah, is the screen visible? It is.",
            true,
        ),
        (
            "Yes, is the screen visible?",
            "No, is the screen visible? It is.",
            false,
        ),
        ("Yes, is it visible?", "Yeah, is it visible? It is.", false),
    ] {
        let mut t = Transcript::new();
        t.upsert(timed("far", Source::System, 5_000, call, 180));
        t.upsert(timed("mic", Source::Mic, 5_040, mic, 180));
        let report = t.suppress_echo_report(&EchoConfig::default());
        assert_eq!(!report.trimmed.is_empty(), trim);
        assert_eq!(
            t.get("mic").unwrap().text,
            if trim { "It is." } else { mic }
        );
    }
}

#[test]
fn an_echo_does_not_swallow_a_one_word_reply() {
    let mut t = Transcript::new();
    t.upsert(timed(
        "far",
        Source::System,
        5_000,
        "Can we confirm the launch date?",
        250,
    ));
    t.upsert(timed(
        "mic",
        Source::Mic,
        5_040,
        "Can we confirm the launch date? No.",
        250,
    ));
    let report = t.suppress_echo_report(&EchoConfig::default());
    assert_eq!(report.trimmed.len(), 1);
    assert_eq!(t.get("mic").unwrap().text, "No.");
}

#[test]
fn do_not_trim_a_read_back_a_partial_or_an_edited_line() {
    let call = timed("call", Source::System, 10_000, "Can you hear us?", 250);
    let mic = timed(
        "mic",
        Source::Mic,
        10_000,
        "Can you hear us? We are here too.",
        250,
    );
    for (a, b) in [
        (
            call.clone(),
            timed("mic", Source::Mic, 11_100, &mic.text, 250),
        ),
        (
            Utterance {
                is_final: false,
                ..call.clone()
            },
            mic.clone(),
        ),
        (
            call.clone(),
            Utterance {
                is_final: false,
                ..mic.clone()
            },
        ),
        (
            call.clone(),
            Utterance {
                text: "I fixed this line.".to_string(),
                ..mic.clone()
            },
        ),
        (
            call.clone(),
            Utterance {
                words: vec![],
                ..mic.clone()
            },
        ),
        (
            timed("call", Source::System, 10_000, "Can you hear him?", 250),
            mic.clone(),
        ),
    ] {
        let mut t = Transcript::new();
        t.upsert(a);
        t.upsert(b.clone());
        assert_eq!(
            t.suppress_echo_report(&EchoConfig::default()),
            EchoReport::default()
        );
        assert_eq!(t.get("mic"), Some(&b));
    }
}

#[test]
fn stale_word_times_do_not_delete_edited_text_as_a_whole_echo() {
    for edited in [Source::Mic, Source::System] {
        let mut t = Transcript::new();
        for (id, source, text) in [
            ("mic", Source::Mic, "Can you hear us? No."),
            ("call", Source::System, "Can you hear us?"),
        ] {
            let mut line = timed(id, source, 10_000, text, 250);
            if source == edited {
                line.text = "Keep the correction.".to_string();
            }
            t.upsert(line);
        }
        let before = t.clone();
        assert_eq!(
            t.suppress_echo_report(&EchoConfig::default()),
            EchoReport::default()
        );
        assert_eq!(t, before);
    }
}

#[test]
fn replaying_a_trim_never_restores_an_old_cloud_result() {
    let mut t = Transcript::new();
    let call = timed("call", Source::System, 10_000, "Can you hear us?", 250);
    let mic = timed(
        "mic",
        Source::Mic,
        10_040,
        "Can you hear us? Yes, hello.",
        250,
    );
    t.upsert(call);
    t.upsert(mic);
    let original = t.clone();
    let trim = t
        .suppress_echo_report(&EchoConfig::default())
        .trimmed
        .pop()
        .unwrap();
    let encoded = serde_json::to_string(&trim).unwrap();
    let mut replay = original.clone();
    replay.apply(parse_line(&encoded).unwrap());
    assert_eq!(replay.utterances(), t.utterances());
    replay.apply(trim.clone());
    assert_eq!(replay.utterances(), t.utterances());
    let mut renamed = original.clone();
    let mut mine = renamed.get("mic").unwrap().clone();
    mine.speaker = Some("Sam".to_string());
    mine.speaker_id = Some(18);
    renamed.upsert(mine);
    renamed.apply(trim.clone());
    let reply = renamed.get("mic").unwrap();
    assert_eq!(reply.text, "Yes, hello.");
    assert_eq!(reply.speaker.as_deref(), Some("Sam"));
    assert_eq!(reply.speaker_id, Some(18));
    let mut newer = original;
    let replacement = timed("mic", Source::Mic, 11_120, "Yes, I can hear you!", 220);
    newer.upsert(replacement.clone());
    newer.apply(trim.clone());
    assert_eq!(newer.get("mic"), Some(&replacement));
    newer.remove(&["mic"]);
    newer.apply(trim);
    assert!(newer.get("mic").is_none());
}

fn line_with_pause() -> Utterance {
    let mut line = timed("original", Source::Mic, 0, "Start end.", 200);
    line.words[1].start_ms = 5_000;
    line.words[1].end_ms = 5_200;
    line.end_ms = 5_200;
    line
}

#[test]
fn repaired_words_land_in_their_pauses_across_views_and_log_replay() {
    let mut t = Transcript::new();
    t.upsert(line_with_pause());
    t.upsert(timed("later", Source::Mic, 2_600, "then this", 400));
    t.upsert(timed("reply", Source::System, 1_400, "Right.", 300));
    t.upsert(timed("earlier", Source::Mic, 500, "with this", 300));

    let mut loaded = Transcript::new();
    for entry in t.to_log_lines() {
        loaded.apply(entry);
    }
    assert_eq!(loaded, t);
    let turns = loaded.turns();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].utterance_ids, ["original", "earlier", "later"]);
    assert_eq!(turns[1].utterance_ids, ["reply"]);
    assert_eq!(turns[0].text, "Start with this then this end.");
    assert_eq!((turns[0].start_ms, turns[0].end_ms), (0, 5_200));
    assert_eq!(loaded.minute_groups()[0].turns, turns);
    assert_eq!(
        loaded.to_plain_text(&Header::default()),
        "[00:00] You: Start with this then this end.\n[00:01] Others: Right.\n"
    );
    assert_eq!(
        loaded.labelled_for_prompt(1_000, None).text,
        "You: Start with this then this end.\nOthers: Right."
    );
    assert_eq!(loaded.get("original").unwrap().text, "Start end.");
    assert_eq!(loaded.remove(&["earlier"]), 1);
    assert_eq!(loaded.turns()[0].text, "Start then this end.");
    assert_eq!(loaded.remove(&turns[0].utterance_ids), 2);
    assert_eq!(ids(&loaded), ["reply"]);
}

#[test]
fn repairs_keep_their_voice_and_exclusion_after_reassignment() {
    let mut t = Transcript::new();
    let mut original = line_with_pause();
    original.speaker_id = Some(1);
    t.upsert(original);
    let mut repair = timed("repair", Source::Mic, 1_000, "private", 100);
    repair.speaker_id = Some(2);
    t.upsert(repair.clone());
    assert_eq!(t.turns().len(), 2);
    t.assign_speakers(&[("repair".into(), 1)]);
    assert_eq!(t.turns()[0].text, "Start private end.");
    repair.speaker_id = Some(1);
    repair.speaker = Some("Someone else".into());
    t.upsert(repair);
    t.choose_voice(Voice::Named("Someone else".into()), Some(true));
    assert_eq!(t.turns().len(), 2);
    assert_eq!(t.labelled_for_prompt(1_000, None).text, "You: Start end.");
}

#[test]
fn repaired_line_can_contain_a_corrected_phrase_with_one_timestamp() {
    let mut t = Transcript::new();
    let mut repair = timed("repair", Source::Mic, 1_000, "name", 500);
    repair.text = "a two-word name".into();
    repair.words[0].text = repair.text.clone();
    t.upsert(repair);
    t.upsert(line_with_pause());
    assert_eq!(t.turns()[0].text, "Start a two-word name end.");
}

#[test]
fn partials_edits_and_overlapping_words_stay_intact() {
    let original = line_with_pause();
    let repair = timed("repair", Source::Mic, 1_000, "middle", 200);
    for (first, second) in [
        (
            Utterance {
                text: "Edited text".into(),
                ..original.clone()
            },
            repair.clone(),
        ),
        (
            original.clone(),
            Utterance {
                is_final: false,
                ..repair.clone()
            },
        ),
        (
            original.clone(),
            timed("overlap", Source::Mic, 150, "overlap", 100),
        ),
        (
            original.clone(),
            utt("legacy", Source::Mic, 600, 900, "untimed", true),
        ),
        (
            original,
            timed("call", Source::System, 500, "other track", 200),
        ),
    ] {
        let mut t = Transcript::new();
        let expected = format!("{} {}", first.text, second.text);
        t.upsert(first);
        t.upsert(second);
        let turns = t.turns();
        assert_eq!(
            turns
                .iter()
                .map(|turn| turn.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            expected
        );
    }
}

#[test]
fn short_replies_inside_far_speech_survive() {
    let far_text = "Yes, that's right, and then we ship";
    let replies = [
        "Yes.",
        "Okay",
        "Right",
        "Yes, that's right",
        "Ship it",
        "Then we ship",
    ];
    let offsets = [
        13_500, 14_000, 14_100, 14_400, 15_000, 15_600, 15_900, 16_200,
    ];
    for (heard, with_words) in [(false, false), (false, true), (true, false), (true, true)] {
        let config = EchoConfig {
            short_echoes: heard,
            ..EchoConfig::default()
        };
        for reply in replies {
            for offset in offsets {
                let mut t = Transcript::new();
                if with_words {
                    t.upsert(timed("far", Source::System, 14_000, far_text, 285));
                    t.upsert(timed("me", Source::Mic, offset, reply, 300));
                } else {
                    t.upsert(utt("far", Source::System, 14_000, 16_000, far_text, true));
                    t.upsert(utt("me", Source::Mic, offset, offset + 400, reply, true));
                }
                let removed = t.suppress_echo(&config);
                // The call's own words at the moment it said them, within
                // the echo delay, in a meeting whose microphone is known to
                // hear the call: what the speakers play back, not a reply.
                let copy = heard && with_words && SHORT_COPIES.contains(&(reply, offset));
                assert_eq!(
                    removed.is_empty(),
                    !copy,
                    "{reply:?} at {offset} (words: {with_words}, call heard: {heard})"
                );
                assert_eq!(t.get("me").is_some(), !copy);
            }
        }
    }
}

/// In the sweep above, the replies whose every word the far line says
/// within the short echo window (250 ms before to 300 ms after).
const SHORT_COPIES: [(&str, u64); 6] = [
    ("Yes.", 14_000),
    ("Yes.", 14_100),
    ("Right", 14_400),
    ("Yes, that's right", 14_000),
    ("Yes, that's right", 14_100),
    ("Then we ship", 15_000),
];

/// A sentence that comes back through the speakers starts on the microphone
/// while the call is still saying it. Someone reading the call back waits
/// for it to finish: their words stay, and are no evidence the microphone
/// hears the call.
#[test]
fn only_an_echo_over_the_call_shows_the_microphone_hears_it() {
    for numbers in ["Four one five two nine.", "Anna, Ben, Chris and Dana."] {
        for gap in [0, 150, 600] {
            let mut t = Transcript::new();
            t.upsert(timed("far", Source::System, 10_000, numbers, 220));
            t.upsert(timed("back", Source::Mic, 11_100 + gap, numbers, 320));
            let report = t.suppress_echo_report(&EchoConfig::default());
            assert!(
                report.removed.is_empty() && !report.heard,
                "{numbers} {gap}"
            );
            assert!(t.get("back").is_some());
        }
    }
    let call = "The squire was not pleased with the answer.";
    for lag in [0, 60, 320] {
        let mut t = Transcript::new();
        t.upsert(timed("far", Source::System, 10_000, call, 280));
        t.upsert(timed("echo", Source::Mic, 10_000 + lag, call, 280));
        let report = t.suppress_echo_report(&EchoConfig::default());
        assert_eq!(report.removed, vec!["echo".to_string()], "{lag}");
        assert!(report.heard, "{lag}");
    }
}

/// A headset: nothing of the call reaches the microphone, and the person
/// answers "Yes." a tenth of a second after the other side's "Yes, good."
/// Without evidence that the microphone hears the call, that stays theirs.
#[test]
fn a_headset_backchannel_over_the_same_word_is_kept() {
    let mut t = Transcript::new();
    t.upsert(timed(
        "far",
        Source::System,
        14_000,
        "Yes, good. Let's ship it.",
        280,
    ));
    t.upsert(timed("me", Source::Mic, 14_100, "Yes.", 300));
    t.upsert(timed(
        "far2",
        Source::System,
        20_000,
        "Right, thanks everyone.",
        280,
    ));
    t.upsert(timed("me2", Source::Mic, 20_050, "Right, thanks.", 300));
    assert!(t.suppress_echo(&EchoConfig::default()).is_empty());
    assert!(t.get("me").is_some() && t.get("me2").is_some());
}

/// Short echoes from real meetings played through laptop speakers: the mic
/// heard the call's words within 60 ms of the call track, as one to three
/// word lines the sentence check never compared.
#[test]
fn short_echoes_of_the_call_are_removed() {
    let mut t = Transcript::new();
    t.upsert(timed(
        "far1",
        Source::System,
        25_640,
        "Soft heart, he said gently to her.",
        300,
    ));
    t.upsert(timed("echo1", Source::Mic, 25_620, "Soft heart,", 300));
    t.upsert(timed(
        "far2",
        Source::System,
        36_000,
        "Je propose une décision. Merci.",
        300,
    ));
    t.upsert(timed("echo2", Source::Mic, 37_260, "Merci.", 300));
    t.upsert(timed(
        "far3",
        Source::System,
        80_000,
        "He has come over the ocean for rest, and change of scene.",
        250,
    ));
    t.upsert(timed("echo3", Source::Mic, 82_710, "scene.", 250));
    // The user's own short replies while the call talks: other words, the
    // same word well after the call said it, or no word times to compare.
    t.upsert(timed("reply1", Source::Mic, 26_000, "Okay.", 300));
    t.upsert(timed("reply2", Source::Mic, 27_400, "Gently.", 300));
    t.upsert(utt("reply3", Source::Mic, 37_200, 37_600, "Merci.", true));
    let heard = EchoConfig {
        short_echoes: true,
        ..EchoConfig::default()
    };
    let removed = t.suppress_echo(&heard);
    assert_eq!(removed, vec!["echo1", "echo2", "echo3"]);
    for id in ["reply1", "reply2", "reply3"] {
        assert!(t.get(id).is_some(), "{id} was removed");
    }
}

#[test]
fn delayed_echo_of_a_long_sentence_is_removed() {
    let far_text = "We should move the launch to next Thursday because the vendor needs more time";
    let echo_text = "we should move the lunch to next Thursday because the vendors needs more time";
    for delay in [100, 250, 400] {
        for with_words in [false, true] {
            let mut t = Transcript::new();
            if with_words {
                t.upsert(timed("far", Source::System, 30_000, far_text, 320));
                t.upsert(timed("echo", Source::Mic, 30_000 + delay, echo_text, 330));
            } else {
                t.upsert(utt("far", Source::System, 30_000, 34_500, far_text, true));
                t.upsert(utt(
                    "echo",
                    Source::Mic,
                    30_000 + delay,
                    34_700 + delay,
                    echo_text,
                    true,
                ));
            }
            t.upsert(utt(
                "reply",
                Source::Mic,
                35_500,
                36_000,
                "Okay sounds good",
                true,
            ));
            let removed = t.suppress_echo(&EchoConfig::default());
            assert_eq!(
                removed,
                vec!["echo".to_string()],
                "delay {delay} words {with_words}"
            );
            assert!(t.get("reply").is_some());
        }
    }
}

#[test]
fn simultaneous_or_earlier_speech_is_kept() {
    let far_text = "We should move the launch to next Thursday because the vendor needs more time";
    let mut t = Transcript::new();
    t.upsert(timed("far", Source::System, 30_000, far_text, 320));
    t.upsert(timed(
        "talk",
        Source::Mic,
        30_000,
        "sorry I think the budget question matters more than the date here",
        310,
    ));
    t.upsert(timed(
        "first",
        Source::Mic,
        28_800,
        "we should move the launch to next Thursday",
        300,
    ));
    let removed = t.suppress_echo(&EchoConfig::default());
    assert!(removed.is_empty(), "{removed:?}");
    assert_eq!(t.len(), 3);
}

#[test]
fn stats_saturate_on_hostile_durations() {
    let mut t = Transcript::new();
    t.upsert(utt("a", Source::Mic, 0, u64::MAX - 1, "x", true));
    t.upsert(utt("b", Source::Mic, 1, u64::MAX, "y", true));
    t.upsert(utt("c", Source::System, 0, u64::MAX, "z", true));
    t.upsert(utt("d", Source::System, 0, u64::MAX, "w", true));
    let stats = t.stats();
    assert_eq!(stats.mic_speech_ms, u64::MAX);
    assert_eq!(stats.system_speech_ms, u64::MAX);
    assert_eq!(stats.last_speech_end_ms, Some(u64::MAX));
}

#[test]
fn jsonl_round_trip_with_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let mut a = utt("a", Source::Mic, 0, 1_000, "hello", true);
    a.words = vec![Word {
        text: "hello".into(),
        start_ms: 0,
        end_ms: 900,
    }];
    let mut s = utt("s", Source::System, 1_000, 2_000, "hi", true);
    s.speaker = Some("Speaker 1".into());
    append_jsonl(
        &path,
        &[LogLine::Upsert {
            utterance: a.clone(),
        }],
    )
    .unwrap();
    append_jsonl(&path, &[LogLine::Upsert { utterance: s }]).unwrap();
    append_jsonl(
        &path,
        &[
            LogLine::RenameSpeaker {
                from: "Speaker 1".into(),
                to: "Dana".into(),
            },
            LogLine::Upsert {
                utterance: utt("b", Source::Mic, 3_000, 4_000, "bye", true),
            },
            LogLine::Delete {
                ids: vec!["b".into()],
            },
            LogLine::SourceLabel {
                source: Source::System,
                label: Some("Acme".into()),
            },
        ],
    )
    .unwrap();
    append_jsonl(&path, &[]).unwrap();
    let (t, report) = Transcript::load_jsonl(&path).unwrap();
    assert_eq!(
        report,
        LoadReport {
            lines: 6,
            skipped: 0
        }
    );
    assert_eq!(ids(&t), vec!["a", "s"]);
    assert_eq!(t.get("a").unwrap(), &a);
    assert_eq!(t.get("s").unwrap().speaker.as_deref(), Some("Dana"));
    assert_eq!(t.speaker_label_for_source(Source::System), Some("Acme"));

    let path2 = dir.path().join("compact.jsonl");
    append_jsonl(&path2, &t.to_log_lines()).unwrap();
    let (t2, _) = Transcript::load_jsonl(&path2).unwrap();
    assert_eq!(t2, t);
}

#[test]
fn loader_tolerates_torn_lines_unknown_fields_and_ops() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let content = concat!(
        "{\"op\":\"upsert\",\"utterance\":{\"id\":\"a\",\"source\":\"mic\",\"startMs\":0,\"endMs\":5,\"text\":\"x\",\"isFinal\":true,\"newField\":[1,2]}}\n",
        "{\"id\":\"bare\",\"source\":\"system\",\"startMs\":10,\"endMs\":20,\"text\":\"legacy line\",\"isFinal\":true}\n",
        "{\"op\":\"futureOp\",\"payload\":1}\n",
        "{\"op\":\"upsert\",\"utterance\":{\"id\":\"weird\",\"source\":\"satellite\",\"text\":\"unknown source\"}}\n",
        "not json at all\n",
        "\n",
        "[1,2,3]\n",
        "{\"text\":\"no id\"}\n",
        "{\"op\":\"upsert\",\"utterance\":{\"id\":\"torn\",\"te"
    );
    std::fs::write(&path, content).unwrap();
    let (t, report) = Transcript::load_jsonl(&path).unwrap();
    assert_eq!(ids(&t), vec!["a", "weird", "bare"]);
    assert_eq!(t.get("weird").unwrap().source, Source::Mic);
    assert_eq!(report.lines, 8);
    assert_eq!(report.skipped, 5);

    append_jsonl(
        &path,
        &[LogLine::Upsert {
            utterance: utt("after", Source::Mic, 30, 40, "after tear", true),
        }],
    )
    .unwrap();
    let (t, _) = Transcript::load_jsonl(&path).unwrap();
    assert!(
        t.get("after").is_some(),
        "append after a torn line must start a new line"
    );

    let missing = dir.path().join("nope.jsonl");
    let (t, report) = Transcript::load_jsonl(&missing).unwrap();
    assert!(t.is_empty());
    assert_eq!(report, LoadReport::default());

    let binary = dir.path().join("binary.jsonl");
    std::fs::write(&binary, [0xff, 0xfe, b'\n', 0x00, 0x01]).unwrap();
    let (t, report) = Transcript::load_jsonl(&binary).unwrap();
    assert!(t.is_empty());
    assert_eq!(report.skipped, 2);
}

#[test]
fn utterance_json_is_camel_case() {
    let json = serde_json::to_string(&utt("a", Source::System, 1, 2, "t", true)).unwrap();
    assert!(json.contains("\"startMs\":1"));
    assert!(json.contains("\"isFinal\":true"));
    assert!(json.contains("\"source\":\"system\""));
    let line = serde_json::to_string(&LogLine::RenameSpeaker {
        from: "a".into(),
        to: "b".into(),
    })
    .unwrap();
    assert_eq!(
        line,
        "{\"op\":\"renameSpeaker\",\"from\":\"a\",\"to\":\"b\"}"
    );
}

#[test]
fn timestamps_format() {
    assert_eq!(format_timestamp(0), "00:00");
    assert_eq!(format_timestamp(59_999), "00:59");
    assert_eq!(format_timestamp(3_599_000), "59:59");
    assert_eq!(format_timestamp(3_600_000), "1:00:00");
    assert_eq!(format_timestamp(u64::MAX), format_timestamp(u64::MAX));
}

fn voiced(id: &str, source: Source, start: u64, text: &str, speaker: u32) -> Utterance {
    Utterance {
        speaker_id: Some(speaker),
        ..utt(id, source, start, start + 1_000, text, true)
    }
}

fn info(
    id: u32,
    track: cap_diarize::Track,
    first_ms: u64,
    is_user: bool,
) -> cap_diarize::SpeakerInfo {
    cap_diarize::SpeakerInfo {
        id: SpeakerId(id),
        track,
        first_ms,
        speech_ms: 10_000,
        is_user,
    }
}

fn names_for(speakers: &[cap_diarize::SpeakerInfo]) -> SpeakerNames {
    let mut names = SpeakerNames::new(None);
    names.observe(speakers);
    names
}

#[test]
fn documents_without_voices_load_and_label_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    std::fs::write(
        &path,
        concat!(
            r#"{"op":"upsert","utterance":{"id":"m1","source":"mic","startMs":0,"endMs":900,"text":"Hello","isFinal":true}}"#,
            "\n",
            r#"{"op":"upsert","utterance":{"id":"s1","source":"system","speakerId":"oops","startMs":1000,"endMs":1900,"text":"Hi","isFinal":true}}"#,
            "\n",
        ),
    )
    .unwrap();
    let (t, report) = Transcript::load_jsonl(&path).unwrap();
    assert_eq!(report.skipped, 0);
    assert_eq!(t.len(), 2);
    assert!(t.utterances().iter().all(|u| u.speaker_id.is_none()));
    assert!(t.names().is_none());
    let turns = t.turns();
    assert_eq!(t.turn_speaker(&turns[0]), SpeakerLabel::User);
    assert_eq!(t.turn_speaker(&turns[1]), SpeakerLabel::Others);
    let json = serde_json::to_string(&utt("x", Source::Mic, 0, 1, "a", true)).unwrap();
    assert!(!json.contains("speakerId"), "{json}");
}

#[test]
fn voices_split_turns_and_resolve_to_user_people_and_names() {
    use cap_diarize::Track;
    let mut t = Transcript::new();
    t.upsert(voiced("m1", Source::Mic, 0, "Morning.", 1));
    t.upsert(voiced("s1", Source::System, 1_200, "Hi, Dana here.", 2));
    t.upsert(voiced("s2", Source::System, 2_400, "And Sam.", 3));
    t.upsert(voiced("s3", Source::System, 3_600, "Back to Dana.", 2));
    t.set_names(names_for(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 1_200, false),
        info(3, Track::System, 2_400, false),
    ]));
    let turns = t.turns();
    assert_eq!(
        turns.len(),
        4,
        "a new voice on the same track is a new turn"
    );
    let labels: Vec<SpeakerLabel> = turns.iter().map(|turn| t.turn_speaker(turn)).collect();
    assert_eq!(
        labels,
        vec![
            SpeakerLabel::User,
            SpeakerLabel::Person(1),
            SpeakerLabel::Person(2),
            SpeakerLabel::Person(1),
        ]
    );
    assert_eq!(
        t.labelled_for_prompt(usize::MAX, Some("Richie")).text,
        "Richie: Morning.\nPerson 1: Hi, Dana here.\nPerson 2: And Sam.\nPerson 1: Back to Dana."
    );

    let mut names = t.names().cloned().unwrap();
    names.rename(SpeakerId(2), "Dana");
    t.apply(LogLine::SpeakerNames { names });
    assert_eq!(
        t.labelled_for_prompt(usize::MAX, None).text,
        "You: Morning.\nDana: Hi, Dana here.\nPerson 2: And Sam.\nDana: Back to Dana."
    );
    assert_eq!(
        t.named_speakers(Some("Richie")),
        vec![("Richie".to_string(), true), ("Dana".to_string(), false)]
    );
}

#[test]
fn final_pass_relabels_utterances_and_renames_follow_merges() {
    use cap_diarize::{FinalPass, Track};
    let mut t = Transcript::new();
    t.upsert(voiced("m1", Source::Mic, 0, "Morning.", 1));
    t.upsert(voiced("s1", Source::System, 1_200, "Dana speaking.", 2));
    t.upsert(voiced("s2", Source::System, 2_400, "Still Dana.", 3));
    let live = [
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 1_200, false),
        info(3, Track::System, 2_400, false),
    ];
    let mut names = names_for(&live);
    names.rename(SpeakerId(3), "Dana");
    t.apply(LogLine::SpeakerNames {
        names: names.clone(),
    });
    assert_eq!(t.turns().len(), 3);

    let pass = FinalPass {
        merged: vec![(SpeakerId(3), SpeakerId(2))],
        speakers: vec![live[0].clone(), live[1].clone()],
        user: Some(SpeakerId(1)),
        ..FinalPass::default()
    };
    names.apply_final(&pass);
    t.apply(LogLine::Speakers {
        assign: vec![("s2".into(), 2)],
    });
    t.apply(LogLine::SpeakerNames { names });
    let turns = t.turns();
    assert_eq!(turns.len(), 2);
    assert_eq!(
        t.turn_speaker(&turns[1]),
        SpeakerLabel::Named("Dana".into())
    );
    assert_eq!(turns[1].text, "Dana speaking. Still Dana.");
}

#[test]
fn voice_lines_round_trip_through_the_log() {
    use cap_diarize::Track;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let mut names = names_for(&[info(4, Track::System, 0, false)]);
    names.rename(SpeakerId(4), "Ana");
    append_jsonl(
        &path,
        &[
            LogLine::Upsert {
                utterance: voiced("s1", Source::System, 0, "Hola", 7),
            },
            LogLine::Speakers {
                assign: vec![("s1".into(), 4), ("missing".into(), 9)],
            },
            LogLine::SpeakerNames { names },
        ],
    )
    .unwrap();
    let (t, report) = Transcript::load_jsonl(&path).unwrap();
    assert_eq!(report.skipped, 0);
    assert_eq!(t.utterances()[0].speaker_id, Some(4));
    assert_eq!(
        t.turn_speaker(&t.turns()[0]),
        SpeakerLabel::Named("Ana".into())
    );
    let copy = dir.path().join("copy.jsonl");
    append_jsonl(&copy, &t.to_log_lines()).unwrap();
    let (again, _) = Transcript::load_jsonl(&copy).unwrap();
    assert_eq!(again, t);
    assert_eq!(t.max_speaker_id(), 4);
    assert_eq!(t.speaking_ids(), vec![4]);
}

#[test]
fn a_typed_name_wins_and_unknown_voices_fall_back_to_the_track() {
    use cap_diarize::Track;
    let mut t = Transcript::new();
    let mut typed = voiced("s1", Source::System, 0, "Hi", 2);
    typed.speaker = Some("Jo".into());
    t.upsert(typed);
    t.upsert(voiced("s2", Source::System, 3_000, "Who am I", 8));
    t.upsert(voiced("m1", Source::Mic, 6_000, "Me", 9));
    t.set_names(names_for(&[info(2, Track::System, 0, false)]));
    let labels: Vec<SpeakerLabel> = t.turns().iter().map(|x| t.turn_speaker(x)).collect();
    assert_eq!(
        labels,
        vec![
            SpeakerLabel::Named("Jo".into()),
            SpeakerLabel::Others,
            SpeakerLabel::User
        ]
    );
}

fn gap(source: Source, start: u64, end: u64) -> Gap {
    Gap {
        id: Gap::id_for(source, start),
        source,
        start_sample: start,
        end_sample: end,
        segments: vec![(start, end - start)],
        reason: "dropped".into(),
    }
}

#[test]
fn gaps_survive_the_file_and_close_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let a = gap(Source::Mic, 16_000, 48_000);
    let b = gap(Source::System, 160_000, 200_000);
    append_jsonl(
        &path,
        &[
            LogLine::Gap { gap: a.clone() },
            LogLine::Gap { gap: b.clone() },
            LogLine::GapClosed {
                ids: vec![a.id.clone()],
            },
        ],
    )
    .unwrap();
    let (t, report) = Transcript::load_jsonl(&path).unwrap();
    assert_eq!(report.skipped, 0);
    assert_eq!(t.gaps(), std::slice::from_ref(&b));
    let copy = dir.path().join("compact.jsonl");
    append_jsonl(&copy, &t.to_log_lines()).unwrap();
    let (t2, _) = Transcript::load_jsonl(&copy).unwrap();
    assert_eq!(t2.gaps(), &[b]);
}

#[test]
fn a_gap_again_replaces_itself_and_an_empty_one_is_ignored() {
    let mut t = Transcript::new();
    let mut a = gap(Source::Mic, 0, 100);
    t.apply(LogLine::Gap { gap: a.clone() });
    a.end_sample = 400;
    t.apply(LogLine::Gap { gap: a.clone() });
    assert_eq!(t.gaps(), &[a]);
    t.apply(LogLine::Gap {
        gap: gap(Source::Mic, 50, 51),
    });
    t.apply(LogLine::Gap {
        gap: Gap {
            id: "x".into(),
            start_sample: 9,
            end_sample: 9,
            ..Gap::default()
        },
    });
    assert_eq!(t.gaps().len(), 2);
    assert_eq!(t.close_gaps(&["nope"]), 0);
}

#[test]
fn readers_without_the_ledger_skip_its_lines() {
    let line = serde_json::to_string(&LogLine::Gap {
        gap: gap(Source::Mic, 0, 10),
    })
    .unwrap();
    assert!(line.contains("\"op\":\"gap\""));
    let closed = serde_json::to_string(&LogLine::GapClosed {
        ids: vec!["gm0".into()],
    })
    .unwrap();
    assert!(closed.contains("\"op\":\"gapClosed\""));
}

/// A voice left out of the notes keeps its lines in the transcript but is
/// never in what a summary or Ask is given, nor among the people heard. The
/// choice is kept in the log, follows a rename, and can be undone.
#[test]
fn a_voice_left_out_of_the_notes_stays_in_the_transcript_only() {
    let mut t = Transcript::new();
    t.upsert(utt("m1", Source::Mic, 0, 1_000, "Let's start.", true));
    let mut tv = utt("s1", Source::System, 5_000, 6_000, "Dinner is ready!", true);
    tv.speaker_id = Some(7);
    t.upsert(tv);
    let mut named = utt(
        "s2",
        Source::System,
        10_000,
        11_000,
        "Budget looks fine.",
        true,
    );
    named.speaker = Some("Ana".into());
    t.upsert(named);
    let mut names = SpeakerNames::new(None);
    names.observe(&[cap_diarize::SpeakerInfo {
        id: SpeakerId(7),
        track: cap_diarize::Track::System,
        first_ms: 5_000,
        speech_ms: 1_000,
        is_user: false,
    }]);
    names.set_left_out(SpeakerId(7), true);
    t.set_names(names);
    t.apply(LogLine::LeaveOut {
        voice: Voice::Named("Ana".into()),
        out: true,
        forget: false,
    });
    let prompt = t.labelled_for_prompt(usize::MAX, Some("Richie")).text;
    assert!(prompt.contains("Let's start."), "{prompt}");
    assert!(
        !prompt.contains("Dinner") && !prompt.contains("Budget"),
        "{prompt}"
    );
    assert_eq!(t.len(), 3, "every line stays in the transcript");
    assert!(
        !t.named_speakers(Some("Richie"))
            .iter()
            .any(|(name, _)| name == "Ana")
    );

    // A rename carries the choice; the log keeps it across a reload.
    t.rename_speaker("Ana", "Ana Ruiz");
    assert!(t.is_left_out(Source::System, Some("Ana Ruiz"), None));
    let mut reloaded = Transcript::new();
    for line in t.to_log_lines() {
        let json = serde_json::to_string(&line).unwrap();
        reloaded.apply(parse_line(&json).expect("a line this version reads"));
    }
    assert_eq!(reloaded, t);
    let line = serde_json::to_string(&LogLine::LeaveOut {
        voice: Voice::Source(Source::Mic),
        out: true,
        forget: false,
    })
    .unwrap();
    assert_eq!(
        line,
        r#"{"op":"leaveOut","voice":{"kind":"source","value":"mic"},"out":true}"#
    );

    // Taking it back in puts the lines back in the prompt.
    t.apply(LogLine::LeaveOut {
        voice: Voice::Named("Ana Ruiz".into()),
        out: false,
        forget: false,
    });
    assert!(
        t.labelled_for_prompt(usize::MAX, None)
            .text
            .contains("Budget")
    );
}

/// The most specific choice decides whether a line is left out: its own
/// name, then its told-apart voice, then its track. A line moved to a name
/// with "Just this line" keeps its voice's choice until the name has one,
/// and a voice put back in stays in when its track was left out from an
/// unidentified line. Forgetting a choice puts things back exactly.
#[test]
fn the_most_specific_voice_choice_decides_what_is_left_out() {
    use cap_diarize::Track;
    let mut t = Transcript::new();
    let line = |id: &str, start: u64, text: &str, name: Option<&str>, voice: Option<u32>| {
        let mut u = utt(id, Source::System, start, start + 1_000, text, true);
        u.speaker = name.map(str::to_string);
        u.speaker_id = voice;
        u
    };
    t.upsert(line("s1", 0, "Moved to Bob.", Some("Bob"), Some(7)));
    t.upsert(line("s2", 4_000, "Voice seven.", None, Some(7)));
    t.upsert(line("s3", 8_000, "Voice eight.", None, Some(8)));
    t.upsert(line("s4", 12_000, "Nobody knows me.", None, None));
    let mut names = SpeakerNames::new(None);
    names.observe(&[
        cap_diarize::SpeakerInfo {
            id: SpeakerId(7),
            track: Track::System,
            first_ms: 0,
            speech_ms: 1_000,
            is_user: false,
        },
        cap_diarize::SpeakerInfo {
            id: SpeakerId(8),
            track: Track::System,
            first_ms: 8_000,
            speech_ms: 1_000,
            is_user: false,
        },
    ]);
    names.set_left_out(SpeakerId(7), true);
    t.set_names(names);
    let prompt = |t: &Transcript| t.labelled_for_prompt(usize::MAX, None).text;
    let all_in = |t: &Transcript, words: &[&str]| words.iter().all(|w| prompt(t).contains(w));
    let none_in = |t: &Transcript, words: &[&str]| !words.iter().any(|w| prompt(t).contains(w));

    // The moved line keeps its voice's choice.
    assert!(t.is_left_out(Source::System, Some("Bob"), Some(7)));
    assert!(
        none_in(&t, &["Moved to Bob", "Voice seven"]),
        "{}",
        prompt(&t)
    );
    assert!(all_in(&t, &["Voice eight", "Nobody knows me"]));
    assert!(!t.named_speakers(None).iter().any(|(name, _)| name == "Bob"));
    // Its own name decides once it has a choice, and forgetting it undoes that.
    t.apply(LogLine::leave_out(Voice::Named("Bob".into()), Some(false)));
    assert!(all_in(&t, &["Moved to Bob"]) && none_in(&t, &["Voice seven"]));
    t.apply(LogLine::leave_out(Voice::Named("Bob".into()), None));
    assert_eq!(t.voice_choice(&Voice::Named("Bob".into())), None);
    assert!(none_in(&t, &["Moved to Bob"]));

    // A track left out from an unidentified line takes voices with no
    // choice of their own along...
    let before = t.clone();
    t.apply(LogLine::leave_out(
        Voice::Source(Source::System),
        Some(true),
    ));
    assert!(
        none_in(&t, &["Nobody knows me", "Voice eight"]),
        "{}",
        prompt(&t)
    );
    // ...but a voice put back in stays in.
    let mut names = t.names().unwrap().clone();
    names.set_left_out(SpeakerId(8), false);
    t.set_names(names);
    assert!(all_in(&t, &["Voice eight"]) && none_in(&t, &["Nobody knows me"]));
    let mut names = t.names().unwrap().clone();
    names.choose_left_out(SpeakerId(8), None);
    t.set_names(names);
    assert!(none_in(&t, &["Voice eight"]));
    t.apply(LogLine::leave_out(Voice::Source(Source::System), None));
    assert_eq!(t, before, "forgetting both choices puts it back exactly");

    // Every choice survives a reload, a put-back-in one too.
    t.apply(LogLine::leave_out(Voice::Named("Bob".into()), Some(false)));
    t.apply(LogLine::leave_out(Voice::Source(Source::Mic), Some(true)));
    let mut reloaded = Transcript::new();
    for line in t.to_log_lines() {
        let json = serde_json::to_string(&line).unwrap();
        reloaded.apply(parse_line(&json).expect("a line this version reads"));
    }
    assert_eq!(reloaded, t);
    // Versions before `forget` read it as put back in, as they always did.
    let forget =
        serde_json::to_string(&LogLine::leave_out(Voice::Source(Source::Mic), None)).unwrap();
    assert_eq!(
        forget,
        r#"{"op":"leaveOut","voice":{"kind":"source","value":"mic"},"out":false,"forget":true}"#
    );
}

/// The left-out stamp is empty until a line is left out, and follows what is
/// left out, not how.
#[test]
fn the_left_out_basis_follows_the_lines_left_out() {
    let mut t = Transcript::new();
    t.upsert(utt("m1", Source::Mic, 0, 1_000, "Mine.", true));
    t.upsert(utt("s1", Source::System, 2_000, 3_000, "Theirs.", true));
    assert_eq!(t.left_out_basis(), "");
    t.apply(LogLine::leave_out(
        Voice::Source(Source::System),
        Some(true),
    ));
    let system = t.left_out_basis();
    assert_eq!(system.len(), 16);
    t.apply(LogLine::leave_out(Voice::Source(Source::Mic), Some(true)));
    assert_ne!(t.left_out_basis(), system);
    t.apply(LogLine::leave_out(Voice::Source(Source::Mic), None));
    assert_eq!(t.left_out_basis(), system, "stable for the same lines");
    t.apply(LogLine::leave_out(
        Voice::Source(Source::System),
        Some(false),
    ));
    assert_eq!(t.left_out_basis(), "");
}

/// Renaming a name onto one with a choice of its own ("Same person as")
/// merges the two choices as merged voices do: left out wins, either way.
#[test]
fn merging_names_keeps_a_left_out_choice() {
    let named = |id: &str, start: u64, text: &str, name: &str| {
        let mut u = utt(id, Source::System, start, start + 1_000, text, true);
        u.speaker = Some(name.into());
        u
    };
    let fresh = || {
        let mut t = Transcript::new();
        t.upsert(named("s1", 0, "Bob speaking.", "Bob"));
        t.upsert(named("s2", 4_000, "Alice speaking.", "Alice"));
        t.apply(LogLine::leave_out(
            Voice::Source(Source::System),
            Some(true),
        ));
        t
    };
    let prompt = |t: &Transcript| t.labelled_for_prompt(usize::MAX, None).text;
    for (from, from_out, to, to_out) in
        [("Alice", false, "Bob", true), ("Alice", true, "Bob", false)]
    {
        let mut t = fresh();
        t.apply(LogLine::leave_out(
            Voice::Named(from.into()),
            Some(from_out),
        ));
        t.apply(LogLine::leave_out(Voice::Named(to.into()), Some(to_out)));
        t.rename_speaker(from, to);
        assert_eq!(t.voice_choice(&Voice::Named(to.into())), Some(true));
        assert_eq!(t.voice_choice(&Voice::Named(from.into())), None);
        assert!(
            !prompt(&t).contains("Bob speaking") && !prompt(&t).contains("Alice speaking"),
            "{}",
            prompt(&t)
        );
    }
    // Both put back in stay in; a name with no choice takes the moved one.
    let mut t = fresh();
    t.apply(LogLine::leave_out(
        Voice::Named("Alice".into()),
        Some(false),
    ));
    t.apply(LogLine::leave_out(Voice::Named("Bob".into()), Some(false)));
    t.rename_speaker("Alice", "Bob");
    assert_eq!(t.voice_choice(&Voice::Named("Bob".into())), Some(false));
    assert!(prompt(&t).contains("Alice speaking") && prompt(&t).contains("Bob speaking"));
    let mut t = fresh();
    t.apply(LogLine::leave_out(
        Voice::Named("Alice".into()),
        Some(false),
    ));
    t.rename_speaker("Alice", "Carol");
    assert_eq!(t.voice_choice(&Voice::Named("Carol".into())), Some(false));
}

#[test]
fn speaker_count_is_the_voices_heard() {
    use cap_diarize::Track;
    let mut t = Transcript::new();
    assert_eq!(t.speaker_count(), 0);
    t.upsert(utt("m1", Source::Mic, 0, 900, "Just me here.", true));
    t.upsert(utt("m2", Source::Mic, 1_000, 1_900, "Still me.", true));
    assert_eq!(t.speaker_count(), 1);
    // the computer's audio, voices not told apart: everyone there counts once
    t.upsert(utt("s1", Source::System, 2_000, 2_900, "Hi.", true));
    assert_eq!(t.speaker_count(), 2);

    let mut t = Transcript::new();
    t.upsert(voiced("m1", Source::Mic, 0, "Morning.", 1));
    t.upsert(voiced("s1", Source::System, 1_200, "Hi, Dana here.", 2));
    t.upsert(voiced("s2", Source::System, 2_400, "And Sam.", 3));
    t.upsert(voiced("s3", Source::System, 3_600, "Back to Dana.", 2));
    t.set_names(names_for(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::System, 1_200, false),
        info(3, Track::System, 2_400, false),
    ]));
    assert_eq!(t.speaker_count(), 3);

    // two voices in the room on one microphone, one of them named
    let mut t = Transcript::new();
    t.upsert(voiced("m1", Source::Mic, 0, "Let's start.", 1));
    t.upsert(voiced("m2", Source::Mic, 1_200, "Sure, go ahead.", 2));
    t.set_names(names_for(&[
        info(1, Track::Mic, 0, false),
        info(2, Track::Mic, 1_200, false),
    ]));
    let mut names = t.names().cloned().unwrap();
    names.rename(SpeakerId(2), "Alex");
    t.apply(LogLine::SpeakerNames { names });
    assert_eq!(t.speaker_count(), 2);
}

#[test]
fn shared_microphone_answers_can_start_with_contractions() {
    let mut t = Transcript::new();
    let interview = "Where do you work? I'm at the shop. Would you move? Well, I’d consider it.";
    t.upsert(utt("one", Source::Mic, 0, 1000, interview, true));
    assert!(t.microphone_may_be_shared());
    let monologue = "Can you see it? It's on the left. Can you hear me? I'll turn it up.";
    t.upsert(utt("one", Source::Mic, 0, 1000, monologue, true));
    assert!(!t.microphone_may_be_shared());
}

#[test]
fn a_shared_microphone_does_not_identify_an_interview_guest_as_the_owner() {
    let mut t = Transcript::new();
    let exchange = "Where did you start? I worked in a small workshop.";
    t.upsert(utt("one", Source::Mic, 0, 1000, exchange, true));
    assert!(!t.microphone_may_be_shared());
    let interview = format!("{exchange} How did you move on? Well, I moved to another city.");
    t.upsert(utt("one", Source::Mic, 0, 1000, &interview, true));
    assert!(t.microphone_may_be_shared());
    t.upsert(utt("two", Source::System, 1200, 1500, "Right.", true));
    assert!(t.microphone_may_be_shared());
    t.upsert(utt(
        "two",
        Source::System,
        1200,
        1500,
        "How interesting.",
        true,
    ));
    assert!(!t.microphone_may_be_shared());
    t.upsert(utt("two", Source::System, 1200, 1500, "Right.", true));
    t.set_speaker_label_for_source(Source::Mic, Some("Sam".into()));
    assert!(!t.microphone_may_be_shared());
}

#[test]
fn automatic_voice_numbers_do_not_identify_a_guest_on_a_shared_microphone() {
    use cap_diarize::Track;

    let mut t = Transcript::new();
    t.upsert(voiced("a", Source::Mic, 0, "Where did you learn?", 2));
    t.upsert(voiced("b", Source::Mic, 1_100, "I learnt at home.", 1));
    t.upsert(voiced("c", Source::Mic, 2_200, "Do you still practise?", 2));
    t.upsert(voiced(
        "d",
        Source::Mic,
        3_300,
        "I practise every morning.",
        1,
    ));
    t.set_names(names_for(&[
        info(1, Track::Mic, 0, true),
        info(2, Track::Mic, 1_000, false),
    ]));
    assert!(t.microphone_may_be_shared());
    t.set_speaker_label_for_source(Source::Mic, Some("Alex".into()));
    assert!(!t.microphone_may_be_shared());
}

const HEARD: &[(u64, u64)] = &[(0, u64::MAX)];

fn mixed(mic: &str, call: &str) -> Transcript {
    let mut transcript = Transcript::new();
    transcript.upsert(timed("call", Source::System, 10_020, call, 200));
    transcript.upsert(timed("mic", Source::Mic, 10_000, mic, 200));
    transcript
}

#[test]
fn a_question_inside_a_mic_segment_keeps_both_replies_in_order() {
    let mut t = Transcript::new();
    let mut mic = timed(
        "mic",
        Source::Mic,
        9_600,
        "All set. Have you got the slides for today? One moment. Shall we invite the other team too? Please do.",
        200,
    );
    mic.speaker_id = Some(7);
    t.upsert(mic);
    t.upsert(timed(
        "a",
        Source::System,
        9_830,
        "Right. Have you got the slides for today?",
        200,
    ));
    t.upsert(timed(
        "b",
        Source::System,
        11_830,
        "Shall we invite the other team too?",
        200,
    ));
    let original = t.clone();
    let edits = t.mixed_echo_edits(&[], &Default::default(), HEARD);
    for edit in &edits {
        t.apply(edit.clone());
    }
    assert_eq!(
        t.turns()
            .iter()
            .map(|u| u.text.as_str())
            .collect::<Vec<_>>(),
        [
            "All set.",
            "Right. Have you got the slides for today?",
            "One moment.",
            "Shall we invite the other team too?",
            "Please do."
        ]
    );
    assert_eq!(t.get("mic").unwrap().end_ms, 10_000);
    assert_eq!(t.get("mic:reply@11400").unwrap().speaker_id, Some(7));
    assert_eq!(t.get("mic:reply@13200").unwrap().end_ms, 13_600);
    assert!(
        t.mixed_echo_edits(&[], &Default::default(), HEARD)
            .is_empty()
    );
    let mut replay = original;
    for edit in edits {
        replay.apply(serde_json::from_str(&serde_json::to_string(&edit).unwrap()).unwrap());
    }
    assert_eq!(replay.utterances(), t.utterances());
    t.assign_speakers(&[("mic:reply@13200".into(), 9)]);
    let mut late = vec![("mic".to_owned(), 8)];
    t.include_split_replies(&mut late);
    t.assign_speakers(&late);
    assert_eq!(t.get("mic:reply@11400").unwrap().speaker_id, Some(8));
    assert_eq!(t.get("mic:reply@13200").unwrap().speaker_id, Some(9));
}

#[test]
fn similar_sentences_with_different_facts_remain_intact() {
    for (mic, call) in [
        ("not", "now"),
        ("five", "nine"),
        ("fifth", "fifty"),
        ("sixty", "sixth"),
        ("share", "shark"),
        ("$40", "$14"),
        ("Tuesday", "Thursday"),
        ("cancel", "book"),
        ("me", "us"),
        ("can't", "can"),
    ] {
        let t = mixed(
            &format!("Are you sure we said {mic} on the last call with them? Sure."),
            &format!("Are you sure we said {call} on the last call with them?"),
        );
        assert!(
            t.mixed_echo_edits(&[], &Default::default(), HEARD)
                .is_empty(),
            "{mic} versus {call}"
        );
    }
}

#[test]
fn only_simultaneous_original_and_included_speech_can_be_trimmed() {
    let q = "Can you share your latest draft today?";
    let baseline = mixed(&format!("{q} I can."), q);
    assert_eq!(
        baseline
            .mixed_echo_edits(&[], &Default::default(), HEARD)
            .len(),
        1
    );
    for id in ["mic", "call"] {
        for i in 0..7 {
            let mut t = baseline.clone();
            let mut line = t.get(id).unwrap().clone();
            match i {
                0 => line.is_final = false,
                1 => line.text.push_str(" Edited"),
                2 => line.words[2].end_ms += 1,
                3 => line.words.clear(),
                4 => t.choose_voice(Voice::Source(line.source), Some(true)),
                5 => line.speaker = Some("Guest".into()),
                _ => line = timed(id, line.source, 11_200, &line.text, 200),
            }
            t.remove(&[id]);
            t.upsert(line);
            assert!(
                t.mixed_echo_edits(&[], &Default::default(), HEARD)
                    .is_empty(),
                "{id} {i}"
            );
        }
    }
    let mut occupied = mixed(&format!("Thanks. {q} I can."), q);
    occupied.upsert(timed("call", Source::System, 10_220, q, 200));
    occupied.upsert(timed(
        "mic:reply@11600",
        Source::Mic,
        50_000,
        "Other text",
        200,
    ));
    assert!(
        occupied
            .mixed_echo_edits(&[], &Default::default(), HEARD)
            .is_empty()
    );
}

#[test]
fn a_misheard_phrase_needs_agreement_in_a_separate_reply() {
    let phrase = "Would that be a fixed rate per mile each way?";
    let mut t = mixed(&format!("{phrase} It is per mile."), phrase);
    let mut call = t.get("call").unwrap().clone();
    call.words[6].text = "permit".into();
    call.words[6].end_ms = call.words[7].end_ms;
    call.words.remove(7);
    call.text = phrase.replace("per mile", "permit");
    t.upsert(call);
    assert!(
        t.mixed_echo_edits(&["permit".into()], &Default::default(), HEARD)
            .is_empty()
    );
    let mut split = t.clone();
    let prefix = split.get("mic").unwrap().words[..10].to_vec();
    let prefixes = std::collections::HashMap::from([("mic".into(), prefix)]);
    split.upsert(timed("mic", Source::Mic, 12_000, "It is per mile.", 200));
    let edits = split.mixed_echo_edits(&[], &prefixes, HEARD);
    assert_eq!(edits.len(), 1);
    let mut excluded = split.clone();
    excluded.choose_voice(Voice::Source(Source::Mic), Some(true));
    assert!(excluded.mixed_echo_edits(&[], &prefixes, HEARD).is_empty());
    excluded.choose_voice(Voice::Source(Source::Mic), None);
    excluded.remove(&["mic"]);
    assert!(excluded.mixed_echo_edits(&[], &prefixes, HEARD).is_empty());
    for edit in edits {
        split.apply(edit);
    }
    assert_eq!(split.get("call").unwrap().text, phrase);
    assert_eq!(split.get("mic").unwrap().text, "It is per mile.");
    let mut no_repeat = t.clone();
    no_repeat.upsert(timed(
        "mic",
        Source::Mic,
        10_000,
        &format!("{phrase} It is per day."),
        200,
    ));
    assert!(
        no_repeat
            .mixed_echo_edits(&[], &Default::default(), HEARD)
            .is_empty()
    );
    for edit in t.mixed_echo_edits(&[], &Default::default(), HEARD) {
        t.apply(edit);
    }
    let corrected = t.get("call").unwrap();
    assert_eq!(corrected.text, phrase);
    assert!(has_original_words(corrected));
    assert_eq!(corrected.words[6].start_ms, 11_220);
    assert_eq!(corrected.words[7].end_ms, 11_620);
    assert_eq!(t.get("mic").unwrap().text, "It is per mile.");
}

#[test]
fn similar_questions_on_different_devices_need_independent_echo_evidence() {
    let t = mixed(
        "Did we agree to send the updated report to the board this week? Yes.",
        "Did you agree to send the updated report to the board this week?",
    );
    for spans in [
        &[][..],
        &[(0, 9_000)],
        &[(0, 11_000), (11_000, 16_000)],
        &[(10_010, 16_000)],
    ] {
        assert!(
            t.mixed_echo_edits(&[], &Default::default(), spans)
                .is_empty()
        );
    }
    assert_eq!(t.mixed_echo_edits(&[], &Default::default(), HEARD).len(), 1);
}

#[test]
fn parse_line_rejects_null_op_and_keeps_legacy_utterances() {
    assert!(parse_line(r#"{"op":null,"id":"u1","text":"hi"}"#).is_none());
    assert!(parse_line(r#"{"op":"unknownOp","id":"u1"}"#).is_none());
    assert!(parse_line(r#"{"id":"","text":"hi"}"#).is_none());
    let legacy = parse_line(
        r#"{"id":"u1","source":"mic","startMs":10,"endMs":20,"text":"hi","isFinal":true}"#,
    );
    assert!(matches!(legacy, Some(LogLine::Upsert { ref utterance }) if utterance.id == "u1"));
}

#[test]
fn id_index_stays_consistent_across_upserts_removals_and_reassignments() {
    let mut t = Transcript::new();
    for i in (0..20u64).rev() {
        t.upsert(Utterance {
            id: format!("u-{i}"),
            source: Source::Mic,
            start_ms: i * 1000,
            end_ms: i * 1000 + 500,
            text: format!("line {i}"),
            is_final: i % 2 == 0,
            ..Default::default()
        });
    }
    assert_eq!(t.len(), 20);
    t.upsert(Utterance {
        id: "u-10".into(),
        source: Source::Mic,
        start_ms: 25_000,
        end_ms: 26_000,
        text: "moved".into(),
        is_final: true,
        ..Default::default()
    });
    assert_eq!(t.get("u-10").unwrap().text, "moved");
    assert_eq!(t.retract_partials(Source::Mic), 10);
    let ids: Vec<String> = (0..10).map(|i| format!("u-{}", i * 2)).collect();
    let assign: Vec<(String, u32)> = ids
        .iter()
        .enumerate()
        .map(|(k, id)| (id.clone(), k as u32 + 1))
        .collect();
    assert_eq!(t.assign_speakers(&assign), 10);
    for (id, spk) in &assign {
        assert_eq!(t.get(id).unwrap().speaker_id, Some(*spk));
    }
    assert_eq!(t.remove(&ids[..9]), 9);
    assert_eq!(t.len(), 1);
    assert_eq!(t.get("u-18").unwrap().speaker_id, Some(10));
}

#[test]
#[ignore]
fn bench_echo_suppression_incremental() {
    let mut transcript = Transcript::new();
    let config = EchoConfig::default();
    let mut durations_ms = Vec::with_capacity(1_500);
    let started = std::time::Instant::now();
    let mut removed = 0usize;
    for i in 0..1_500u64 {
        let source = if i % 2 == 0 {
            Source::System
        } else {
            Source::Mic
        };
        let prefix = if source == Source::System {
            "call"
        } else {
            "mic"
        };
        let text = format!("{prefix} line {i} alpha beta gamma delta epsilon zeta eta theta iota");
        let line = timed(&format!("u{i}"), source, i * 2_000, &text, 280);
        let at = std::time::Instant::now();
        transcript.upsert(line);
        let report = transcript.suppress_echo_in(&config, &[]);
        durations_ms.push(at.elapsed().as_secs_f64() * 1_000.0);
        removed += report.removed.len();
    }
    let total = started.elapsed();
    durations_ms.sort_by(|a, b| a.total_cmp(b));
    let p99 = durations_ms[(durations_ms.len() * 99).div_ceil(100) - 1];
    let p50 = durations_ms[durations_ms.len() / 2];
    let max = durations_ms[durations_ms.len() - 1];
    println!(
        "bench_echo_suppression_incremental total_ms={:.3} p50_ms={:.3} p99_ms={:.3} max_ms={:.3} utterances={} removed={removed}",
        total.as_secs_f64() * 1_000.0,
        p50,
        p99,
        max,
        transcript.len()
    );
}

#[test]
fn incremental_echo_suppression_matches_a_fresh_transcript() {
    let config = EchoConfig::default();
    let mut transcript = Transcript::new();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rand = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    let phrases = [
        "Can you hear us?",
        "Yes, clearly.",
        "Yes.",
        "four one five two nine",
        "alpha beta gamma delta epsilon",
        "the squire was not pleased with the answer",
        "Merci.",
        "Soft heart,",
    ];
    let mut spans: Vec<(u64, u64)> = Vec::new();
    for step in 0..320 {
        match rand() % 8 {
            0..=4 => {
                let id = format!("u{}", rand() % 48);
                let source = if rand() % 2 == 0 {
                    Source::System
                } else {
                    Source::Mic
                };
                let slot = (rand() % 30) as u64;
                let start = slot * 1_200 + (rand() % 5) as u64 * 120;
                let text = phrases[(rand() % phrases.len() as u32) as usize];
                let mut line = if rand() % 5 == 0 {
                    utt(&id, source, start, start + 1_300, text, rand() % 6 != 0)
                } else {
                    timed(&id, source, start, text, 140 + (rand() % 4) as u64 * 60)
                };
                line.is_final = rand() % 6 != 0;
                transcript.upsert(line);
            }
            5 => {
                let id = format!("u{}", rand() % 48);
                transcript.remove(&[id]);
            }
            6 if rand() % 4 == 0 => {
                spans.push((
                    (rand() % 30) as u64 * 1_200,
                    (rand() % 30) as u64 * 1_200 + 2_400,
                ));
            }
            _ => {}
        }
        let active_spans: &[(u64, u64)] = if rand() % 5 == 0 { &spans } else { &[] };
        let mut fresh = Transcript::new();
        for line in transcript.utterances() {
            fresh.upsert(line.clone());
        }
        let expected = fresh.suppress_echo_in(&config, active_spans);
        let actual = transcript.suppress_echo_in(&config, active_spans);
        assert_eq!(actual.removed, expected.removed, "step {step} removed");
        assert_eq!(actual.trimmed, expected.trimmed, "step {step} trimmed");
        assert_eq!(actual.heard, expected.heard, "step {step} heard");
        assert_eq!(
            actual.heard_at_ms, expected.heard_at_ms,
            "step {step} heard_at"
        );
        assert_eq!(transcript, fresh, "step {step} transcript");
        let again = transcript.suppress_echo_in(&config, active_spans);
        assert_eq!(again, EchoReport::default(), "step {step} second pass");
    }
}

#[test]
fn a_changed_call_rechecks_a_kept_microphone_line() {
    let config = EchoConfig::default();
    let mut transcript = Transcript::new();
    let mic = timed(
        "mic",
        Source::Mic,
        10_000,
        "alpha beta gamma delta epsilon",
        200,
    );
    let wrong = timed(
        "call",
        Source::System,
        10_050,
        "one two three four five",
        200,
    );
    transcript.upsert(mic);
    transcript.upsert(wrong);
    assert!(transcript.suppress_echo_in(&config, &[]).removed.is_empty());
    let right = timed(
        "call",
        Source::System,
        10_050,
        "alpha beta gamma delta epsilon",
        200,
    );
    transcript.upsert(right);
    let report = transcript.suppress_echo_in(&config, &[]);
    assert_eq!(report.removed, vec!["mic".to_string()]);
    assert!(report.heard);
}

#[test]
fn removed_calls_recheck_previously_kept_mics() {
    let config = EchoConfig::default();
    let mut transcript = Transcript::new();
    let call = timed(
        "call",
        Source::System,
        10_000,
        "alpha beta gamma delta epsilon",
        200,
    );
    let mic = timed(
        "mic",
        Source::Mic,
        10_050,
        "alpha beta gamma delta epsilon",
        200,
    );
    transcript.upsert(call);
    transcript.upsert(mic);
    assert_eq!(
        transcript.suppress_echo_in(&config, &[]).removed,
        vec!["mic".to_string()]
    );
    let mut fresh = Transcript::new();
    for line in transcript.utterances() {
        fresh.upsert(line.clone());
    }
    assert_eq!(
        transcript.suppress_echo_in(&config, &[]),
        fresh.suppress_echo_in(&config, &[])
    );
}

mod legacy {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[derive(Clone, Debug)]
    struct Cache {
        config: EchoConfig,
        short_spans: Vec<(u64, u64)>,
        calls: Vec<Call>,
        far: Vec<TimedWord>,
        mic_words: HashMap<String, Vec<TimedWord>>,
        seen: HashSet<String>,
        dirty: HashSet<String>,
    }

    #[derive(Clone, Debug)]
    struct Call {
        id: String,
        start_ms: u64,
        words: Vec<TimedWord>,
    }

    struct Side {
        is_mic: bool,
        is_call: bool,
        call: Option<Call>,
    }

    pub(super) struct LegacyTranscript {
        pub(super) transcript: Transcript,
        cache: Option<Cache>,
    }

    impl LegacyTranscript {
        pub(super) fn new() -> Self {
            Self {
                transcript: Transcript::new(),
                cache: None,
            }
        }

        pub(super) fn upsert(&mut self, utterance: Utterance) -> bool {
            let id = utterance.id.clone();
            let old = self
                .transcript
                .get(&id)
                .and_then(|existing| self.echo_side(existing));
            let new = self.echo_side_for(&utterance);
            let changed = self.transcript.upsert(utterance);
            if changed && let (Some(cache), Some(new)) = (self.cache.as_mut(), new) {
                update_cache(cache, &self.transcript.utterances, &id, old, new);
            }
            changed
        }

        pub(super) fn remove<S: AsRef<str>>(&mut self, ids: &[S]) -> usize {
            if ids.is_empty() {
                return 0;
            }
            let removed_ids: Vec<String> = if ids.len() <= 8 {
                let mut positions: Vec<usize> = ids
                    .iter()
                    .filter_map(|id| self.transcript.id_index.get(id.as_ref()).copied())
                    .collect();
                positions.sort_unstable();
                positions.dedup();
                positions
                    .iter()
                    .map(|&pos| self.transcript.utterances[pos].id.clone())
                    .collect()
            } else if self.cache.is_some() {
                let set: HashSet<&str> = ids.iter().map(AsRef::as_ref).collect();
                self.transcript
                    .utterances
                    .iter()
                    .filter(|u| set.contains(u.id.as_str()))
                    .map(|u| u.id.clone())
                    .collect()
            } else {
                Vec::new()
            };
            let removed = self.transcript.remove(ids);
            if removed > 0
                && let Some(cache) = self.cache.as_mut()
            {
                let mut call_starts = Vec::new();
                let mut word_starts = Vec::new();
                let mut calls_removed = false;
                for id in &removed_ids {
                    cache.seen.remove(id.as_str());
                    cache.dirty.remove(id.as_str());
                    cache.mic_words.remove(id.as_str());
                    if let Some(pos) = cache.calls.iter().position(|call| call.id == *id) {
                        let call = cache.calls.remove(pos);
                        call_starts.push(call.start_ms);
                        word_starts.extend(call.words.iter().map(|word| word.start_ms));
                        calls_removed = true;
                    }
                }
                if calls_removed {
                    rebuild_far(cache);
                }
                mark_dirty(
                    cache,
                    &self.transcript.utterances,
                    &call_starts,
                    &word_starts,
                );
            }
            removed
        }

        pub(super) fn retract_partials(&mut self, source: Source) -> usize {
            let removed = self.transcript.retract_partials(source);
            if removed > 0 {
                self.cache = None;
            }
            removed
        }

        pub(super) fn suppress_echo_in(
            &mut self,
            config: &EchoConfig,
            short_spans: &[(u64, u64)],
        ) -> EchoReport {
            let cache_matches = self.cache.as_ref().is_some_and(|cache| {
                cache.config == *config && cache.short_spans.as_slice() == short_spans
            });
            if !cache_matches {
                let cache = build_cache(&self.transcript.utterances, config, short_spans);
                self.cache = Some(cache);
            }
            if self
                .cache
                .as_ref()
                .is_none_or(|cache| cache.calls.is_empty())
            {
                return EchoReport::default();
            }
            let mut cache = self.cache.take().unwrap();
            let mut heard_at_ms = Vec::new();
            let mut echoes = Vec::new();
            let mut replies = Vec::new();
            for mic in self
                .transcript
                .utterances
                .iter()
                .filter(|u| u.source == Source::Mic)
            {
                let id = mic.id.as_str();
                if cache.seen.contains(id) && !cache.dirty.contains(id) {
                    continue;
                }
                if !cache.mic_words.contains_key(id) {
                    let words = timed_words(mic);
                    cache.mic_words.insert(mic.id.clone(), words);
                }
                let mut short_hit = false;
                {
                    let words = cache.mic_words.get(id).unwrap();
                    if words.len() < ECHO_MIN_WORDS {
                        let judged = short_spans
                            .iter()
                            .any(|&(from, until)| (from..until).contains(&mic.start_ms));
                        short_hit = judged && short_echo(words, &cache.far);
                    } else if words.len() <= config.max_words {
                        let from = mic.start_ms.saturating_sub(config.slack_ms);
                        let to = mic.end_ms.saturating_add(ECHO_EARLY_SLACK_MS);
                        let first_call = cache.calls.partition_point(|call| call.start_ms < from);
                        let mut trimmed = false;
                        if mic.is_final {
                            for call in cache.calls[first_call..]
                                .iter()
                                .take_while(|call| call.start_ms <= to)
                            {
                                let Some(utterance) = self.transcript.get(&call.id) else {
                                    continue;
                                };
                                if let Some((reply, at)) = split_echo(mic, utterance) {
                                    heard_at_ms.push(at);
                                    replies.push((reply, call.id.clone()));
                                    trimmed = true;
                                    break;
                                }
                            }
                        }
                        if !trimmed {
                            let first = cache.far.partition_point(|w| w.start_ms < from);
                            let within = cache.far[first..].partition_point(|w| w.start_ms <= to);
                            let end = first + within.min(config.max_words.saturating_mul(2));
                            let overlapping = &cache.far[first..end];
                            if !overlapping.is_empty()
                                && words.len() as f64
                                    <= overlapping.len() as f64 * config.max_mic_ratio
                                && let Some((common, (mic_first, far_first), far_last)) =
                                    align(words, overlapping)
                            {
                                let start = words[mic_first].start_ms;
                                let lags = start.saturating_add(ECHO_EARLY_SLACK_MS)
                                    >= overlapping[far_first].start_ms;
                                let during = start < overlapping[far_last].start_ms;
                                if lags
                                    && during
                                    && common as f64 >= config.min_containment * words.len() as f64
                                {
                                    heard_at_ms.push(mic.start_ms);
                                    echoes.push(mic.id.clone());
                                }
                            }
                        }
                    }
                }
                if short_hit {
                    echoes.push(mic.id.clone());
                }
                cache.seen.insert(mic.id.clone());
                cache.dirty.remove(id);
            }
            self.cache = Some(cache);
            self.remove(&echoes);
            let mut trimmed = Vec::new();
            for (reply, call) in replies {
                trimmed.push(LogLine::TrimEcho {
                    mic: reply.id.clone(),
                    call,
                });
                self.upsert(reply);
            }
            EchoReport {
                removed: echoes,
                trimmed,
                heard: !heard_at_ms.is_empty(),
                heard_at_ms,
            }
        }

        fn echo_side(&self, utterance: &Utterance) -> Option<Side> {
            let cache = self.cache.as_ref()?;
            let is_mic = utterance.source == Source::Mic;
            let is_call = utterance.source == Source::System && utterance.is_final;
            let call = is_call.then(|| {
                cache
                    .calls
                    .iter()
                    .find(|call| call.id == utterance.id)
                    .cloned()
                    .unwrap_or_else(|| Call {
                        id: utterance.id.clone(),
                        start_ms: utterance.start_ms,
                        words: timed_words(utterance),
                    })
            });
            Some(Side {
                is_mic,
                is_call,
                call,
            })
        }

        fn echo_side_for(&self, utterance: &Utterance) -> Option<Side> {
            self.cache.as_ref()?;
            let is_mic = utterance.source == Source::Mic;
            let is_call = utterance.source == Source::System && utterance.is_final;
            let call = is_call.then(|| Call {
                id: utterance.id.clone(),
                start_ms: utterance.start_ms,
                words: timed_words(utterance),
            });
            Some(Side {
                is_mic,
                is_call,
                call,
            })
        }
    }

    fn build_cache(
        utterances: &[Utterance],
        config: &EchoConfig,
        short_spans: &[(u64, u64)],
    ) -> Cache {
        let mut calls = Vec::new();
        let mut far = Vec::new();
        for utterance in utterances {
            if utterance.source == Source::System && utterance.is_final {
                let words = timed_words(utterance);
                far.extend(words.iter().cloned());
                calls.push(Call {
                    id: utterance.id.clone(),
                    start_ms: utterance.start_ms,
                    words,
                });
            }
        }
        far.sort_by_key(|word| word.start_ms);
        Cache {
            config: *config,
            short_spans: short_spans.to_vec(),
            calls,
            far,
            mic_words: HashMap::new(),
            seen: HashSet::new(),
            dirty: HashSet::new(),
        }
    }

    fn rebuild_far(cache: &mut Cache) {
        let mut far = Vec::new();
        for call in &cache.calls {
            far.extend(call.words.iter().cloned());
        }
        far.sort_by_key(|word| word.start_ms);
        cache.far = far;
    }

    fn mark_dirty(
        cache: &mut Cache,
        utterances: &[Utterance],
        call_starts: &[u64],
        word_starts: &[u64],
    ) {
        if cache.seen.is_empty() || (call_starts.is_empty() && word_starts.is_empty()) {
            return;
        }
        let slack = cache.config.slack_ms;
        for utterance in utterances {
            if utterance.source != Source::Mic || !cache.seen.contains(utterance.id.as_str()) {
                continue;
            }
            let from = utterance.start_ms.saturating_sub(slack);
            let to = utterance.end_ms.saturating_add(ECHO_EARLY_SLACK_MS);
            let mut affected = call_starts
                .iter()
                .any(|&start| start >= from && start <= to)
                || word_starts
                    .iter()
                    .any(|&start| start >= from && start <= to);
            if !affected
                && !word_starts.is_empty()
                && let Some(words) = cache.mic_words.get(utterance.id.as_str())
            {
                affected = words.iter().any(|word| {
                    let word_from = word.start_ms.saturating_sub(SHORT_ECHO_LAG_MS);
                    let word_to = word.start_ms.saturating_add(ECHO_EARLY_SLACK_MS);
                    word_starts
                        .iter()
                        .any(|&start| start >= word_from && start <= word_to)
                });
            }
            if affected {
                cache.dirty.insert(utterance.id.clone());
            }
        }
    }

    fn update_cache(
        cache: &mut Cache,
        utterances: &[Utterance],
        id: &str,
        old: Option<Side>,
        new: Side,
    ) {
        let mut call_starts = Vec::new();
        let mut word_starts = Vec::new();
        let mut rebuild = false;
        if let Some(old) = old {
            if old.is_mic {
                cache.mic_words.remove(id);
                cache.seen.remove(id);
                cache.dirty.remove(id);
            }
            if old.is_call {
                if let Some(call) = old.call {
                    call_starts.push(call.start_ms);
                    word_starts.extend(call.words.iter().map(|word| word.start_ms));
                }
                if let Some(pos) = cache.calls.iter().position(|call| call.id == id) {
                    cache.calls.remove(pos);
                }
                rebuild = true;
            }
        }
        if new.is_call {
            let call = new.call.unwrap();
            call_starts.push(call.start_ms);
            word_starts.extend(call.words.iter().map(|word| word.start_ms));
            let pos = cache
                .calls
                .partition_point(|item| (item.start_ms, item.id.as_str()) < (call.start_ms, id));
            let appended = pos == cache.calls.len();
            let sorted = call
                .words
                .windows(2)
                .all(|window| window[0].start_ms <= window[1].start_ms);
            let after = cache.far.last().is_none_or(|last| {
                call.words
                    .first()
                    .is_none_or(|first| first.start_ms >= last.start_ms)
            });
            let extent = call.words.clone();
            cache.calls.insert(pos, call);
            if rebuild || !appended || !sorted || !after {
                rebuild = true;
            } else {
                cache.far.extend(extent);
            }
        } else if new.is_mic {
            cache.dirty.insert(id.to_string());
        } else {
            cache.dirty.remove(id);
        }
        if rebuild {
            rebuild_far(cache);
        }
        mark_dirty(cache, utterances, &call_starts, &word_starts);
    }
}

#[test]
fn indexed_echo_cache_matches_legacy_across_random_live_operations() {
    let texts = [
        "Can you hear us?",
        "Yes, clearly.",
        "Yes.",
        "four one five two nine",
        "alpha beta gamma delta epsilon",
        "the squire was not pleased with the answer",
        "Merci.",
        "Soft heart,",
        "one two three four",
        "we should move the lunch to next Thursday because the vendors needs more time",
    ];
    let configs = [
        EchoConfig::default(),
        EchoConfig {
            slack_ms: 250,
            short_echoes: true,
            ..EchoConfig::default()
        },
        EchoConfig {
            slack_ms: 0,
            max_words: 24,
            min_containment: 0.5,
            max_mic_ratio: 2.0,
            short_echoes: true,
        },
    ];
    for seed in [1u64, 7, 29, 101] {
        let mut rng = crate::test_rng::Rng::new(seed);
        let mut actual = Transcript::new();
        let mut legacy = legacy::LegacyTranscript::new();
        let mut spans: Vec<(u64, u64)> = Vec::new();
        for step in 0..900 {
            match rng.below(10) {
                0..=5 => {
                    let id = format!("u{}", rng.below(64));
                    let source = if rng.chance(50) {
                        Source::System
                    } else {
                        Source::Mic
                    };
                    let start = rng.below(40) * 850 + rng.below(5) * 170;
                    let text = texts[rng.below(texts.len() as u64) as usize];
                    let mut line = match rng.below(6) {
                        0 => utt(&id, source, start, start + 1_100, text, rng.chance(60)),
                        1 => {
                            let mut line = timed(&id, source, start, text, 90 + rng.below(5) * 55);
                            line.is_final = rng.chance(75);
                            if rng.below(5) == 0 {
                                line.words.reverse();
                            }
                            line
                        }
                        2 => {
                            let mut line = timed(&id, source, start, text, 120 + rng.below(4) * 70);
                            line.words.clear();
                            line
                        }
                        3 => {
                            let mut line = timed(&id, source, start, text, 100 + rng.below(4) * 60);
                            if rng.chance(40) {
                                line.words[0].start_ms = start.saturating_sub(400);
                            }
                            line.is_final = rng.chance(70);
                            line
                        }
                        _ => timed(&id, source, start, text, 110 + rng.below(4) * 65),
                    };
                    if rng.chance(10) {
                        line.speaker = Some(format!("spk{}", rng.below(3)));
                        line.speaker_id = Some(rng.below(4) as u32);
                    }
                    let a = actual.upsert(line.clone());
                    let b = legacy.upsert(line);
                    assert_eq!(a, b, "seed {seed} step {step} upsert accepted");
                }
                6 => {
                    let id = format!("u{}", rng.below(64));
                    let a = actual.remove(std::slice::from_ref(&id));
                    let b = legacy.remove(std::slice::from_ref(&id));
                    assert_eq!(a, b, "seed {seed} step {step} remove one");
                }
                7 if rng.below(3) == 0 => {
                    let ids: Vec<String> = (0..10).map(|_| format!("u{}", rng.below(64))).collect();
                    let a = actual.remove(&ids);
                    let b = legacy.remove(&ids);
                    assert_eq!(a, b, "seed {seed} step {step} remove many");
                }
                8 if rng.below(4) == 0 => {
                    spans.push((rng.below(40) * 850, rng.below(40) * 850 + 2_550));
                    if spans.len() > 4 {
                        spans.remove(0);
                    }
                }
                9 if rng.below(8) == 0 => {
                    let source = if rng.chance(50) {
                        Source::Mic
                    } else {
                        Source::System
                    };
                    let a = actual.retract_partials(source);
                    let b = legacy.retract_partials(source);
                    assert_eq!(a, b, "seed {seed} step {step} retract");
                }
                _ => {}
            }
            let config = &configs[(rng.below(configs.len() as u64)) as usize];
            let active_spans: &[(u64, u64)] = if rng.chance(35) { &spans } else { &[] };
            let expected = legacy.suppress_echo_in(config, active_spans);
            let got = actual.suppress_echo_in(config, active_spans);
            assert_eq!(got, expected, "seed {seed} step {step} report");
            assert_eq!(
                actual, legacy.transcript,
                "seed {seed} step {step} transcript"
            );
            let again = actual.suppress_echo_in(config, active_spans);
            assert_eq!(
                again,
                EchoReport::default(),
                "seed {seed} step {step} repeat"
            );
        }
    }
}

#[test]
#[ignore]
fn bench_echo_cache_squeeze_call_upserts() {
    fn median(values: &mut [f64]) -> f64 {
        values.sort_by(|a, b| a.total_cmp(b));
        values[values.len() / 2]
    }

    fn run_scenario(label: &str, call_count: usize, words_per_call: usize, timed_runs: usize) {
        let config = EchoConfig::default();
        let mic_words = [
            "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
            "uniform",
        ];
        let call_words = [
            "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa",
        ];
        let mic_count = 2_000usize;
        let call_upserts = 500usize;
        let make_call = |idx: usize, revision: usize| {
            let words: Vec<&str> = (0..words_per_call)
                .map(|j| call_words[(idx + j + revision) % call_words.len()])
                .collect();
            let text = words.join(" ");
            let start = idx as u64 * 20_000 + (revision as u64 % 3) * 25;
            timed(&format!("call{idx}"), Source::System, start, &text, 220)
        };
        let build = || {
            let mut transcript = Transcript::new();
            for i in 0..mic_count {
                let text = format!(
                    "{} {} {} {} {}",
                    mic_words[i % mic_words.len()],
                    mic_words[(i + 1) % mic_words.len()],
                    mic_words[(i + 2) % mic_words.len()],
                    mic_words[(i + 3) % mic_words.len()],
                    mic_words[(i + 4) % mic_words.len()],
                );
                transcript.upsert(timed(
                    &format!("mic{i}"),
                    Source::Mic,
                    i as u64 * 300,
                    &text,
                    130,
                ));
            }
            for idx in 0..call_count {
                transcript.upsert(make_call(idx, 0));
            }
            transcript
        };
        let mut setup_ms = Vec::new();
        let mut updates_ms = Vec::new();
        let mut last_counts = (0usize, 0usize, 0usize);
        for run in 0..=timed_runs {
            let setup_started = std::time::Instant::now();
            let mut transcript = build();
            let initial = transcript.suppress_echo_in(&config, &[]);
            let setup_elapsed = setup_started.elapsed();
            let updates_started = std::time::Instant::now();
            let mut removed = initial.removed.len();
            let mut trimmed = initial.trimmed.len();
            let mut heard = usize::from(initial.heard);
            for step in 0..call_upserts {
                let idx = step % call_count;
                transcript.upsert(make_call(idx, step + 1));
                let report = transcript.suppress_echo_in(&config, &[]);
                removed += report.removed.len();
                trimmed += report.trimmed.len();
                heard += usize::from(report.heard);
            }
            let updates_elapsed = updates_started.elapsed();
            last_counts = (removed, trimmed, heard);
            if run > 0 {
                setup_ms.push(setup_elapsed.as_secs_f64() * 1_000.0);
                updates_ms.push(updates_elapsed.as_secs_f64() * 1_000.0);
            }
        }
        let setup_median = median(&mut setup_ms);
        let updates_median = median(&mut updates_ms);
        let (removed, trimmed, heard) = last_counts;
        println!(
            "bench_echo_cache_squeeze scenario={label} mics={mic_count} call_words={} call_upserts={call_upserts} suppressions={} timed_runs={timed_runs} setup_ms_median={setup_median:.3} setup_ms_min={:.3} setup_ms_max={:.3} updates_ms_median={updates_median:.3} updates_ms_min={:.3} updates_ms_max={:.3} total_ms_median={:.3} removed={removed} trimmed={trimmed} heard={heard}",
            call_count * words_per_call,
            call_upserts + 1,
            setup_ms[0],
            setup_ms[setup_ms.len() - 1],
            updates_ms[0],
            updates_ms[updates_ms.len() - 1],
            setup_median + updates_median,
        );
    }

    run_scenario("fragmented", 30, 10, 5);
    run_scenario("long_call", 1, 300, 3);
}

#[test]
fn stale_partials_uses_the_partial_index_and_matches_a_full_scan() {
    let mut t = Transcript::new();
    t.upsert(utt("m1", Source::Mic, 0, 100, "one", true));
    t.upsert(utt("m2", Source::Mic, 1_000, 1_500, "two", false));
    t.upsert(utt("m3", Source::Mic, 2_000, 2_200, "three", false));
    t.upsert(utt("s1", Source::System, 500, 900, "call", false));
    let naive = |t: &Transcript, source: Source, end: u64, except: &str| -> Vec<String> {
        t.utterances()
            .iter()
            .filter(|u| !u.is_final && u.source == source && u.start_ms < end && u.id != except)
            .map(|u| u.id.clone())
            .collect()
    };
    for (source, end, except) in [
        (Source::Mic, 2_100, "m3"),
        (Source::Mic, 3_000, ""),
        (Source::System, 1_000, "nope"),
    ] {
        assert_eq!(
            t.stale_partials(source, end, except),
            naive(&t, source, end, except)
        );
    }
    t.upsert(utt("m3", Source::Mic, 2_000, 2_200, "three", true));
    assert_eq!(
        t.stale_partials(Source::Mic, 3_000, ""),
        naive(&t, Source::Mic, 3_000, "")
    );
    t.retract_partials(Source::Mic);
    assert_eq!(
        t.stale_partials(Source::Mic, 3_000, ""),
        Vec::<String>::new()
    );
    assert_eq!(
        t.stale_partials(Source::System, 1_000, ""),
        vec!["s1".to_string()]
    );
    t.remove(&["s1"]);
    assert_eq!(
        t.stale_partials(Source::System, 1_000, ""),
        Vec::<String>::new()
    );
}

#[test]
fn change_log_tracks_edits_and_falls_back_after_overflow() {
    let mut t = Transcript::new();
    let identity = t.identity();
    assert_eq!(t.revision(), 0);
    assert_eq!(t.changes_since(0).map(<[Change]>::len), Some(0));
    t.upsert(utt("a", Source::Mic, 0, 100, "one", false));
    let rev1 = t.revision();
    t.upsert(utt("a", Source::Mic, 0, 100, "one two", false));
    let changes = t.changes_since(rev1).unwrap();
    assert_eq!(changes.len(), 1);
    match &changes[0] {
        Change::Utterance { id, old, new } => {
            assert_eq!(id, "a");
            assert_eq!(old.as_ref().unwrap().speaker_id, None);
            assert!(new.is_some());
        }
        Change::Reset => panic!("expected an utterance change"),
    }
    assert!(t.upsert(utt("a", Source::Mic, 0, 100, "late", true)));
    let rev = t.revision();
    t.rename_speaker("Nobody", "Someone");
    assert_eq!(t.revision(), rev, "no-op renames do not bump the log");
    t.set_speaker_label_for_source(Source::System, Some("Call".into()));
    assert!(matches!(t.changes_since(rev).unwrap(), [Change::Reset]));
    let cloned = t.clone();
    assert_ne!(cloned.identity(), identity);
    assert_eq!(cloned.utterances(), t.utterances());
    assert_eq!(cloned.changes_since(rev), t.changes_since(rev));
    let mut burst = Transcript::new();
    for n in 0..700u64 {
        burst.upsert(utt(
            &format!("b{n}"),
            Source::Mic,
            n * 100,
            n * 100 + 50,
            "word",
            true,
        ));
    }
    assert!(burst.changes_since(0).is_none());
    let recent = burst.revision();
    burst.upsert(utt("tail", Source::Mic, 900_000, 900_100, "end", true));
    assert_eq!(burst.changes_since(recent).map(<[Change]>::len), Some(1));
    assert!(burst.changes_since(burst.revision() + 1).is_none());
}

#[test]
fn store_mutations_keep_indexes_and_speaking_order_exact() {
    let mut state = 17u64;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    };
    let mut t = Transcript::new();
    let mut id = 0usize;
    let texts = ["alpha", "beta", "  ", "gamma delta", "epsilon"];
    let naive_speaking = |t: &Transcript| -> Vec<u32> {
        let mut ids = Vec::new();
        for u in t.utterances() {
            if let Some(speaker) = u.speaker_id
                && !u.text.trim().is_empty()
                && !ids.contains(&speaker)
            {
                ids.push(speaker);
            }
        }
        ids
    };
    let check = |t: &Transcript| {
        let mut previous: Option<(u64, Source, &str)> = None;
        for (index, u) in t.utterances().iter().enumerate() {
            let key = (u.start_ms, u.source, u.id.as_str());
            if let Some(prev) = previous {
                assert!(prev <= key, "utterances stay sorted");
            }
            previous = Some(key);
            assert_eq!(t.index_of(&u.id), Some(index));
            assert_eq!(
                t.get(&u.id).map(|found| found as *const _),
                Some(u as *const _)
            );
        }
    };
    for step in 0..600 {
        match next() % 10 {
            0..=4 => {
                let name = if next() % 3 == 0 {
                    format!("e{}", next() % 40)
                } else {
                    t.utterances()
                        .get((next() as usize) % t.utterances().len().max(1))
                        .map_or_else(|| format!("new{step}"), |u| u.id.clone())
                };
                let mut line = utt(
                    &name,
                    if next() % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    },
                    (next() % 50) * 700,
                    0,
                    texts[(next() as usize) % texts.len()],
                    next() % 3 != 0,
                );
                line.start_ms += next() % 300;
                line.end_ms = line.start_ms + 100 + next() % 900;
                line.speaker = (next() % 3 == 0).then(|| "Dana".to_string());
                line.speaker_id = (next() % 4 != 0).then(|| 1 + (next() % 5) as u32);
                t.upsert(line);
                id += 1;
            }
            5 => {
                let count = t.len();
                if count > 0 {
                    let pick = t.utterances()[(next() as usize) % count].id.clone();
                    t.upsert(utt(&pick, Source::Mic, 0, 10, "moved", true));
                }
            }
            6 => {
                let count = t.len();
                if count > 0 {
                    let pick = t.utterances()[(next() as usize) % count].id.clone();
                    t.remove(&[pick]);
                }
            }
            7 => {
                t.retract_partials(if next() % 2 == 0 {
                    Source::Mic
                } else {
                    Source::System
                });
            }
            8 => {
                let mut assign = Vec::new();
                for u in t.utterances() {
                    if next() % 7 == 0 {
                        assign.push((u.id.clone(), 1 + (next() % 4) as u32));
                    }
                }
                t.assign_speakers(&assign);
            }
            _ => {
                let pick = t
                    .utterances()
                    .get((next() as usize) % t.utterances().len().max(1))
                    .map(|u| u.id.clone())
                    .unwrap_or_else(|| format!("gone{id}"));
                let source = if next() % 2 == 0 {
                    Source::Mic
                } else {
                    Source::System
                };
                let end = (next() % 50) * 700;
                let except = if next() % 2 == 0 { pick.as_str() } else { "" };
                let found = t.stale_partials(source, end, except);
                let naive: Vec<String> = t
                    .utterances()
                    .iter()
                    .filter(|u| {
                        !u.is_final && u.source == source && u.start_ms < end && u.id != except
                    })
                    .map(|u| u.id.clone())
                    .collect();
                assert_eq!(found, naive);
            }
        }
        check(&t);
        assert_eq!(t.speaking_ids(), naive_speaking(&t));
    }
}

fn baseline_turns(transcript: &Transcript) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut included = vec![false; transcript.utterances.len()];
    for (index, u) in transcript.utterances.iter().enumerate() {
        if included[index] || u.text.trim().is_empty() {
            continue;
        }
        let filled = super::filled_pauses(&transcript.utterances, index);
        let (text, inserts) = filled
            .as_ref()
            .map_or((u.text.trim(), &[][..]), |(text, inserts)| {
                (text.trim(), inserts.as_slice())
            });
        for &i in inserts {
            included[i] = true;
        }
        let ids = std::iter::once(u.id.clone())
            .chain(inserts.iter().map(|&i| transcript.utterances[i].id.clone()));
        if let Some(last) = turns.last_mut()
            && last.source == u.source
            && last.speaker == u.speaker
            && last.speaker_id == u.speaker_id
            && u.start_ms.saturating_sub(last.end_ms) < TURN_GAP_MS
        {
            last.text.push(' ');
            last.text.push_str(text);
            last.end_ms = last.end_ms.max(u.end_ms);
            last.utterance_ids.extend(ids);
            continue;
        }
        turns.push(Turn {
            source: u.source,
            speaker: u.speaker.clone(),
            speaker_id: u.speaker_id,
            start_ms: u.start_ms,
            end_ms: u.end_ms,
            text: text.to_string(),
            utterance_ids: ids.collect(),
        });
    }
    turns
}

#[test]
#[ignore]
fn bench_turn_extraction() {
    for turns_count in [2000usize, 5000usize] {
        let mut t = Transcript::new();
        for i in 0..turns_count {
            let source = if i % 2 == 0 {
                Source::Mic
            } else {
                Source::System
            };
            let speaker = (i % 3 == 0).then(|| format!("Jordan {}", i % 5));
            t.upsert(Utterance {
                id: format!("u{i}"),
                source,
                speaker,
                speaker_id: (i % 3 != 0).then_some((i % 4) as u32 + 1),
                start_ms: i as u64 * 4_000,
                end_ms: i as u64 * 4_000 + 3_000,
                text: format!("Line number {i} discusses the quarterly roadmap and key decisions for the team."),
                is_final: true,
                ..Utterance::default()
            });
        }
        t.upsert(Utterance {
            id: "live".into(),
            source: Source::Mic,
            speaker_id: Some(1),
            start_ms: turns_count as u64 * 4_000,
            end_ms: turns_count as u64 * 4_000 + 1_000,
            text: "streaming words".into(),
            is_final: false,
            ..Utterance::default()
        });
        let expected = baseline_turns(&t);
        let mut seen = 0usize;
        t.visit_turns(|_| seen += 1);
        assert_eq!(seen, expected.len());
        let mut old_us = Vec::new();
        let mut new_us = Vec::new();
        for _ in 0..40 {
            let started = std::time::Instant::now();
            let owned = baseline_turns(&t);
            std::hint::black_box(&owned);
            old_us.push(started.elapsed().as_secs_f64() * 1_000_000.);
            let started = std::time::Instant::now();
            let mut count = 0usize;
            t.visit_turns(|turn| {
                std::hint::black_box(turn.text.len());
                count += 1;
            });
            std::hint::black_box(count);
            new_us.push(started.elapsed().as_secs_f64() * 1_000_000.);
        }
        old_us.sort_by(f64::total_cmp);
        new_us.sort_by(f64::total_cmp);
        println!(
            "turn-extract turns={turns_count} baseline_p50={:.1}us visit_p50={:.1}us ratio={:.1}x baseline_bytes_allocated_text={} ",
            old_us[old_us.len() / 2],
            new_us[new_us.len() / 2],
            old_us[old_us.len() / 2] / new_us[new_us.len() / 2],
            expected
                .iter()
                .map(|turn| turn.text.len()
                    + turn.utterance_ids.iter().map(|id| id.len()).sum::<usize>())
                .sum::<usize>(),
        );
    }
}
