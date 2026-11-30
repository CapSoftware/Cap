use std::time::Duration;

use cap_meetings::{
    library::{DocKind, DocMeta, Library, lock_meta},
    transcript::Transcript,
};
use chrono::{DateTime, SecondsFormat, Utc};
use gpui::AsyncApp;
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

/// A note's link on Cap Web, kept with the note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareLink {
    pub id: String,
    pub url: String,
    pub shared_at: DateTime<Utc>,
    /// What was sent, so an edit made since shows as not shared yet.
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShareState {
    /// The person's choice for this note. It outlives the link.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub include_transcript: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<ShareLink>,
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

    pub fn shared(&self, link: ShareLink, include_transcript: bool) -> Self {
        Self {
            include_transcript,
            link: Some(link),
        }
    }

    pub fn stopped(&self) -> Self {
        Self {
            include_transcript: self.include_transcript,
            link: None,
        }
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

/// What leaves the device for a shared note: its text, never its audio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub document_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub title: String,
    pub summary_markdown: String,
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

/// The id the server keeps a note under: the note's own id when it fits.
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
    /// The note as Export writes it, section by section.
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
        let transcript = match transcript.filter(|t| !t.is_empty()) {
            Some(transcript) => {
                let turns: Vec<Turn> = export::transcript_lines(meta, transcript)
                    .into_iter()
                    .filter(|line| !line.text.trim().is_empty())
                    .map(|line| Turn {
                        speaker: clip(&line.speaker, NAME_MAX_CHARS),
                        start_ms: line.start_ms.min(MEETING_MAX_SECONDS * 1000),
                        text: clean(line.text),
                    })
                    .collect();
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
                (!turns.is_empty()).then_some(turns)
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
    let client = cloud::client(Some(REQUEST_TIMEOUT))?;
    let body = serde_json::to_vec(&note).map_err(|_| ShareError::Failed)?;
    let request = client
        .post(format!("{server}{SHARE_PATH}"))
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
    let client = cloud::client(Some(REQUEST_TIMEOUT))?;
    let request = client
        .delete(format!("{server}{SHARE_PATH}/{document_id}"))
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

/// The organisation the app already shares to, when the account still has it.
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

/// Reads the note from disk as Export does. Runs on the documents writer,
/// behind every save already queued.
pub fn read(
    library: &Library,
    id: &str,
    transcript: Option<&Transcript>,
    org_id: Option<String>,
) -> Result<(Note, ShareState), ShareError> {
    let meta = library.load(id).map_err(|_| ShareError::Failed)?;
    let notes = library.read_notes(id).map_err(|_| ShareError::Failed)?;
    let enhanced = if meta.kind == DocKind::Meeting {
        library.read_enhanced(id).map_err(|_| ShareError::Failed)?
    } else {
        None
    };
    let note = Note::compose(
        &meta,
        markdown_of(notes),
        markdown_of(enhanced),
        transcript,
        org_id,
    )?;
    Ok((note, ShareState::of(&meta)))
}

/// What the note would send now, to compare with what was sent.
pub fn fingerprints(
    library: &Library,
    id: &str,
    transcript: Option<&Transcript>,
) -> Option<(String, Option<String>)> {
    let (note, _) = read(library, id, transcript, None).ok()?;
    Some((note.fingerprint(), note.transcript_fingerprint()))
}

/// Sends the note as it is on disk and returns its link.
pub async fn send(
    library: Library,
    id: String,
    transcript: Option<Transcript>,
    cx: &AsyncApp,
) -> Result<(ShareLink, bool), ShareError> {
    let note = after_queued_saves(move || {
        read(&library, &id, transcript.as_ref(), preferred_org()).map(|(note, _)| note)
    })
    .await
    .ok_or(ShareError::Failed)??;
    let published = gpui_tokio::Tokio::spawn(cx, publish(note.clone()))
        .await
        .map_err(|_| ShareError::Failed)??;
    Ok((note.link(&published), published.created))
}

/// Creates a link for a note that has none, for the "after every meeting"
/// setting. True when one was made.
pub async fn create_if_unshared(
    library: Library,
    id: String,
    cx: &AsyncApp,
) -> Result<bool, ShareError> {
    let state = {
        let (library, id) = (library.clone(), id.clone());
        after_queued_saves(move || library.load(&id).map(|meta| ShareState::of(&meta)))
            .await
            .ok_or(ShareError::Failed)?
            .map_err(|_| ShareError::Failed)?
    };
    if state.link.is_some() {
        return Ok(false);
    }
    let transcript = if state.include_transcript {
        let path = library.transcript_path(&id).ok();
        cx.background_executor()
            .spawn(async move { Transcript::load_jsonl(&path?).ok().map(|(t, _)| t) })
            .await
    } else {
        None
    };
    let (link, _) = send(library.clone(), id.clone(), transcript, cx).await?;
    after_queued_saves(move || {
        let _lock = lock_meta();
        let mut meta = library.load(&id).map_err(|_| ShareError::Failed)?;
        let state = ShareState::of(&meta);
        if state.link.is_some() {
            return Ok(false);
        }
        state
            .shared(link, state.include_transcript)
            .store(&mut meta);
        meta.updated_at = Utc::now();
        library.save(&meta).map_err(|_| ShareError::Failed)?;
        Ok(true)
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
                {"speaker": "You", "startMs": 0, "text": "Shall we start"},
                {"speaker": "Others", "startMs": 5000, "text": "Yes"},
            ])
        );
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
        let state = ShareState::default().shared(link.clone(), true);
        state.store(&mut meta);
        let json = serde_json::to_string(&meta).unwrap();
        let back: DocMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(ShareState::of(&back), state);
        state.stopped().store(&mut meta);
        assert_eq!(
            meta.extra.get(SHARE_KEY),
            Some(&serde_json::json!({"includeTranscript": true}))
        );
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
    fn a_too_large_note_knows_whether_it_fits_without_its_transcript() {
        let t = transcript(&[(Source::Mic, "Shall we start")]);
        assert!(note(Some(&t)).fits_without_transcript());
        assert!(!note(None).fits_without_transcript());
    }
}
