use super::*;
use crate::automation::tests::one_http_response;
use cap_meetings::transcript::{LogLine, Source, Utterance, Voice, append_jsonl};
use chrono::Utc;

fn fixture() -> (tempfile::TempDir, Library, DocMeta) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(dir.path().to_owned()).unwrap();
    let mut meta = lib.create(DocKind::Meeting, Utc::now(), 43).unwrap();
    meta.title = "Planning \"next week\"".into();
    let meeting = meta.meeting.as_mut().unwrap();
    meeting.started_at = Some(meta.created_at);
    meeting.ended_at = Some(meta.created_at + chrono::Duration::seconds(42));
    meeting.duration_ms = 42_000;
    meeting.participants = vec!["Sam".into()];
    lib.save(&meta).unwrap();
    (dir, lib, meta)
}

fn config(url: &str) -> AutomationsStore {
    let desktop: crate::store::AutomationsStore = serde_json::from_value(json!({
        "rules": [
            {"id":"start", "name":"Start", "trigger":"meetingStarted", "actions":[
                {"type":"webhook","url":url,"meetingFields":["title","date","attendees","duration","transcript","summary","actionItems"]}
            ]},
            {"id":"end","name":"End","trigger":"meetingEnded", "conditions":[{"type":"durationAtLeast","secs":40}], "actions":[
                {"type":"webhook","url":url,"meetingFields":["duration","transcript"]},
                {"type":"webhook","url":"https://example.com/metadata"}
            ]},
            {"id":"ready","name":"Agent","trigger":"meetingSummaryReady", "actions":[
                {"type":"webhook","url":url,"headers":{"Authorization":"Bearer sample-token"},"meetingFields":["title","summary","actionItems"]},
                {"type":"webhook","url":"https://example.com/summary","meetingFields":["summary"]},
                {"type":"webhook","url":"https://example.com/tasks","meetingFields":["actionItems"]},
                {"type":"openFile"}
            ]},
            {"id":"off","name":"Off","trigger":"meetingSummaryReady","enabled":false,"actions":[{"type":"webhook","url":url}]}
        ]
    })).unwrap();
    super::super::parse_store(serde_json::to_value(desktop).unwrap()).unwrap()
}

fn summary() -> Document {
    Document::from_markdown(
        "## Launch\nShip on Friday.\n\n## Aufgaben\n- [ ] **Sam**: book the room\n- [ ] Send invites",
    )
}

fn saved_summary(left_out: &str) -> SavedSummary {
    SavedSummary {
        document: summary(),
        left_out: left_out.into(),
    }
}

#[test]
fn meeting_start_never_sends_later_fields_or_private_metadata() {
    let (_dir, lib, meta) = fixture();
    let store = config("https://example.com/agent");
    let mut hooks = MeetingWebhooks::default();
    hooks.plan(&meta.id, &store);
    let trigger = Trigger::MeetingStarted;
    let plan = &hooks.pending[&(meta.id.clone(), trigger)];
    let batch = prepare(&lib, &meta, trigger, None, plan, &store).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(
        batch[0].1,
        json!({"event":"meeting.started","meeting_id":meta.id,"title":meta.title,"started_at":meta.created_at,"attendees":["Sam"]})
    );
}

#[test]
fn ended_meetings_filter_excluded_voices_and_respect_duration_and_field_choices() {
    let (_dir, lib, mut meta) = fixture();
    let line = |source, text: &str| LogLine::Upsert {
        utterance: Utterance {
            id: text.into(),
            source,
            text: text.into(),
            end_ms: 1000,
            is_final: true,
            ..Default::default()
        },
    };
    let path = lib.transcript_path(&meta.id).unwrap();
    append_jsonl(
        &path,
        &[
            line(Source::Mic, "Public"),
            line(Source::System, "Private"),
            LogLine::LeaveOut {
                voice: Voice::Source(Source::System),
                out: true,
                forget: false,
            },
        ],
    )
    .unwrap();
    let store = config("https://example.com/agent");
    let mut hooks = MeetingWebhooks::default();
    hooks.plan(&meta.id, &store);
    let trigger = Trigger::MeetingEnded;
    let plan = &hooks.pending[&(meta.id.clone(), trigger)];
    let batch = prepare(&lib, &meta, trigger, None, plan, &store).unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(
        batch[0].1,
        json!({"event":"meeting.ended","meeting_id":meta.id,"duration_ms":42000,"transcript":"You: Public"})
    );
    assert_eq!(
        batch[1].1,
        json!({"event":"meeting.ended","meeting_id":meta.id})
    );
    let ready = Trigger::MeetingSummaryReady;
    let targets = &hooks.pending[&(meta.id.clone(), ready)];
    assert!(prepare(&lib, &meta, ready, Some(saved_summary("")), targets, &store).is_none());
    let current_basis = read_transcript(&lib, &meta.id).unwrap().left_out_basis();
    persist::set_notes_left_out(&mut meta, &current_basis);
    assert!(prepare(&lib, &meta, ready, Some(saved_summary("")), targets, &store).is_none());
    assert!(
        prepare(
            &lib,
            &meta,
            ready,
            Some(saved_summary(&current_basis)),
            targets,
            &store
        )
        .is_some()
    );
    std::fs::write(path, "broken\n").unwrap();
    assert!(
        prepare(&lib, &meta, trigger, None, plan, &store).unwrap()[0]
            .1
            .get("transcript")
            .is_none()
    );
    meta.meeting.as_mut().unwrap().duration_ms = 30_000;
    assert!(
        prepare(&lib, &meta, trigger, None, plan, &store)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn agent_receives_only_its_selected_fields_and_bearer_token() {
    let (url, receiver) = one_http_response("202 Accepted").await;
    let (_dir, lib, meta) = fixture();
    let store = config(&url);
    let mut hooks = MeetingWebhooks::default();
    hooks.plan(&meta.id, &store);
    let trigger = Trigger::MeetingSummaryReady;
    let plan = &hooks.pending[&(meta.id.clone(), trigger)];
    assert!(prepare(&lib, &meta, trigger, None, plan, &store).is_none());
    let mut batch = prepare(&lib, &meta, trigger, Some(saved_summary("")), plan, &store).unwrap();
    assert_eq!(batch.len(), 3);
    assert_eq!(
        batch[1].1,
        json!({"event":"meeting.summary_ready","meeting_id":meta.id,"summary":"## Launch\n\nShip on Friday.\n"})
    );
    assert_eq!(
        batch[2].1,
        json!({"event":"meeting.summary_ready","meeting_id":meta.id,"action_items":["Sam: book the room","Send invites"]})
    );
    let (target, body) = batch.remove(0);
    send(target, body).await.unwrap();
    let raw = receiver.await.unwrap();
    let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /hook "));
    assert!(
        headers
            .to_lowercase()
            .contains("content-type: application/json")
    );
    assert!(headers.contains("authorization: Bearer sample-token"));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({
            "event":"meeting.summary_ready","meeting_id":meta.id,"title":meta.title,
            "summary":"## Launch\n\nShip on Friday.\n","action_items":["Sam: book the room","Send invites"]
        })
    );
}

#[test]
fn no_delivery_for_changed_destinations_disabled_rules_deleted_or_older_meetings() {
    let (_dir, lib, mut meta) = fixture();
    let mut store = config("https://example.com/agent");
    let mut hooks = MeetingWebhooks::default();
    hooks.plan(&meta.id, &store);
    let trigger = Trigger::MeetingStarted;
    let plan = &hooks.pending[&(meta.id.clone(), trigger)];
    assert!(
        prepare(
            &lib,
            &meta,
            trigger,
            None,
            plan,
            &config("https://example.com/other")
        )
        .unwrap()
        .is_empty()
    );
    store.rules[0].enabled = false;
    assert!(
        prepare(&lib, &meta, trigger, None, plan, &store)
            .unwrap()
            .is_empty()
    );
    meta.trashed_at = Some(Utc::now());
    assert!(prepare(&lib, &meta, trigger, None, plan, &store).is_none());
    hooks.stopped(&lib, &meta.id, true);
    hooks.resumed(&meta.id);
    hooks.settle(&lib);
    assert!(
        hooks
            .pending
            .contains_key(&(meta.id.clone(), Trigger::MeetingEnded))
    );
    hooks.stopped(&lib, &meta.id, false);
    assert!(
        !hooks
            .pending
            .contains_key(&(meta.id.clone(), Trigger::MeetingEnded))
    );
    hooks.summary_ready(&lib, &meta.id, summary(), String::new(), false);
    assert!(
        !hooks
            .pending
            .contains_key(&(meta.id.clone(), Trigger::MeetingSummaryReady))
    );
    hooks.summary_ready(&lib, "older", summary(), String::new(), false);
    hooks.discard(&meta.id);
    assert!(hooks.pending.is_empty());
}

#[test]
fn first_live_summary_waits_for_the_final_stop_even_without_an_end_rule() {
    let (_dir, lib, mut meta) = fixture();
    let mut store = config("https://example.com/agent");
    store
        .rules
        .retain(|rule| rule.trigger == Trigger::MeetingSummaryReady);
    let mut hooks = MeetingWebhooks::default();
    let id = meta.id.clone();
    hooks.plan(&id, &store);
    let trigger = Trigger::MeetingSummaryReady;
    let key = (id.clone(), trigger);
    let end = meta.meeting.as_mut().unwrap().ended_at.take();
    lib.save(&meta).unwrap();
    hooks.summary_ready(&lib, &id, summary(), String::new(), true);
    assert!(hooks.pending.contains_key(&key));
    hooks.stopped(&lib, &id, true);
    hooks.summary_ready(
        &lib,
        &id,
        Document::from_markdown("Second"),
        String::new(),
        false,
    );
    hooks.resumed(&id);
    hooks.settle(&lib);
    assert_eq!(
        hooks.deferred_summaries[&id].document.to_markdown(),
        summary().to_markdown()
    );
    assert!(hooks.pending.contains_key(&key));
    meta.meeting.as_mut().unwrap().ended_at = end;
    lib.save(&meta).unwrap();
    hooks.stopped(&lib, &id, true);
    hooks.settle(&lib);
    assert!(hooks.deferred_summaries.is_empty());
    assert!(!hooks.pending.contains_key(&key));
    hooks.summary_ready(&lib, &id, summary(), String::new(), true);
    assert!(hooks.deferred_summaries.is_empty());
}

#[test]
fn discarding_a_meeting_forgets_its_deferred_summary() {
    let (_dir, lib, meta) = fixture();
    let mut hooks = MeetingWebhooks::default();
    hooks.plan(&meta.id, &config("https://example.com/agent"));
    hooks.stopped(&lib, &meta.id, true);
    hooks.summary_ready(&lib, &meta.id, summary(), String::new(), false);
    assert!(hooks.deferred_summaries.contains_key(&meta.id));
    hooks.discard(&meta.id);
    assert!(hooks.deferred_summaries.is_empty());
    assert!(hooks.pending.is_empty());
    assert!(hooks.deferred_end.is_none());
}

#[tokio::test]
async fn samples_use_only_synthetic_data_and_report_http_errors() {
    for (status, ok) in [
        ("204 No Content", true),
        ("403 Forbidden", false),
        ("307 Temporary Redirect\r\nLocation: /other", false),
    ] {
        let (url, receiver) = one_http_response(status).await;
        let action = serde_json::from_value(
            json!({"type":"webhook", "url":url, "meetingFields":["actionItems"]}),
        )
        .unwrap();
        assert_eq!(send_test(Trigger::MeetingSummaryReady, action).await, ok);
        let raw = receiver.await.unwrap();
        let (_, body) = raw.split_once("\r\n\r\n").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({
                "test":true,"event":"meeting.summary_ready","meeting_id":"sample-meeting",
                "action_items":["Sam: send the launch checklist."]
            })
        );
    }
}

#[test]
fn endpoint_limits_http_to_local_receivers() {
    assert!(endpoint("https://example.com/inbound").is_some());
    assert!(endpoint("http://[::1]:9000/hook").is_some());
    for url in [
        "http://example.com/",
        "https://user@example.com/hook",
        "https://example.com/#x",
        "file:///tmp/notes",
    ] {
        assert!(endpoint(url).is_none());
    }
}
