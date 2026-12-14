use super::{
    Action, AutomationsStore, HashMap, RUNTIME, Trigger, TriggerContext, WEBHOOK_TIMEOUT,
    load_store,
};
use cap_automation::MeetingField;
use cap_meetings::{
    library::{DocKind, DocMeta, Library},
    session::StopReason,
    transcript::Transcript,
};
use cap_notes::{BlockKind, Document};
use reqwest::Url;
use serde_json::{Value, json};

use crate::{
    meetings::persist,
    meetings_ui::documents::{self, export},
};

pub fn endpoint(input: &str) -> Option<Url> {
    let url = Url::parse(input.trim()).ok()?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    (url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https" || (local && url.scheme() == "http")))
        .then_some(url)
}

#[derive(PartialEq)]
struct Destination {
    rule_id: String,
    url: Url,
    fields: Vec<MeetingField>,
    authorization: Option<reqwest::header::HeaderValue>,
}

impl Destination {
    fn new(rule: &str, action: &Action) -> Option<Self> {
        let Action::Webhook {
            url,
            headers,
            meeting_fields,
            ..
        } = action
        else {
            return None;
        };
        Self::from_webhook(rule, url, headers, meeting_fields)
    }

    fn from_webhook(
        rule: &str,
        url: &str,
        headers: &HashMap<String, String>,
        meeting_fields: &[MeetingField],
    ) -> Option<Self> {
        let authorization = match headers.get("Authorization") {
            Some(value) => {
                let mut header = reqwest::header::HeaderValue::from_str(value).ok()?;
                header.set_sensitive(true);
                Some(header)
            }
            None => None,
        };
        Some(Self {
            authorization,
            rule_id: rule.to_owned(),
            url: endpoint(url)?,
            fields: meeting_fields.to_vec(),
        })
    }
}

struct SavedSummary {
    document: Document,
    left_out: String,
}

impl SavedSummary {
    fn is_current(&self, meta: &DocMeta, transcript: &Transcript) -> bool {
        !persist::flag(meta, persist::NOTES_STALE_KEY)
            && self.left_out == persist::notes_left_out(meta)
            && persist::summary_follows(meta, transcript)
    }
}

#[derive(Default)]
pub struct MeetingWebhooks {
    pending: HashMap<(String, Trigger), Vec<Destination>>,
    deferred_end: Option<String>,
    deferred_summaries: HashMap<String, SavedSummary>,
}

impl MeetingWebhooks {
    pub fn started(&mut self, library: &Library, id: &str) {
        let Some(store) = load_store() else { return };
        self.plan(id, &store);
        self.dispatch(library, id, Trigger::MeetingStarted, None);
    }

    fn plan(&mut self, id: &str, store: &AutomationsStore) {
        for rule in &store.rules {
            if rule.enabled && rule.trigger.is_meeting() {
                for action in &rule.actions {
                    if let Some(destination) = Destination::new(&rule.id, action) {
                        self.pending
                            .entry((id.to_owned(), rule.trigger))
                            .or_default()
                            .push(destination);
                    }
                }
            }
        }
    }

    pub fn discard(&mut self, id: &str) {
        self.resumed(id);
        self.pending.retain(|(doc, _), _| doc != id);
        self.deferred_summaries.remove(id);
    }

    pub fn resumed(&mut self, id: &str) {
        if self.deferred_end.as_deref() == Some(id) {
            self.deferred_end = None;
        }
    }

    pub fn stopped(
        &mut self,
        library: &Library,
        meta: &DocMeta,
        transcript: &Transcript,
        can_resume: bool,
    ) {
        if self
            .deferred_summaries
            .get(&meta.id)
            .is_some_and(|summary| !summary.is_current(meta, transcript))
        {
            self.deferred_summaries.remove(&meta.id);
        }
        if can_resume {
            self.deferred_end = Some(meta.id.clone());
        } else {
            self.dispatch_end(library, &meta.id);
        }
    }

    pub fn settle(&mut self, library: &Library) {
        if let Some(id) = self.deferred_end.take() {
            self.dispatch_end(library, &id);
        }
    }

    fn dispatch_end(&mut self, library: &Library, id: &str) {
        self.dispatch(library, id, Trigger::MeetingEnded, None);
        if let Some(summary) = self.deferred_summaries.remove(id) {
            self.dispatch(library, id, Trigger::MeetingSummaryReady, Some(summary));
        }
    }

    pub fn summary_ready(
        &mut self,
        library: &Library,
        id: &str,
        document: Document,
        left_out: String,
        recording: bool,
    ) {
        let summary = SavedSummary { document, left_out };
        let trigger = Trigger::MeetingSummaryReady;
        if recording || self.deferred_end.as_deref() == Some(id) {
            if self.pending.contains_key(&(id.to_owned(), trigger))
                && self
                    .deferred_summaries
                    .get(id)
                    .is_none_or(|saved| saved.left_out != summary.left_out)
            {
                self.deferred_summaries.insert(id.to_owned(), summary);
            }
            return;
        }
        self.dispatch(library, id, trigger, Some(summary));
    }

    fn dispatch(
        &mut self,
        library: &Library,
        id: &str,
        trigger: Trigger,
        summary: Option<SavedSummary>,
    ) {
        let id = id.to_owned();
        let Some(planned) = self.pending.remove(&(id.clone(), trigger)) else {
            return;
        };
        let Some(runtime) = RUNTIME.get() else { return };
        let library = library.clone();
        documents::queue_after_saves(move || {
            runtime.handle.spawn(async move {
                let batch = tokio::task::spawn_blocking(move || {
                    let meta = library.load(&id).ok()?;
                    let store = load_store()?;
                    prepare(&library, &meta, trigger, summary, &planned, &store)
                })
                .await;
                match batch {
                    Ok(Some(batch)) => {
                        for (target, body) in batch {
                            if !still_enabled(trigger, &target) {
                                continue;
                            }
                            if let Err(error) = send(target, body).await {
                                tracing::warn!(?trigger, %error, "meeting webhook failed");
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(_) => tracing::warn!(?trigger, "meeting webhook preparation failed"),
                }
            });
        });
    }
}

fn still_enabled(trigger: Trigger, target: &Destination) -> bool {
    load_store().is_some_and(|store| {
        store.rules.iter().any(|rule| {
            rule.enabled
                && rule.trigger == trigger
                && rule.id == target.rule_id
                && rule
                    .actions
                    .iter()
                    .any(|action| Destination::new(&rule.id, action).as_ref() == Some(target))
        })
    })
}

fn prepare(
    library: &Library,
    meta: &DocMeta,
    trigger: Trigger,
    summary: Option<SavedSummary>,
    planned: &[Destination],
    store: &AutomationsStore,
) -> Option<Vec<(Destination, Value)>> {
    let meeting = meta.meeting.as_ref()?;
    if meta.kind != DocKind::Meeting
        || meta.is_trashed()
        || meeting.stop_reason == Some(StopReason::Deleted)
    {
        return None;
    }
    let mut context = TriggerContext::new();
    if trigger != Trigger::MeetingStarted {
        meeting.ended_at?;
        context = context.with_duration(meeting.duration_ms as f64 / 1000.);
    }
    let mut batch = Vec::new();
    let transcript = std::cell::LazyCell::new(|| read_transcript(library, &meta.id));
    if trigger == Trigger::MeetingSummaryReady
        && !summary.as_ref()?.is_current(meta, transcript.as_ref()?)
    {
        return None;
    }
    let document = summary.as_ref().map(|saved| &saved.document);
    let text = std::cell::OnceCell::new();
    for (rule, actions) in cap_automation::evaluate(store, &trigger, &context) {
        for action in actions {
            let Some(target) =
                Destination::new(&rule, &action).filter(|target| planned.contains(target))
            else {
                continue;
            };
            let body = payload(trigger, &target.fields, meta, document, || {
                let transcript = transcript.as_ref()?;
                Some(
                    text.get_or_init(|| transcript.labelled_for_prompt(usize::MAX, None).text)
                        .as_str(),
                )
            })?;
            batch.push((target, body));
        }
    }
    Some(batch)
}

fn payload<'a>(
    trigger: Trigger,
    fields: &[MeetingField],
    meta: &DocMeta,
    summary: Option<&Document>,
    transcript: impl Fn() -> Option<&'a str>,
) -> Option<Value> {
    let meeting = meta.meeting.as_ref()?;
    let event = match trigger {
        Trigger::MeetingStarted => "meeting.started",
        Trigger::MeetingEnded => "meeting.ended",
        Trigger::MeetingSummaryReady => {
            summary?;
            "meeting.summary_ready"
        }
        _ => return None,
    };
    let mut body = json!({ "event": event, "meeting_id": meta.id });
    for field in trigger
        .meeting_fields()
        .iter()
        .filter(|field| fields.contains(field))
    {
        match field {
            MeetingField::Title => body["title"] = json!(meta.title),
            MeetingField::Date => {
                body["started_at"] = json!(meeting.started_at);
                if trigger != Trigger::MeetingStarted {
                    body["ended_at"] = json!(meeting.ended_at);
                }
            }
            MeetingField::Duration => body["duration_ms"] = json!(meeting.duration_ms),
            MeetingField::Attendees => body["attendees"] = json!(export::participants(meta)),
            MeetingField::Transcript => {
                if let Some(text) = transcript() {
                    body["transcript"] = json!(text);
                }
            }
            MeetingField::Summary => {
                let document = summary?;
                body["summary"] = json!(summary_markdown(document));
            }
            MeetingField::ActionItems => {
                let actions: Vec<_> = summary?
                    .blocks
                    .iter()
                    .filter(|block| matches!(block.kind, BlockKind::Task { .. }))
                    .map(|block| &block.text)
                    .collect();
                body["action_items"] = json!(actions);
            }
        }
    }
    Some(body)
}

pub async fn send_test(trigger: Trigger, action: crate::store::Action) -> bool {
    let crate::store::Action::Webhook {
        url,
        headers,
        meeting_fields,
        ..
    } = action
    else {
        return false;
    };
    let Some(target) = Destination::from_webhook("test", &url, &headers, &meeting_fields) else {
        return false;
    };
    let now = chrono::Utc::now();
    let mut meta = DocMeta::new("sample-meeting".into(), DocKind::Meeting, now);
    meta.title = "Sample project update".into();
    if let Some(meeting) = meta.meeting.as_mut() {
        meeting.started_at = now.checked_sub_signed(chrono::Duration::minutes(15));
        meeting.ended_at = Some(now);
        meeting.duration_ms = 900_000;
        meeting.participants = vec!["Sam".into(), "Alex".into()];
    }
    let summary = Document::from_markdown(
        "## Project update\nThe team agreed to launch on Friday.\n\n## Action items\n- [ ] Sam: send the launch checklist.",
    );
    let Some(mut body) = payload(trigger, &meeting_fields, &meta, Some(&summary), || {
        Some("Sam: Let's launch on Friday.")
    }) else {
        return false;
    };
    body["test"] = json!(true);
    send(target, body).await.is_ok()
}

fn summary_markdown(document: &Document) -> String {
    let mut document = document.clone();
    document
        .blocks
        .retain(|block| !matches!(block.kind, BlockKind::Task { .. }));
    while document
        .blocks
        .last()
        .is_some_and(|block| matches!(block.kind, BlockKind::Heading(_)))
    {
        document.blocks.pop();
    }
    document.to_markdown()
}

fn read_transcript(library: &Library, id: &str) -> Option<Transcript> {
    let path = library.transcript_path(id).ok()?;
    let (transcript, report) = Transcript::load_jsonl(&path).ok()?;
    (report.skipped == 0).then_some(transcript)
}

async fn send(target: Destination, body: Value) -> Result<(), String> {
    let mut request = reqwest::Client::builder()
        .timeout(WEBHOOK_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not create webhook client")?
        .post(target.url)
        .json(&body);
    if let Some(value) = target.authorization {
        request = request.header(reqwest::header::AUTHORIZATION, value);
    }
    let response = request
        .send()
        .await
        .map_err(|error| error.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
