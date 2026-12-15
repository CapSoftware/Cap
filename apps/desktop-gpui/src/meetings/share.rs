use std::{borrow::Cow, collections::HashMap, time::Duration};

use cap_meetings::{
    library::{DocKind, DocMeta, Library, lock_meta},
    settings::NotesSettings,
    transcript::Transcript,
};
use chrono::{DateTime, SecondsFormat, Utc};
use gpui::{App, AppContext, AsyncApp, Context, Entity, EventEmitter, Global};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::cloud::{self, CloudError};
use crate::meetings_ui::documents::{after_queued_saves, export, markdown_of};

pub const SHARE_KEY: &str = "share";
const SHARE_PATH: &str = "/api/desktop/meetings/share";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const BODY_MAX_BYTES: usize = 4_000_000;
const DOCUMENT_ID_MAX: usize = 64;
const TITLE_MAX_CHARS: usize = 300;
const SUMMARY_MAX_CHARS: usize = 100_000;
const NOTES_MAX_CHARS: usize = 50_000;
const TRANSCRIPT_MAX_TURNS: usize = 20_000;
const TRANSCRIPT_MAX_CHARS: usize = 1_000_000;
const TURN_MAX_CHARS: usize = 20_000;
const NAME_MAX_CHARS: usize = 200;
const PARTICIPANTS_MAX: usize = 100;
const MEETING_MAX_SECONDS: u64 = 172_800;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareLink {
    pub id: String,
    pub url: String,
    pub shared_at: DateTime<Utc>,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShareState {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub include_transcript: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub include_my_notes: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<ShareLink>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

impl ShareState {
    pub fn of(meta: &DocMeta) -> Self {
        meta.extra
            .get(SHARE_KEY)
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default()
    }

    pub fn store(&self, meta: &mut DocMeta) {
        if *self == Self::default() {
            meta.extra.remove(SHARE_KEY);
        } else if let Ok(value) = serde_json::to_value(self) {
            meta.extra.insert(SHARE_KEY.into(), value);
        }
    }

    pub fn shared(link: ShareLink, include_transcript: bool, include_my_notes: bool) -> Self {
        Self {
            include_transcript,
            include_my_notes,
            link: Some(link),
            stopped: false,
        }
    }

    pub fn stopped(&self) -> Self {
        Self {
            stopped: true,
            ..Self::default()
        }
    }

    pub fn may_share_by_itself(&self) -> bool {
        self.link.is_none() && !self.stopped
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareError {
    NotSignedIn,
    RateLimited { retry_after_secs: u64 },
    TooLong { fits_without_transcript: bool },
    NoOrganization,
    Conflict,
    Unavailable,
    Offline,
    NothingToShare,
    TranscriptUnreadable,
    Failed,
}

impl From<CloudError> for ShareError {
    fn from(error: CloudError) -> Self {
        match error {
            CloudError::NotSignedIn => ShareError::NotSignedIn,
            CloudError::RateLimited { retry_after_secs }
            | CloudError::DailyLimit { retry_after_secs } => {
                ShareError::RateLimited { retry_after_secs }
            }
            CloudError::NotConfigured => ShareError::Unavailable,
            CloudError::Offline(_) => ShareError::Offline,
            CloudError::UpgradeRequired | CloudError::Failed(_) => ShareError::Failed,
        }
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: String,
}

pub fn classify_status(
    status: u16,
    body: &str,
    retry_header: Option<u64>,
    fits_without_transcript: bool,
) -> ShareError {
    let code = serde_json::from_str::<ErrorBody>(body)
        .map(|b| b.error)
        .unwrap_or_default();
    match status {
        403 if code == "no_valid_org" => ShareError::NoOrganization,
        409 => ShareError::Conflict,
        413 => ShareError::TooLong {
            fits_without_transcript,
        },
        _ => cloud::classify_status(status, body, retry_header).into(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub speaker: String,
    pub start_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub document_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub title: String,
    pub summary_markdown: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes_markdown: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<Vec<Turn>>,
    pub participants: Vec<String>,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u64>,
}

fn digest(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let hash = format!("{:x}", Sha256::digest(&bytes));
    hash[..32].to_string()
}

fn clip(text: &str, max: usize) -> String {
    text.chars().filter(|c| *c != '\0').take(max).collect()
}

fn clean(text: String) -> String {
    if text.contains('\0') {
        text.replace('\0', "")
    } else {
        text
    }
}

pub fn document_id(id: &str) -> String {
    let fits = !id.is_empty()
        && id.len() <= DOCUMENT_ID_MAX
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if fits {
        id.to_string()
    } else {
        format!(
            "d-{}",
            &format!("{:x}", Sha256::digest(id.as_bytes()))[..40]
        )
    }
}

impl Note {
    pub fn compose(
        meta: &DocMeta,
        notes_markdown: Option<String>,
        enhanced_markdown: Option<String>,
        transcript: Option<&Transcript>,
        org_id: Option<String>,
    ) -> Result<Self, ShareError> {
        let summary = clean(enhanced_markdown.unwrap_or_default());
        let notes = clean(notes_markdown.unwrap_or_default());
        if summary.trim().is_empty() && notes.trim().is_empty() {
            return Err(ShareError::NothingToShare);
        }
        if summary.chars().count() > SUMMARY_MAX_CHARS || notes.chars().count() > NOTES_MAX_CHARS {
            return Err(ShareError::TooLong {
                fits_without_transcript: false,
            });
        }
        let transcript = match transcript {
            Some(transcript) => {
                let turns: Vec<Turn> = export::transcript_lines(meta, transcript)
                    .into_iter()
                    .map(|line| Turn {
                        speaker: clip(&line.speaker, NAME_MAX_CHARS),
                        start_ms: line.start_ms.min(MEETING_MAX_SECONDS * 1000),
                        text: clean(line.text),
                    })
                    .filter(|turn| !turn.text.trim().is_empty())
                    .collect();
                if turns.is_empty() {
                    return Err(ShareError::TranscriptUnreadable);
                }
                let mut total = 0usize;
                let fits = turns.len() <= TRANSCRIPT_MAX_TURNS
                    && turns.iter().all(|turn| {
                        let chars = turn.text.chars().count();
                        total += chars;
                        chars <= TURN_MAX_CHARS && total <= TRANSCRIPT_MAX_CHARS
                    });
                if !fits {
                    return Err(ShareError::TooLong {
                        fits_without_transcript: true,
                    });
                }
                Some(turns)
            }
            None => None,
        };
        Ok(Self {
            document_id: document_id(&meta.id),
            org_id,
            title: clip(&export::display_title(meta), TITLE_MAX_CHARS),
            summary_markdown: summary,
            notes_markdown: notes,
            transcript,
            participants: export::participants(meta)
                .iter()
                .map(|name| clip(name, NAME_MAX_CHARS))
                .filter(|name| !name.trim().is_empty())
                .take(PARTICIPANTS_MAX)
                .collect(),
            started_at: meta.sort_time().to_rfc3339_opts(SecondsFormat::Secs, true),
            duration_seconds: meta
                .meeting
                .as_ref()
                .map(|m| m.duration_ms / 1000)
                .filter(|secs| *secs > 0)
                .map(|secs| secs.min(MEETING_MAX_SECONDS)),
        })
    }

    pub fn fingerprint(&self) -> String {
        digest(&(
            &self.title,
            &self.summary_markdown,
            &self.notes_markdown,
            &self.participants,
            &self.started_at,
            self.duration_seconds,
        ))
    }

    pub fn transcript_fingerprint(&self) -> Option<String> {
        self.transcript.as_ref().map(digest)
    }

    fn fits_without_transcript(&self) -> bool {
        self.transcript.is_some()
            && serde_json::to_vec(&Note {
                transcript: None,
                ..self.clone()
            })
            .is_ok_and(|bytes| bytes.len() <= BODY_MAX_BYTES)
    }

    fn link(&self, published: &Published) -> ShareLink {
        ShareLink {
            id: published.id.clone(),
            url: published.share_url.clone(),
            shared_at: Utc::now(),
            fingerprint: self.fingerprint(),
            transcript_fingerprint: self.transcript_fingerprint(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Published {
    pub id: String,
    pub share_url: String,
    #[serde(default)]
    pub created: bool,
}

#[derive(Deserialize)]
struct Unpublished {
    #[serde(default)]
    deleted: bool,
}

fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
}

pub async fn publish(note: Note) -> Result<Published, ShareError> {
    let (server, token) = cloud::credentials()?;
    let client = cloud::client()?;
    let body = serde_json::to_vec(&note).map_err(|_| ShareError::Failed)?;
    let request = cloud::request(
        &client,
        reqwest::Method::POST,
        format!("{server}{SHARE_PATH}"),
        Some(REQUEST_TIMEOUT),
    )
    .header("Content-Type", "application/json")
    .bearer_auth(token)
    .body(body);
    let response = crate::auth::apply_desktop_headers(request)
        .send()
        .await
        .map_err(cloud::request_error)?;
    let status = response.status().as_u16();
    let retry = retry_after(&response);
    let text = response.text().await.map_err(cloud::request_error)?;
    if status != 200 {
        return Err(classify_status(
            status,
            &text,
            retry,
            note.fits_without_transcript(),
        ));
    }
    let published: Published = serde_json::from_str(&text).map_err(|_| ShareError::Failed)?;
    let lower = published.share_url.to_ascii_lowercase();
    if published.id.is_empty() || !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(ShareError::Failed);
    }
    Ok(published)
}

pub async fn unpublish(document_id: String) -> Result<bool, ShareError> {
    let (server, token) = cloud::credentials()?;
    let client = cloud::client()?;
    let request = cloud::request(
        &client,
        reqwest::Method::DELETE,
        format!("{server}{SHARE_PATH}/{document_id}"),
        Some(REQUEST_TIMEOUT),
    )
    .bearer_auth(token);
    let response = crate::auth::apply_desktop_headers(request)
        .send()
        .await
        .map_err(cloud::request_error)?;
    let status = response.status().as_u16();
    let retry = retry_after(&response);
    let text = response.text().await.map_err(cloud::request_error)?;
    if status != 200 {
        return Err(classify_status(status, &text, retry, false));
    }
    Ok(serde_json::from_str::<Unpublished>(&text)
        .map(|body| body.deleted)
        .unwrap_or(false))
}

fn preferred_org() -> Option<String> {
    let saved = crate::store::load()
        .export
        .and_then(|prefs| prefs.organization_id)?;
    crate::store::auth_snapshot()
        .organizations
        .iter()
        .any(|org| org.id == saved)
        .then_some(saved)
}

fn read(
    library: &Library,
    id: &str,
    include_my_notes: bool,
    transcript: Option<&Transcript>,
    org_id: Option<String>,
) -> Result<Note, ShareError> {
    let meta = library.load(id).map_err(|_| ShareError::Failed)?;
    if meta.is_trashed() {
        return Err(ShareError::Failed);
    }
    let notes = if meta.kind != DocKind::Meeting || include_my_notes {
        library.read_notes(id).map_err(|_| ShareError::Failed)?
    } else {
        None
    };
    let enhanced = if meta.kind == DocKind::Meeting {
        library.read_enhanced(id).map_err(|_| ShareError::Failed)?
    } else {
        None
    };
    Note::compose(
        &meta,
        markdown_of(notes),
        markdown_of(enhanced),
        transcript,
        org_id,
    )
}

pub fn fingerprints(
    library: &Library,
    id: &str,
    include_my_notes: bool,
    transcript: Option<&Transcript>,
) -> Option<(String, Option<String>)> {
    let note = read(library, id, include_my_notes, transcript, None).ok()?;
    Some((note.fingerprint(), note.transcript_fingerprint()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareOp {
    Create,
    Update,
    Transcript(bool),
    MyNotes(bool),
    Stop,
    Auto,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Shared {
        state: ShareState,
        new_link: bool,
        replaced: bool,
    },
    Stopped {
        state: ShareState,
    },
    Skipped,
}

impl Outcome {
    pub fn state(&self) -> Option<&ShareState> {
        match self {
            Outcome::Shared { state, .. } | Outcome::Stopped { state } => Some(state),
            Outcome::Skipped => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum SharingEvent {
    Started {
        doc_id: String,
    },
    Finished {
        doc_id: String,
        op: ShareOp,
        result: Result<Outcome, ShareError>,
    },
}

struct Slot<T> {
    running: ShareOp,
    next: Option<(ShareOp, T)>,
}

struct Queue<T> {
    slots: HashMap<String, Slot<T>>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            slots: HashMap::new(),
        }
    }
}

impl<T> Queue<T> {
    fn push(&mut self, id: &str, op: ShareOp, payload: T) -> Option<(ShareOp, T)> {
        let Some(slot) = self.slots.get_mut(id) else {
            self.slots.insert(
                id.to_string(),
                Slot {
                    running: op,
                    next: None,
                },
            );
            return Some((op, payload));
        };
        let person_waiting = slot
            .next
            .as_ref()
            .is_some_and(|(queued, _)| *queued != ShareOp::Auto);
        if op != ShareOp::Auto || !person_waiting {
            slot.next = Some((op, payload));
        }
        None
    }

    fn done(&mut self, id: &str) -> Option<(ShareOp, T)> {
        let slot = self.slots.get_mut(id)?;
        match slot.next.take() {
            Some((op, payload)) => {
                slot.running = op;
                Some((op, payload))
            }
            None => {
                self.slots.remove(id);
                None
            }
        }
    }

    fn running(&self, id: &str) -> Option<ShareOp> {
        self.slots.get(id).map(|slot| slot.running)
    }
}

#[derive(Clone)]
enum Transport {
    Http,
    #[cfg(test)]
    Scripted(std::sync::Arc<Scripted>),
}

fn cached_support(cx: &App) -> Option<bool> {
    let meetings = super::Meetings::try_global(cx)?;
    Some(meetings.read(cx).capabilities()?.note_sharing)
}

pub fn available(cx: &App) -> bool {
    cached_support(cx).unwrap_or(false)
}

impl Transport {
    async fn supports_sharing(&self, cx: &AsyncApp) -> Result<bool, ShareError> {
        if let Some(supported) = cx.update(|cx| cached_support(cx)) {
            return Ok(supported);
        }
        match self {
            Transport::Http => gpui_tokio::Tokio::spawn(cx, cloud::capabilities())
                .await
                .map_err(|_| ShareError::Failed)?
                .map(|caps| caps.note_sharing)
                .map_err(ShareError::from),
            #[cfg(test)]
            Transport::Scripted(_) => Ok(true),
        }
    }

    async fn publish(&self, note: Note, cx: &AsyncApp) -> Result<Published, ShareError> {
        match self {
            Transport::Http => gpui_tokio::Tokio::spawn(cx, publish(note))
                .await
                .map_err(|_| ShareError::Failed)?,
            #[cfg(test)]
            Transport::Scripted(script) => script
                .answer(Call::Publish(note))
                .await
                .and_then(|published| published.ok_or(ShareError::Failed)),
        }
    }

    async fn unpublish(&self, document_id: String, cx: &AsyncApp) -> Result<(), ShareError> {
        match self {
            Transport::Http => gpui_tokio::Tokio::spawn(cx, unpublish(document_id))
                .await
                .map_err(|_| ShareError::Failed)?
                .map(|_| ()),
            #[cfg(test)]
            Transport::Scripted(script) => script
                .answer(Call::Unpublish(document_id))
                .await
                .map(|_| ()),
        }
    }
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    Publish(Note),
    Unpublish(String),
}

#[cfg(test)]
pub type Answer = Result<Option<Published>, ShareError>;

#[cfg(test)]
#[derive(Default)]
pub struct Scripted {
    calls: std::sync::Mutex<Vec<Call>>,
    answers: std::sync::Mutex<std::collections::VecDeque<tokio::sync::oneshot::Receiver<Answer>>>,
}

#[cfg(test)]
impl Scripted {
    pub fn answer_now(&self, answer: Answer) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(answer);
        self.answers.lock().unwrap().push_back(rx);
    }

    pub fn answer_later(&self) -> tokio::sync::oneshot::Sender<Answer> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.answers.lock().unwrap().push_back(rx);
        tx
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    async fn answer(&self, call: Call) -> Answer {
        self.calls.lock().unwrap().push(call);
        let next = self.answers.lock().unwrap().pop_front();
        match next {
            Some(answer) => answer.await.unwrap_or(Err(ShareError::Failed)),
            None => Err(ShareError::Failed),
        }
    }
}

struct Request {
    library: Library,
    include_transcript: bool,
    account: Account,
}

/// Who asked for a share: it is sent only while that account is signed in.
#[derive(Debug, PartialEq)]
struct Account {
    server: String,
    user: Option<String>,
}

impl Account {
    fn now() -> Self {
        let auth = crate::store::auth_snapshot();
        Self {
            server: auth.server_url,
            user: auth.user_id.or(auth.token),
        }
    }
}

pub(crate) struct AutoShare {
    account: Account,
    include_transcript: bool,
}

impl AutoShare {
    fn transcript_choice(settings: &NotesSettings) -> Option<bool> {
        (settings.auto_share && settings.auto_generate).then_some(settings.auto_share_transcript)
    }

    pub(super) fn new(meetings: &super::Meetings) -> Option<Self> {
        let include_transcript = Self::transcript_choice(&meetings.settings.notes)?;
        if meetings
            .capabilities()
            .is_some_and(|caps| !caps.note_sharing)
        {
            return None;
        }
        crate::store::auth_snapshot().signed_in().then(|| Self {
            account: Account::now(),
            include_transcript,
        })
    }

    pub(super) fn publish(
        self,
        meetings: &mut super::Meetings,
        doc_id: String,
        cx: &mut Context<super::Meetings>,
    ) {
        let Some(current) = Self::new(meetings) else {
            return;
        };
        if current.account != self.account {
            return;
        }
        let Some(library) = meetings.library().cloned() else {
            return;
        };
        let include = self.include_transcript && current.include_transcript;
        Sharing::global(cx).update(cx, |sharing, cx| {
            sharing.request(library, doc_id, ShareOp::Auto, include, cx)
        });
    }
}

pub struct Sharing {
    queue: Queue<Request>,
    transport: Transport,
}

struct SharingGlobal(Entity<Sharing>);

impl Global for SharingGlobal {}

impl EventEmitter<SharingEvent> for Sharing {}

impl Sharing {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<SharingGlobal>() {
            return global.0.clone();
        }
        let sharing = cx.new(|_| Self {
            queue: Queue::default(),
            transport: Transport::Http,
        });
        cx.set_global(SharingGlobal(sharing.clone()));
        sharing
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<SharingGlobal>()
            .map(|global| global.0.clone())
    }

    #[cfg(test)]
    pub fn script(cx: &mut App) -> std::sync::Arc<Scripted> {
        let script = std::sync::Arc::new(Scripted::default());
        let transport = Transport::Scripted(script.clone());
        Self::global(cx).update(cx, |sharing, _| sharing.transport = transport);
        script
    }

    pub fn running(&self, id: &str) -> Option<ShareOp> {
        self.queue.running(id)
    }

    pub fn request(
        &mut self,
        library: Library,
        id: String,
        op: ShareOp,
        include_transcript: bool,
        cx: &mut Context<Self>,
    ) {
        let request = Request {
            library,
            include_transcript,
            account: Account::now(),
        };
        if let Some((op, request)) = self.queue.push(&id, op, request) {
            self.start(id, op, request, cx);
        }
    }

    fn start(&mut self, id: String, op: ShareOp, request: Request, cx: &mut Context<Self>) {
        cx.emit(SharingEvent::Started { doc_id: id.clone() });
        let transport = self.transport.clone();
        cx.spawn(async move |this, cx| {
            let result = run(request, &id, op, &transport, cx).await;
            if op == ShareOp::Auto
                && let Err(error) = &result
            {
                tracing::warn!(doc_id = %id, ?error, "no link was created for the meeting's notes");
            }
            this.update(cx, |this, cx| {
                let next = this.queue.done(&id);
                cx.emit(SharingEvent::Finished {
                    doc_id: id.clone(),
                    op,
                    result,
                });
                if let Some((op, request)) = next {
                    this.start(id, op, request, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

async fn run(
    request: Request,
    id: &str,
    op: ShareOp,
    transport: &Transport,
    cx: &mut AsyncApp,
) -> Result<Outcome, ShareError> {
    let Request {
        library,
        include_transcript,
        account,
    } = request;
    if op == ShareOp::Stop {
        if Account::now() != account {
            return Err(ShareError::Failed);
        }
        transport.unpublish(document_id(id), cx).await?;
        let (_, state) = save_state(library, id.to_string(), ShareState::stopped).await?;
        return Ok(Outcome::Stopped { state });
    }
    let (is_meeting, state) = {
        let (library, id) = (library.clone(), id.to_string());
        after_queued_saves(move || {
            library
                .load_or_recover(&id)
                .map(|meta| (meta.kind == DocKind::Meeting, ShareState::of(&meta)))
        })
        .await
        .ok_or(ShareError::Failed)?
        .map_err(|_| ShareError::Failed)?
    };
    if op == ShareOp::Auto && (!is_meeting || !state.may_share_by_itself()) {
        return Ok(Outcome::Skipped);
    }
    let include_my_notes = is_meeting
        && match op {
            ShareOp::MyNotes(include) => include,
            ShareOp::Auto | ShareOp::Create => false,
            _ => state.include_my_notes,
        };
    let mut include_transcript = is_meeting && include_transcript;
    let transcript = if include_transcript {
        Some(read_transcript(&library, id, cx).await?)
    } else {
        None
    };
    let mut note = {
        let (library, id) = (library.clone(), id.to_string());
        after_queued_saves(move || {
            read(
                &library,
                &id,
                include_my_notes,
                transcript.as_ref(),
                preferred_org(),
            )
        })
        .await
        .ok_or(ShareError::Failed)??
    };
    if !transport.supports_sharing(cx).await? {
        return if op == ShareOp::Auto {
            Ok(Outcome::Skipped)
        } else {
            Err(ShareError::Unavailable)
        };
    }
    if Account::now() != account {
        return Err(ShareError::Failed);
    }
    if op == ShareOp::Auto {
        let Some(include) = cx.update(|cx| {
            let meetings = super::Meetings::try_global(cx)?;
            AutoShare::transcript_choice(&meetings.read(cx).settings.notes)
        }) else {
            return Ok(Outcome::Skipped);
        };
        if !include {
            include_transcript = false;
            note.transcript = None;
        }
    }
    let published = transport.publish(note.clone(), cx).await?;
    let link = note.link(&published);
    let (before, state) = save_state(library, id.to_string(), move |_| {
        ShareState::shared(link, include_transcript, include_my_notes)
    })
    .await?;
    Ok(Outcome::Shared {
        new_link: before.link.is_none() || published.created,
        replaced: before.link.is_some() && published.created,
        state,
    })
}

async fn read_transcript(
    library: &Library,
    id: &str,
    cx: &mut AsyncApp,
) -> Result<Transcript, ShareError> {
    let live = cx.update(|cx| {
        super::Meetings::try_global(cx).and_then(|meetings| {
            meetings.update(cx, |meetings, _| {
                if meetings.is_finishing(id) {
                    meetings.transcript(id).map(Cow::into_owned)
                } else {
                    None
                }
            })
        })
    });
    let transcript = if let Some(live) = live {
        live
    } else {
        let path = library
            .transcript_path(id)
            .map_err(|_| ShareError::TranscriptUnreadable)?;
        let (saved, _) = cx
            .background_executor()
            .spawn(async move { Transcript::load_jsonl(&path) })
            .await
            .map_err(|_| ShareError::TranscriptUnreadable)?;
        saved
    };
    if transcript.is_empty() {
        return Err(ShareError::TranscriptUnreadable);
    }
    Ok(transcript)
}

async fn save_state(
    library: Library,
    id: String,
    change: impl FnOnce(&ShareState) -> ShareState + Send + 'static,
) -> Result<(ShareState, ShareState), ShareError> {
    after_queued_saves(move || {
        let _lock = lock_meta();
        let mut meta = library
            .load_or_recover(&id)
            .map_err(|_| ShareError::Failed)?;
        let before = ShareState::of(&meta);
        let after = change(&before);
        after.store(&mut meta);
        meta.updated_at = Utc::now();
        library.save(&meta).map_err(|_| ShareError::Failed)?;
        Ok((before, after))
    })
    .await
    .ok_or(ShareError::Failed)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_meetings::{
        library::MeetingDetails,
        transcript::{LogLine, Source, Utterance},
    };

    fn meeting() -> DocMeta {
        let mut meta = DocMeta::new(
            "20261112T100000000Z-abcdef".into(),
            DocKind::Meeting,
            "2026-11-12T10:00:00Z".parse().unwrap(),
        );
        meta.title = "Design review".into();
        meta.meeting = Some(MeetingDetails {
            started_at: Some("2026-11-12T10:00:05Z".parse().unwrap()),
            duration_ms: 30 * 60_000 + 400,
            participants: vec!["Ana".into(), "Ben".into()],
            ..MeetingDetails::default()
        });
        meta
    }

    fn transcript(lines: &[(Source, &str)]) -> Transcript {
        let mut t = Transcript::new();
        for (i, (source, text)) in lines.iter().enumerate() {
            t.apply(LogLine::Upsert {
                utterance: Utterance {
                    id: format!("u{i}"),
                    source: *source,
                    start_ms: i as u64 * 5_000,
                    end_ms: i as u64 * 5_000 + 2_000,
                    text: (*text).into(),
                    is_final: true,
                    ..Utterance::default()
                },
            });
        }
        t
    }

    fn note(transcript: Option<&Transcript>) -> Note {
        Note::compose(
            &meeting(),
            Some("- my point".into()),
            Some("### Decisions\n\n- Ship it".into()),
            transcript,
            None,
        )
        .unwrap()
    }

    #[test]
    fn the_request_carries_the_note_and_no_transcript_unless_given() {
        let body = serde_json::to_value(note(None)).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "documentId": "20261112T100000000Z-abcdef",
                "title": "Design review",
                "summaryMarkdown": "### Decisions\n\n- Ship it",
                "notesMarkdown": "- my point",
                "participants": ["Ana", "Ben"],
                "startedAt": "2026-11-12T10:00:05Z",
                "durationSeconds": 1800,
            })
        );
        let t = transcript(&[(Source::Mic, "Shall we start"), (Source::System, "Yes")]);
        let body = serde_json::to_value(note(Some(&t))).unwrap();
        assert_eq!(
            body["transcript"],
            serde_json::json!([
                {"speaker": "Me", "startMs": 0, "text": "Shall we start"},
                {"speaker": "Others", "startMs": 5000, "text": "Yes"},
            ])
        );
    }

    #[test]
    fn an_included_transcript_needs_readable_words() {
        for t in [Transcript::new(), transcript(&[(Source::Mic, " \0 ")])] {
            assert_eq!(
                Note::compose(&meeting(), None, Some("Decision".into()), Some(&t), None),
                Err(ShareError::TranscriptUnreadable)
            );
        }
    }

    #[test]
    fn the_shared_transcript_is_the_exported_one() {
        let meta = meeting();
        let t = transcript(&[(Source::Mic, "Shall we start"), (Source::System, "Yes")]);
        let exported = export::compose(&export::Parts {
            meta: &meta,
            notes_markdown: None,
            enhanced_markdown: None,
            transcript: Some(&t),
            folder: None,
        });
        for turn in note(Some(&t)).transcript.unwrap() {
            assert!(exported.contains(&format!("**{}** [", turn.speaker)));
            assert!(exported.contains(&turn.text));
        }
    }

    #[test]
    fn a_plain_note_sends_its_text_as_the_notes() {
        let mut meta = meeting();
        meta.kind = DocKind::Note;
        meta.meeting = None;
        meta.title = "  ".into();
        let note = Note::compose(&meta, Some("Buy milk".into()), None, None, None).unwrap();
        assert_eq!(note.title, "Untitled");
        assert_eq!(note.summary_markdown, "");
        assert_eq!(note.notes_markdown, "Buy milk");
        assert_eq!(note.started_at, "2026-11-12T10:00:00Z");
        assert_eq!(note.duration_seconds, None);
        assert!(note.participants.is_empty());
    }

    #[test]
    fn an_empty_note_is_not_sent() {
        assert_eq!(
            Note::compose(&meeting(), Some("  ".into()), None, None, None),
            Err(ShareError::NothingToShare)
        );
    }

    #[test]
    fn a_note_past_the_limits_says_whether_the_transcript_is_why() {
        let long = "a".repeat(SUMMARY_MAX_CHARS + 1);
        assert_eq!(
            Note::compose(&meeting(), None, Some(long), None, None),
            Err(ShareError::TooLong {
                fits_without_transcript: false
            })
        );
        let line = "word ".repeat(TURN_MAX_CHARS / 5 + 1);
        let t = transcript(&[(Source::Mic, line.as_str())]);
        assert_eq!(
            Note::compose(&meeting(), Some("x".into()), None, Some(&t), None),
            Err(ShareError::TooLong {
                fits_without_transcript: true
            })
        );
        let emoji = "😀".repeat(NOTES_MAX_CHARS);
        assert!(Note::compose(&meeting(), Some(emoji), None, None, None).is_ok());
    }

    #[test]
    fn an_edit_changes_the_fingerprint_and_the_transcript_has_its_own() {
        let base = note(None);
        assert_eq!(base.fingerprint(), note(None).fingerprint());
        assert_eq!(base.fingerprint().len(), 32);
        assert_eq!(base.transcript_fingerprint(), None);
        let mut edited = base.clone();
        edited.notes_markdown.push('!');
        assert_ne!(base.fingerprint(), edited.fingerprint());
        let mut retitled = base.clone();
        retitled.title = "Design review 2".into();
        assert_ne!(base.fingerprint(), retitled.fingerprint());
        let t = transcript(&[(Source::Mic, "Shall we start")]);
        let with = note(Some(&t));
        assert_eq!(with.fingerprint(), base.fingerprint());
        let u = transcript(&[(Source::Mic, "Shall we begin")]);
        assert_ne!(
            with.transcript_fingerprint(),
            note(Some(&u)).transcript_fingerprint()
        );
    }

    #[test]
    fn share_state_travels_in_the_note_and_reads_leniently() {
        let mut meta = meeting();
        assert_eq!(ShareState::of(&meta), ShareState::default());
        let link = ShareLink {
            id: "abc123".into(),
            url: "https://cap.so/s/abc123".into(),
            shared_at: "2026-11-30T12:00:00Z".parse().unwrap(),
            fingerprint: "f".repeat(32),
            transcript_fingerprint: None,
        };
        let state = ShareState::shared(link.clone(), true, true);
        state.store(&mut meta);
        let json = serde_json::to_string(&meta).unwrap();
        let back: DocMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(ShareState::of(&back), state);
        assert!(!state.may_share_by_itself());
        let stopped = state.stopped();
        stopped.store(&mut meta);
        assert_eq!(
            meta.extra.get(SHARE_KEY),
            Some(&serde_json::json!({"stopped": true}))
        );
        assert!(!stopped.may_share_by_itself());
        assert!(ShareState::default().may_share_by_itself());
        let link_again = ShareLink {
            id: "def456".into(),
            ..link.clone()
        };
        assert!(!ShareState::shared(link_again, false, false).stopped);
        ShareState::default().store(&mut meta);
        assert!(!meta.extra.contains_key(SHARE_KEY));
        meta.extra
            .insert(SHARE_KEY.into(), serde_json::json!({"link": {"id": 4}}));
        assert_eq!(ShareState::of(&meta), ShareState::default());
        meta.extra.insert(SHARE_KEY.into(), serde_json::json!("x"));
        assert_eq!(ShareState::of(&meta), ShareState::default());
    }

    #[test]
    fn document_ids_fit_the_server_or_get_a_stable_stand_in() {
        assert_eq!(
            document_id("20261118T215402519Z-0y136b"),
            "20261118T215402519Z-0y136b"
        );
        let long = "a".repeat(70);
        let derived = document_id(&long);
        assert_eq!(derived, document_id(&long));
        assert_eq!(derived.len(), 42);
        assert!(derived.starts_with("d-"));
        assert_ne!(derived, document_id(&"b".repeat(70)));
    }

    #[test]
    fn each_answer_from_the_server_has_its_own_meaning() {
        let classify = |status, body| classify_status(status, body, None, false);
        assert_eq!(
            classify(401, "User not authenticated"),
            ShareError::NotSignedIn
        );
        assert_eq!(
            classify(403, r#"{"error":"no_valid_org"}"#),
            ShareError::NoOrganization
        );
        assert_eq!(classify(403, "Forbidden"), ShareError::Failed);
        assert_eq!(classify(404, "<html>"), ShareError::Unavailable);
        assert_eq!(
            classify(409, r#"{"error":"conflict"}"#),
            ShareError::Conflict
        );
        assert_eq!(
            classify_status(413, r#"{"error":"payload_too_large"}"#, None, true),
            ShareError::TooLong {
                fits_without_transcript: true
            }
        );
        assert_eq!(
            classify_status(429, r#"{"error":"rate_limited"}"#, Some(120), false),
            ShareError::RateLimited {
                retry_after_secs: 120
            }
        );
        assert_eq!(
            classify(429, r#"{"error":"rate_limited","retryAfterSeconds":40}"#),
            ShareError::RateLimited {
                retry_after_secs: 40
            }
        );
        assert_eq!(
            classify(400, r#"{"error":"invalid_request"}"#),
            ShareError::Failed
        );
        assert_eq!(
            classify(500, r#"{"error":"share_failed"}"#),
            ShareError::Failed
        );
        assert_eq!(classify(502, "Bad Gateway"), ShareError::Failed);
    }

    #[test]
    fn one_share_runs_per_note_and_the_latest_choice_runs_next() {
        let mut queue = Queue::default();
        assert_eq!(queue.push("a", ShareOp::Auto, 1), Some((ShareOp::Auto, 1)));
        assert_eq!(
            queue.push("b", ShareOp::Create, 2),
            Some((ShareOp::Create, 2))
        );
        assert_eq!(queue.push("a", ShareOp::Create, 3), None);
        assert_eq!(queue.push("a", ShareOp::Stop, 4), None);
        assert_eq!(queue.push("a", ShareOp::Auto, 5), None);
        assert_eq!(queue.running("a"), Some(ShareOp::Auto));
        assert_eq!(queue.done("a"), Some((ShareOp::Stop, 4)));
        assert_eq!(queue.running("a"), Some(ShareOp::Stop));
        assert_eq!(queue.push("a", ShareOp::Auto, 6), None);
        assert_eq!(queue.push("a", ShareOp::Update, 7), None);
        assert_eq!(queue.done("a"), Some((ShareOp::Update, 7)));
        assert_eq!(queue.done("a"), None);
        assert_eq!(queue.running("a"), None);
        assert_eq!(queue.running("b"), Some(ShareOp::Create));
    }

    #[test]
    fn a_too_large_note_knows_whether_it_fits_without_its_transcript() {
        let t = transcript(&[(Source::Mic, "Shall we start")]);
        assert!(note(Some(&t)).fits_without_transcript());
        assert!(!note(None).fits_without_transcript());
    }
}
