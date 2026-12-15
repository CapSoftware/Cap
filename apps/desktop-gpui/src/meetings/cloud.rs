use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::Deserialize;

use super::{
    persist,
    timeline::{self, RATE},
};

pub const CLIP_MAX_SECONDS: u64 = 120;
pub const CLIP_MAX_BYTES: usize = 4_000_000;
pub const KEYWORDS_HEADER: &str = "x-cap-keywords";
const KEYWORDS_MAX: usize = 100;
const KEYWORD_MAX_CHARS: usize = 50;
const KEYWORDS_HEADER_MAX: usize = 8_000;
const TARGET_MIN_MS: u64 = 20_000;
const TARGET_FULL_MS: u64 = 28_000;
const BILLING_STEP_MS: u64 = 10_000;
const BILLING_SLACK_MS: u64 = 2_000;
pub const IDLE_FLUSH: Duration = Duration::from_secs(8);
const GAP_MS: u64 = 200;
const HARD_MAX_MS: u64 = 110_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Limits {
    pub max_clip_seconds: u64,
    pub max_clip_bytes: u64,
    pub max_transcript_chars: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Capabilities {
    pub transcription: bool,
    pub notes: bool,
    pub note_sharing: bool,
    pub limits: Limits,
    pub notes_trial_remaining: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudError {
    NotSignedIn,
    UpgradeRequired,
    RateLimited {
        retry_after_secs: u64,
    },
    /// The account's cloud audio for the day is used up until the reset.
    DailyLimit {
        retry_after_secs: u64,
    },
    NotConfigured,
    Offline(String),
    Failed(String),
}

impl CloudError {
    /// The server's answer for this account, as opposed to a failure that
    /// may clear on its own (offline, rate limited, a server error).
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            CloudError::NotSignedIn | CloudError::UpgradeRequired | CloudError::NotConfigured
        )
    }

    pub fn describe(&self) -> String {
        match self {
            CloudError::NotSignedIn => "Sign in to use cloud transcription".into(),
            CloudError::UpgradeRequired => "Cloud transcription needs Cap Pro".into(),
            CloudError::RateLimited { retry_after_secs } => {
                format!("Cloud transcription is busy, retrying in {retry_after_secs}s")
            }
            CloudError::DailyLimit { .. } => "Today's cloud transcription is used up".into(),
            CloudError::NotConfigured => "Cloud transcription is not available right now".into(),
            CloudError::Offline(reason) => format!("Could not reach Cap: {reason}"),
            CloudError::Failed(reason) => format!("Cloud transcription failed: {reason}"),
        }
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default, rename = "retryAfterSeconds")]
    retry_after_seconds: Option<u64>,
}

pub fn classify_status(status: u16, body: &str, retry_header: Option<u64>) -> CloudError {
    let parsed: Option<ErrorBody> = serde_json::from_str(body).ok();
    match status {
        401 => CloudError::NotSignedIn,
        402 => CloudError::UpgradeRequired,
        429 => {
            let retry = parsed
                .as_ref()
                .and_then(|b| b.retry_after_seconds)
                .or(retry_header)
                .unwrap_or(30);
            if parsed.is_some_and(|b| b.error == "daily_audio_limit") {
                CloudError::DailyLimit {
                    retry_after_secs: retry.clamp(1, 86_400),
                }
            } else {
                CloudError::RateLimited {
                    retry_after_secs: retry.clamp(1, 3_600),
                }
            }
        }
        // The meeting endpoints never answer 404 themselves: it means this server doesn't have them yet.
        404 => CloudError::NotConfigured,
        // Cap's own switch says the feature is off. Any other 503 is a
        // server or proxy that is busy for now, like a 5xx.
        503 if parsed.as_ref().is_some_and(|b| b.error == "not_configured") => {
            CloudError::NotConfigured
        }
        _ => CloudError::Failed(
            parsed
                .map(|b| b.error)
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| format!("HTTP {status}")),
        ),
    }
}

pub fn from_auth_error(error: crate::auth::AuthApiError) -> CloudError {
    use crate::auth::AuthApiError;
    match error {
        AuthApiError::InvalidAuthentication => CloudError::NotSignedIn,
        AuthApiError::UpgradeRequired => CloudError::UpgradeRequired,
        AuthApiError::Timeout => CloudError::Offline("timed out".into()),
        AuthApiError::Status(status, body) => classify_status(status.as_u16(), &body, None),
        AuthApiError::Other(reason) => CloudError::Offline(reason),
    }
}

pub fn credentials() -> Result<(String, String), CloudError> {
    let token = crate::store::auth_snapshot()
        .token
        .ok_or(CloudError::NotSignedIn)?;
    Ok((crate::auth::server_url(), token))
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(60);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

static POOLED_CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
static STREAM_CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();

#[cfg(test)]
static CLIENT_BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn build_client(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, String> {
    #[cfg(test)]
    CLIENT_BUILDS.fetch_add(1, Ordering::Relaxed);
    builder.build().map_err(|e| e.to_string())
}

fn pooled_client() -> Result<reqwest::Client, String> {
    POOLED_CLIENT
        .get_or_init(|| {
            build_client(
                reqwest::Client::builder()
                    .connect_timeout(CONNECT_TIMEOUT)
                    .pool_idle_timeout(POOL_IDLE_TIMEOUT),
            )
        })
        .clone()
}

/// A pooled client shared across clips, lanes, meetings and other cloud calls.
/// Callers that bound a whole request pass its deadline to [`request`].
pub fn client() -> Result<reqwest::Client, CloudError> {
    pooled_client().map_err(CloudError::Failed)
}

pub fn stream_client() -> Result<reqwest::Client, CloudError> {
    STREAM_CLIENT
        .get_or_init(|| {
            build_client(
                reqwest::Client::builder()
                    .connect_timeout(CONNECT_TIMEOUT)
                    .read_timeout(STREAM_READ_TIMEOUT),
            )
        })
        .clone()
        .map_err(CloudError::Failed)
}

pub fn request(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: String,
    total: Option<Duration>,
) -> reqwest::RequestBuilder {
    let request = client.request(method, url);
    match total {
        Some(total) => request.timeout(total),
        None => request,
    }
}

#[cfg(test)]
fn client_builds() -> usize {
    CLIENT_BUILDS.load(Ordering::Relaxed)
}

pub fn request_error(error: reqwest::Error) -> CloudError {
    if error.is_timeout() {
        CloudError::Offline("timed out".into())
    } else if error.is_connect() || error.is_request() {
        CloudError::Offline(error.to_string())
    } else {
        CloudError::Failed(error.to_string())
    }
}

pub async fn capabilities() -> Result<Capabilities, CloudError> {
    let response = crate::auth::authed_request(
        reqwest::Method::GET,
        "/api/desktop/meetings/capabilities",
        None,
    )
    .await
    .map_err(from_auth_error)?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(request_error)?;
    if status != 200 {
        return Err(classify_status(status, &body, None));
    }
    serde_json::from_str(&body).map_err(|e| CloudError::Failed(e.to_string()))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CloudWord {
    pub text: String,
    pub start_ms: f64,
    pub end_ms: f64,
    /// The farm's speaker letter ("A", "B", ...) when the clip named a speaker
    /// session; the same letter is the same voice for the whole meeting track.
    pub speaker: Option<String>,
}

impl CloudWord {
    /// The farm's voice number (0 for "A").
    pub fn voice(&self) -> Option<usize> {
        let s = self.speaker.as_deref()?;
        let c = s.bytes().next().filter(|_| s.len() == 1)?;
        c.is_ascii_uppercase().then(|| (c - b'A') as usize)
    }
}

/// Speaker labels for a meeting's clips: one session per meeting and track,
/// clips numbered in the order they are sent (a retry keeps its number).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeakerSession {
    pub session: String,
    pub seq: u64,
}

impl SpeakerSession {
    /// The session of a document's track: only characters the server accepts.
    pub fn name(doc_id: &str, track: &str) -> String {
        let doc: String = doc_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
            .take(80)
            .collect();
        format!("{doc}:{track}")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CloudTranscript {
    pub text: String,
    pub language: Option<String>,
    pub words: Vec<CloudWord>,
}

#[derive(Clone)]
pub struct RepairAccess {
    account: String,
    enabled: Arc<AtomicBool>,
    session: Arc<AtomicBool>,
    account_cache: Arc<Mutex<Option<AccountCache>>>,
    #[cfg(test)]
    account_hashes: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    simulated_auth: Option<crate::store::AuthSnapshot>,
}

struct AccountCache {
    server: String,
    user: String,
    digest: String,
}

const SUMMARY_ACCOUNT: &str = "autoNotesAccount";

pub fn update_permission(enabled: &mut Arc<AtomicBool>, on: bool) {
    if on != enabled.load(Ordering::Acquire) {
        enabled.store(false, Ordering::Release);
        *enabled = Arc::new(AtomicBool::new(on));
    }
}

impl RepairAccess {
    fn account_key(auth: &crate::store::AuthSnapshot) -> Option<(String, String)> {
        let server = crate::auth::normalize_server_url(&auth.server_url);
        let user = auth.user_id.as_deref()?;
        if server.trim().is_empty()
            || user.trim().is_empty()
            || auth
                .token
                .as_deref()
                .is_none_or(|token| token.trim().is_empty())
        {
            return None;
        }
        Some((server, user.to_string()))
    }

    fn digest(server: &str, user: &str) -> String {
        use sha2::{Digest, Sha256};

        let digest = Sha256::new()
            .chain_update(server)
            .chain_update([0])
            .chain_update(user)
            .finalize();
        format!("{digest:x}")
    }

    fn new(auth: &crate::store::AuthSnapshot, enabled: &Arc<AtomicBool>) -> Option<Self> {
        let (server, user) = Self::account_key(auth)?;
        let account = Self::digest(&server, &user);
        enabled.load(Ordering::Acquire).then(|| Self {
            account: account.clone(),
            enabled: enabled.clone(),
            session: crate::store::watch_auth_session(),
            account_cache: Arc::new(Mutex::new(Some(AccountCache {
                server,
                user,
                digest: account,
            }))),
            #[cfg(test)]
            account_hashes: Arc::new(std::sync::atomic::AtomicUsize::new(1)),
            #[cfg(test)]
            simulated_auth: None,
        })
    }

    pub fn manual() -> Option<Self> {
        Self::new(
            &crate::store::auth_snapshot(),
            &Arc::new(AtomicBool::new(true)),
        )
    }

    pub fn for_live(auth: &crate::store::AuthSnapshot, enabled: &Arc<AtomicBool>) -> Option<Self> {
        if !auth.is_upgraded() {
            return None;
        }
        Self::new(auth, enabled)
    }

    pub fn for_summary(
        meeting: &cap_meetings::library::MeetingDetails,
        auth: &crate::store::AuthSnapshot,
        enabled: &Arc<AtomicBool>,
        fresh: bool,
    ) -> Option<Self> {
        let access = Self::new(auth, enabled)?;
        (fresh || meeting.extra.get(SUMMARY_ACCOUNT)?.as_str()? == access.account).then_some(access)
    }

    pub fn for_meeting(
        meeting: &cap_meetings::library::MeetingDetails,
        auth: &crate::store::AuthSnapshot,
        enabled: &Arc<AtomicBool>,
    ) -> Option<Self> {
        if meeting.engine.as_deref() != Some("cloud") {
            return None;
        }
        let access = Self::for_live(auth, enabled)?;
        // A repair can span several files, including earlier recordings of a resumed note.
        for key in [persist::AUDIO_PARTS_KEY, persist::SCRATCH_PARTS_KEY] {
            if let Some(parts) = meeting.extra.get(key)
                && !parts.as_array()?.iter().all(|part| {
                    part["cloudRepairAccount"].as_str() == Some(access.account.as_str())
                })
            {
                return None;
            }
        }
        Some(access)
    }

    fn same_account(&self, auth: &crate::store::AuthSnapshot) -> bool {
        let Some((server, user)) = Self::account_key(auth) else {
            return false;
        };
        let mut cache = self
            .account_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.as_ref()
            && cached.server == server
            && cached.user == user
        {
            return cached.digest == self.account;
        }
        let digest = Self::digest(&server, &user);
        #[cfg(test)]
        self.account_hashes.fetch_add(1, Ordering::Relaxed);
        let matches = digest == self.account;
        *cache = Some(AccountCache {
            server,
            user,
            digest,
        });
        matches
    }

    fn same_owner(&self, auth: &crate::store::AuthSnapshot) -> bool {
        self.session.load(Ordering::Acquire)
            && self.enabled.load(Ordering::Acquire)
            && self.same_account(auth)
    }

    fn allows(&self, auth: &crate::store::AuthSnapshot) -> bool {
        auth.is_upgraded() && self.same_owner(auth)
    }

    fn credentials(&self, audio: bool) -> Result<(String, String), CloudError> {
        #[cfg(test)]
        let auth = self
            .simulated_auth
            .clone()
            .unwrap_or_else(crate::store::auth_snapshot);
        #[cfg(not(test))]
        let auth = crate::store::auth_snapshot();
        if !self.same_owner(&auth) || (audio && !auth.is_upgraded()) {
            return Err(CloudError::NotSignedIn);
        }
        Ok((
            crate::auth::normalize_server_url(&auth.server_url),
            auth.token.ok_or(CloudError::NotSignedIn)?,
        ))
    }

    #[cfg(test)]
    pub(super) fn simulate(mut self, auth: crate::store::AuthSnapshot) -> Self {
        self.simulated_auth = Some(auth);
        self.session = Arc::new(AtomicBool::new(true));
        self
    }

    pub fn transcription_credentials(&self) -> Result<(String, String), CloudError> {
        self.credentials(true)
    }

    pub fn summary_credentials(&self) -> Result<(String, String), CloudError> {
        self.credentials(false)
    }
}

pub fn clear_summary_access(meeting: &mut cap_meetings::library::MeetingDetails) {
    meeting.extra.remove(SUMMARY_ACCOUNT);
}

pub fn finish_capture(
    meeting: &mut cap_meetings::library::MeetingDetails,
    audio: Option<&RepairAccess>,
    notes: Option<&RepairAccess>,
    auth: &crate::store::AuthSnapshot,
) {
    clear_summary_access(meeting);
    if let Some(notes) = notes.filter(|n| n.same_owner(auth)) {
        meeting
            .extra
            .insert(SUMMARY_ACCOUNT.into(), notes.account.clone().into());
    }
    // New files carry no permission until the entire recording has ended
    // under one account. A crash or a settings change leaves them local.
    if let Some(audio) = audio.filter(|a| a.allows(auth)) {
        for key in [persist::AUDIO_PARTS_KEY, persist::SCRATCH_PARTS_KEY] {
            if let Some(parts) = meeting
                .extra
                .get_mut(key)
                .and_then(serde_json::Value::as_array_mut)
            {
                for part in parts {
                    if let Some(fields) = part.as_object_mut() {
                        fields.insert("cloudRepairAccount".into(), audio.account.clone().into());
                    }
                }
            }
        }
    }
}

pub async fn transcribe(
    wav: Vec<u8>,
    language: &str,
    keywords: Option<&str>,
    speakers: Option<&SpeakerSession>,
    timeout: Duration,
    (server, token): (String, String),
) -> Result<CloudTranscript, CloudError> {
    let client = client()?;
    let mut request = request(
        &client,
        reqwest::Method::POST,
        format!("{server}/api/desktop/meetings/transcribe"),
        Some(timeout),
    )
    .query(&[("language", language)]);
    if let Some(s) = speakers {
        let seq = s.seq.to_string();
        request = request.query(&[("session", s.session.as_str()), ("seq", seq.as_str())]);
    }
    let mut request = request
        .header("Content-Type", "audio/wav")
        .bearer_auth(token)
        .body(wav);
    if let Some(keywords) = keywords {
        request = request.header(KEYWORDS_HEADER, keywords);
    }
    let response = crate::auth::apply_desktop_headers(request)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status().as_u16();
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok());
    let body = response.text().await.map_err(request_error)?;
    if status != 200 {
        return Err(classify_status(status, &body, retry));
    }
    serde_json::from_str(&body).map_err(|e| CloudError::Failed(e.to_string()))
}

pub fn percent_encode(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for byte in term.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    static KEYWORD_HEADER_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn keyword_header_builds() -> usize {
    KEYWORD_HEADER_BUILDS.with(std::cell::Cell::get)
}

pub fn keywords_header(vocabulary: &[String]) -> Option<String> {
    #[cfg(test)]
    KEYWORD_HEADER_BUILDS.with(|builds| builds.set(builds.get() + 1));
    let mut header = String::new();
    let mut count = 0usize;
    for term in vocabulary {
        let term = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if term.is_empty() || term.chars().count() > KEYWORD_MAX_CHARS {
            continue;
        }
        let encoded = percent_encode(&term);
        let extra = encoded.len() + usize::from(!header.is_empty());
        if header.len() + extra > KEYWORDS_HEADER_MAX || count >= KEYWORDS_MAX {
            break;
        }
        if !header.is_empty() {
            header.push(',');
        }
        header.push_str(&encoded);
        count += 1;
    }
    (!header.is_empty()).then_some(header)
}

pub fn wav_bytes(samples: &[f32]) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipPart {
    pub source_start_sample: u64,
    pub clip_offset_samples: u64,
    pub len: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Clip {
    pub samples: Vec<f32>,
    pub parts: Vec<ClipPart>,
    pub jobs: Vec<super::capture::SegmentJob>,
    /// The ledger gap this clip repairs, when it is not live audio.
    pub repair: Option<String>,
}

impl Clip {
    /// The source time of a moment of the clip (ms), None in the gaps between its parts.
    pub fn source_ms(&self, clip_ms: f64) -> Option<u64> {
        let at = (clip_ms.max(0.0) * RATE as f64 / 1000.0) as u64;
        self.parts
            .iter()
            .find(|p| at >= p.clip_offset_samples && at < p.clip_offset_samples + p.len)
            .map(|p| timeline::samples_to_ms(p.source_start_sample + (at - p.clip_offset_samples)))
    }

    pub fn duration_ms(&self) -> u64 {
        timeline::samples_to_ms(self.samples.len() as u64)
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    fn push(&mut self, job: super::capture::SegmentJob) {
        if !self.parts.is_empty() {
            let gap = timeline::ms_to_samples(GAP_MS) as usize;
            self.samples.extend(std::iter::repeat_n(0.0, gap));
        }
        self.parts.push(ClipPart {
            source_start_sample: job.start_sample,
            clip_offset_samples: self.samples.len() as u64,
            len: job.samples.len() as u64,
        });
        self.samples.extend_from_slice(&job.samples);
        self.jobs.push(job);
    }

    pub fn words_by_part(&self, words: &[CloudWord]) -> Vec<Vec<cap_meetings::transcript::Word>> {
        let mut out: Vec<Vec<cap_meetings::transcript::Word>> = vec![Vec::new(); self.parts.len()];
        for word in words {
            let text = word.text.trim();
            if text.is_empty() {
                continue;
            }
            let start = word.start_ms.max(0.0) as u64;
            let end = (word.end_ms.max(0.0) as u64).max(start);
            let at = timeline::ms_to_samples(start);
            let index = self
                .parts
                .iter()
                .rposition(|p| p.clip_offset_samples <= at)
                .unwrap_or(0);
            let part = &self.parts[index];
            let offset_ms = timeline::samples_to_ms(part.clip_offset_samples);
            let part_ms = timeline::samples_to_ms(part.len);
            let local_start = start.saturating_sub(offset_ms).min(part_ms);
            let local_end = end.saturating_sub(offset_ms).min(part_ms).max(local_start);
            let base = timeline::samples_to_ms(part.source_start_sample);
            out[index].push(cap_meetings::transcript::Word {
                text: text.to_string(),
                start_ms: base + local_start,
                end_ms: base + local_end,
            });
        }
        out
    }
}

#[derive(Debug, Default)]
pub struct Batcher {
    clip: Clip,
}

impl Batcher {
    pub fn is_empty(&self) -> bool {
        self.clip.is_empty()
    }

    pub fn push(&mut self, job: super::capture::SegmentJob) -> Option<Clip> {
        let job_ms = timeline::samples_to_ms(job.samples.len() as u64);
        let mut flushed = None;
        if !self.clip.is_empty() && self.clip.duration_ms() + GAP_MS + job_ms > HARD_MAX_MS {
            flushed = Some(std::mem::take(&mut self.clip));
        }
        self.clip.push(job);
        let total = self.clip.duration_ms();
        let near_boundary = total % BILLING_STEP_MS >= BILLING_STEP_MS - BILLING_SLACK_MS;
        if flushed.is_none()
            && (total >= TARGET_FULL_MS || (total >= TARGET_MIN_MS && near_boundary))
        {
            flushed = Some(std::mem::take(&mut self.clip));
        }
        flushed
    }

    pub fn take(&mut self) -> Option<Clip> {
        (!self.clip.is_empty()).then(|| std::mem::take(&mut self.clip))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        sync::atomic::AtomicUsize,
        thread,
    };

    pub(super) struct MockCloud {
        addr: SocketAddr,
        accepted: Arc<AtomicUsize>,
        requests: Arc<AtomicUsize>,
        bytes: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        accept: Option<thread::JoinHandle<()>>,
    }

    impl MockCloud {
        pub(super) fn start(status: u16, response: &'static str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let accepted = Arc::new(AtomicUsize::new(0));
            let requests = Arc::new(AtomicUsize::new(0));
            let bytes = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let accept = {
                let accepted = accepted.clone();
                let requests = requests.clone();
                let bytes = bytes.clone();
                let stop = stop.clone();
                thread::spawn(move || {
                    while !stop.load(Ordering::Acquire) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                if stop.load(Ordering::Acquire) {
                                    break;
                                }
                                stream.set_nonblocking(false).unwrap();
                                stream
                                    .set_read_timeout(Some(Duration::from_millis(50)))
                                    .unwrap();
                                accepted.fetch_add(1, Ordering::Relaxed);
                                let requests = requests.clone();
                                let bytes = bytes.clone();
                                let stop = stop.clone();
                                thread::spawn(move || {
                                    serve_connection(
                                        stream, status, response, stop, requests, bytes,
                                    );
                                });
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(1));
                            }
                            Err(_) => break,
                        }
                    }
                })
            };
            Self {
                addr,
                accepted,
                requests,
                bytes,
                stop,
                accept: Some(accept),
            }
        }

        pub(super) fn url(&self) -> String {
            format!("http://{}", self.addr)
        }
    }

    impl Drop for MockCloud {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Ok(wake) = TcpStream::connect(self.addr) {
                drop(wake);
            }
            if let Some(accept) = self.accept.take() {
                let _ = accept.join();
            }
        }
    }

    fn read_request_line(reader: &mut BufReader<TcpStream>, stop: &AtomicBool) -> Option<String> {
        loop {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => return None,
                Ok(_) => return Some(line),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(_) => return None,
            }
        }
    }

    fn serve_connection(
        stream: TcpStream,
        status: u16,
        response: &'static str,
        stop: Arc<AtomicBool>,
        requests: Arc<AtomicUsize>,
        bytes: Arc<AtomicUsize>,
    ) {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        while let Some(request) = read_request_line(&mut reader, &stop) {
            if request.trim().is_empty() {
                continue;
            }
            let mut length = 0usize;
            loop {
                let Some(line) = read_request_line(&mut reader, &stop) else {
                    return;
                };
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            if reader.read_exact(&mut body).is_err() {
                return;
            }
            requests.fetch_add(1, Ordering::Relaxed);
            bytes.fetch_add(length, Ordering::Relaxed);
            let reply = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{response}",
                response.len()
            );
            if writer.write_all(reply.as_bytes()).is_err() || writer.flush().is_err() {
                return;
            }
        }
    }

    #[test]
    fn only_a_refused_account_or_a_missing_route_is_final() {
        assert_eq!(classify_status(401, "", None), CloudError::NotSignedIn);
        assert_eq!(classify_status(402, "", None), CloudError::UpgradeRequired);
        assert_eq!(
            classify_status(
                429,
                r#"{"error":"daily_audio_limit","retryAfterSeconds":43200}"#,
                None
            ),
            CloudError::DailyLimit {
                retry_after_secs: 43_200
            }
        );
        assert_eq!(
            classify_status(
                429,
                r#"{"error":"rate_limited","retryAfterSeconds":43200}"#,
                None
            ),
            CloudError::RateLimited {
                retry_after_secs: 3_600
            }
        );
        assert!(!classify_status(429, r#"{"error":"daily_audio_limit"}"#, Some(60)).is_final());
        assert_eq!(classify_status(404, "", None), CloudError::NotConfigured);
        assert_eq!(
            classify_status(503, r#"{"error":"not_configured"}"#, None),
            CloudError::NotConfigured
        );
        assert!(matches!(
            classify_status(503, "Service Unavailable", None),
            CloudError::Failed(_)
        ));
        assert!(matches!(
            classify_status(502, r#"{"error":"transcription_failed"}"#, None),
            CloudError::Failed(_)
        ));
        assert!(matches!(
            classify_status(408, "", None),
            CloudError::Failed(_)
        ));
        assert_eq!(
            classify_status(429, "", Some(7)),
            CloudError::RateLimited {
                retry_after_secs: 7
            }
        );
    }

    #[test]
    fn farm_letters_are_voice_numbers() {
        let w = |s: Option<&str>| CloudWord {
            speaker: s.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(w(Some("A")).voice(), Some(0));
        assert_eq!(w(Some("C")).voice(), Some(2));
        assert_eq!(w(None).voice(), None);
        assert_eq!(w(Some("AB")).voice(), None);
        assert_eq!(w(Some("a")).voice(), None);
    }

    #[test]
    fn a_word_without_a_speaker_field_still_parses() {
        let t: CloudTranscript =
            serde_json::from_str(r#"{"text":"hi","words":[{"text":"hi","startMs":1,"endMs":2}]}"#)
                .unwrap();
        assert_eq!(t.words[0].speaker, None);
        assert_eq!(t.language, None);
        let t: CloudTranscript =
            serde_json::from_str(r#"{"text":"hi","language":"en","words":[{"text":"hi","startMs":1,"endMs":2,"speaker":"B"}]}"#).unwrap();
        assert_eq!(t.language.as_deref(), Some("en"));
        assert_eq!(t.words[0].voice(), Some(1));
    }

    #[test]
    fn session_names_keep_only_what_the_server_accepts() {
        assert_eq!(
            SpeakerSession::name("20261118T215402519Z-0y136b", "mic"),
            "20261118T215402519Z-0y136b:mic"
        );
        assert_eq!(SpeakerSession::name("a b/c", "system"), "abc:system");
    }

    #[test]
    fn shared_client_reuses_connections_across_clips_without_rebuilding() {
        let server = MockCloud::start(
            200,
            r#"{"text":"hello","language":"en","words":[{"text":"hello","startMs":10,"endMs":50}]}"#,
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        drop(client().unwrap());
        let builds = client_builds();
        let keywords = keywords_header(&["Cap Pro".into()]);
        for _ in 0..8 {
            let transcript = runtime
                .block_on(transcribe(
                    wav_bytes(&[0.1; 1_600]),
                    "en",
                    keywords.as_deref(),
                    None,
                    Duration::from_secs(30),
                    (server.url(), "token".into()),
                ))
                .unwrap();
            assert_eq!(transcript.text, "hello");
        }
        assert_eq!(server.requests.load(Ordering::Relaxed), 8);
        assert_eq!(
            server.accepted.load(Ordering::Relaxed),
            1,
            "one TCP/TLS connection serves every clip"
        );
        assert_eq!(client_builds(), builds, "the shared client was not rebuilt");
    }

    #[test]
    #[ignore = "release benchmark: run with --ignored --nocapture"]
    fn bench_cloud_transport_100_clips() {
        let server = MockCloud::start(
            200,
            r#"{"text":"hello","language":"en","words":[{"text":"hello","startMs":10,"endMs":50}]}"#,
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let samples = vec![0.1f32; 28 * RATE as usize];
        let wav = wav_bytes(&samples);
        let clip_bytes = wav.len();
        let vocabulary: Vec<String> = (0..40)
            .map(|i| match i % 4 {
                0 => format!("Cap Meeting Terms {i}"),
                1 => format!("naïve café item {i}"),
                _ => format!("Term{i}"),
            })
            .collect();
        let keywords = keywords_header(&vocabulary);
        assert_eq!(keywords.as_deref().map(|k| k.len() > 100), Some(true));
        let builds_before = client_builds();
        let cpu_before = process_cpu_ms();
        let started = Instant::now();
        for _ in 0..100 {
            runtime
                .block_on(transcribe(
                    wav.clone(),
                    "en",
                    keywords.as_deref(),
                    None,
                    Duration::from_secs(95),
                    (server.url(), "token".into()),
                ))
                .unwrap();
        }
        let elapsed = started.elapsed();
        let cpu_ms = (process_cpu_ms() - cpu_before).max(0.0);
        println!(
            "BENCH cloud_transport clips=100 clip_bytes={clip_bytes} wall_ms={:.1} per_clip_ms={:.2} connections={} requests={} body_bytes={} client_builds={} cpu_ms={:.1}",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 1000.0 / 100.0,
            server.accepted.load(Ordering::Relaxed),
            server.requests.load(Ordering::Relaxed),
            server.bytes.load(Ordering::Relaxed),
            client_builds().saturating_sub(builds_before),
            cpu_ms,
        );
        assert_eq!(server.requests.load(Ordering::Relaxed), 100);
        assert_eq!(server.accepted.load(Ordering::Relaxed), 1);
        assert_eq!(server.bytes.load(Ordering::Relaxed), clip_bytes * 100);
    }

    #[cfg(unix)]
    fn process_cpu_ms() -> f64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let result = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
        assert_eq!(result, 0);
        ts.tv_sec as f64 * 1000.0 + ts.tv_nsec as f64 / 1_000_000.0
    }

    #[cfg(not(unix))]
    fn process_cpu_ms() -> f64 {
        0.0
    }

    #[test]
    fn clip_times_map_back_to_the_meeting() {
        let clip = Clip {
            samples: vec![0.0; 16_000 * 3],
            parts: vec![
                ClipPart {
                    source_start_sample: 160_000,
                    clip_offset_samples: 0,
                    len: 16_000,
                },
                ClipPart {
                    source_start_sample: 480_000,
                    clip_offset_samples: 19_200,
                    len: 16_000,
                },
            ],
            jobs: Vec::new(),
            repair: None,
        };
        assert_eq!(clip.source_ms(500.0), Some(10_500));
        assert_eq!(clip.source_ms(1_100.0), None, "the gap between parts");
        assert_eq!(clip.source_ms(1_300.0), Some(30_100));
    }
}

#[cfg(test)]
mod repair_tests {
    use super::*;
    use crate::store::AuthSnapshot;
    use cap_meetings::library::{DocKind, Library, MeetingDetails};
    use serde_json::json;

    fn account(user: &str) -> AuthSnapshot {
        AuthSnapshot {
            server_url: "https://example.invalid".into(),
            user_id: Some(user.into()),
            token: Some("test-only".into()),
            plan_upgraded: true,
            ..AuthSnapshot::default()
        }
    }

    #[test]
    fn every_kept_and_scratch_part_needs_the_same_cloud_account() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(dir.path().join("documents")).unwrap();
        let mut note = library
            .create(DocKind::Meeting, chrono::Utc::now(), 21)
            .unwrap();
        let mut meeting = MeetingDetails {
            engine: Some("cloud".into()),
            ..MeetingDetails::default()
        };
        let auth = account("one");
        let enabled = Arc::new(AtomicBool::new(true));
        let permission = RepairAccess::for_meeting(&meeting, &auth, &enabled).unwrap();
        let part =
            json!({"file":"audio/you.ogg","source":"mic","cloudRepairAccount":permission.account});
        let scratch =
            json!({"file":"you-2.ogg","source":"mic","cloudRepairAccount":permission.account});
        meeting
            .extra
            .insert(persist::AUDIO_PARTS_KEY.into(), json!([part]));
        meeting
            .extra
            .insert(persist::SCRATCH_PARTS_KEY.into(), json!([scratch]));
        note.meeting = Some(meeting);
        library.save(&note).unwrap();
        let mut meeting = library.load(&note.id).unwrap().meeting.unwrap();
        let allows = |m: &MeetingDetails| RepairAccess::for_meeting(m, &auth, &enabled).is_some();
        assert!(allows(&meeting));
        for engine in [
            None,
            Some("none"),
            Some("local"),
            Some("local:base"),
            Some("future"),
        ] {
            meeting.engine = engine.map(str::to_owned);
            assert!(!allows(&meeting));
        }
        meeting.engine = Some("cloud".into());
        for key in [persist::AUDIO_PARTS_KEY, persist::SCRATCH_PARTS_KEY] {
            let mut mixed = meeting.clone();
            let part = &mut mixed.extra.get_mut(key).unwrap()[0];
            part.as_object_mut().unwrap().remove("cloudRepairAccount");
            assert!(!allows(&mixed));
            mixed.extra.get_mut(key).unwrap()[0]["cloudRepairAccount"] = "another-account".into();
            assert!(!allows(&mixed));
        }
        assert!(RepairAccess::for_meeting(&meeting, &account("two"), &enabled).is_none());
        enabled.store(false, Ordering::Release);
        assert!(!allows(&meeting));
        assert!(!permission.allows(&auth));
    }

    #[test]
    fn empty_and_explicit_default_servers_identify_the_same_account() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        std::fs::write(
            &path,
            json!({
                "general_settings":{"serverUrl":""},
                "auth":{"user_id":"one", "secret":{"api_key":"stub"}, "plan":{"upgraded":true}}
            })
            .to_string(),
        )
        .unwrap();
        crate::store::set_test_tauri_store_path(Some(path));
        let select = |url: &str| {
            assert!(crate::store::set_store_setting(
                "general_settings",
                "serverUrl",
                json!(url)
            ));
        };
        let enabled = Arc::new(AtomicBool::new(true));
        let auth = crate::store::auth_snapshot();
        let access = RepairAccess::for_live(&auth, &enabled).unwrap();
        let mut meeting = MeetingDetails {
            engine: Some("cloud".into()),
            ..Default::default()
        };
        finish_capture(&mut meeting, Some(&access), Some(&access), &auth);
        for url in ["", "  ", crate::store::DEFAULT_SERVER_URL] {
            select(url);
            let current = crate::store::auth_snapshot();
            assert!(RepairAccess::for_summary(&meeting, &current, &enabled, false).is_some());
            assert!(RepairAccess::for_meeting(&meeting, &current, &enabled).is_some());
            assert_eq!(
                access.transcription_credentials().unwrap().0,
                crate::store::DEFAULT_SERVER_URL
            );
            assert_eq!(
                access.summary_credentials().unwrap().0,
                crate::store::DEFAULT_SERVER_URL
            );
        }
        select("https://other.invalid");
        assert!(access.summary_credentials().is_err());
        select("");
        assert!(access.transcription_credentials().is_err());
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn account_digest_is_cached_across_attempts_and_rehashes_on_identity_change() {
        let auth = account("one");
        let permission = RepairAccess::for_live(&auth, &Arc::new(AtomicBool::new(true)))
            .unwrap()
            .simulate(auth.clone());
        assert!(permission.allows(&auth));
        let base = permission.account_hashes.load(Ordering::Relaxed);
        for _ in 0..100 {
            assert!(permission.allows(&auth));
            assert!(permission.transcription_credentials().is_ok());
            assert!(permission.summary_credentials().is_ok());
        }
        assert_eq!(permission.account_hashes.load(Ordering::Relaxed), base);
        let refreshed = AuthSnapshot {
            token: Some("refreshed".into()),
            ..auth.clone()
        };
        assert!(permission.allows(&refreshed));
        assert_eq!(permission.account_hashes.load(Ordering::Relaxed), base);
        let other_user = account("two");
        assert!(!permission.allows(&other_user));
        let after_user = permission.account_hashes.load(Ordering::Relaxed);
        assert_eq!(after_user, base + 1);
        assert!(!permission.allows(&other_user));
        assert_eq!(
            permission.account_hashes.load(Ordering::Relaxed),
            after_user,
            "a rejected identity stays cached until the snapshot changes"
        );
        let other_server = AuthSnapshot {
            server_url: "https://other.invalid".into(),
            ..auth.clone()
        };
        assert!(!permission.allows(&other_server));
        assert_eq!(permission.account_hashes.load(Ordering::Relaxed), base + 2);
        assert!(permission.allows(&auth));
        assert_eq!(permission.account_hashes.load(Ordering::Relaxed), base + 3);
        assert!(permission.transcription_credentials().is_ok());
        assert_eq!(permission.account_hashes.load(Ordering::Relaxed), base + 3);
    }

    #[test]
    fn a_queued_repair_rechecks_the_account_and_server_before_each_attempt() {
        let auth = account("one");
        let permission = RepairAccess::for_meeting(
            &MeetingDetails {
                engine: Some("cloud".into()),
                ..MeetingDetails::default()
            },
            &auth,
            &Arc::new(AtomicBool::new(true)),
        )
        .unwrap();
        assert!(permission.allows(&auth));
        assert!(permission.allows(&AuthSnapshot {
            token: Some("refreshed".into()),
            ..auth.clone()
        }));
        for changed in [
            account("two"),
            AuthSnapshot::default(),
            AuthSnapshot {
                token: None,
                ..auth.clone()
            },
            AuthSnapshot {
                user_id: None,
                ..auth.clone()
            },
            AuthSnapshot {
                plan_upgraded: false,
                ..auth.clone()
            },
            AuthSnapshot {
                server_url: "https://other.invalid".into(),
                ..auth.clone()
            },
        ] {
            assert!(!permission.allows(&changed));
        }
    }

    #[test]
    fn returning_to_the_same_account_cannot_authorize_a_mixed_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let auth = account("one");
        let enabled = Arc::new(AtomicBool::new(true));
        let sign_in = |user: &str, token: &str| {
            assert!(crate::store::set_auth(Some(json!({
                "user_id":user, "secret":{"api_key":token}, "plan":{"upgraded":true}
            }))));
        };
        std::fs::write(
            &path,
            r#"{"general_settings":{"serverUrl":"https://example.invalid"}}"#,
        )
        .unwrap();
        crate::store::set_test_tauri_store_path(Some(path));
        sign_in("one", "original");
        let session = || {
            RepairAccess::for_meeting(
                &MeetingDetails {
                    engine: Some("cloud".into()),
                    ..Default::default()
                },
                &auth,
                &enabled,
            )
            .unwrap()
        };
        let first = session();
        sign_in("one", "refreshed");
        assert!(first.allows(&crate::store::auth_snapshot()));
        assert!(crate::store::set_auth(None));
        sign_in("one", "back");
        assert!(!first.allows(&crate::store::auth_snapshot()));
        let second = session();
        sign_in("two", "other");
        sign_in("one", "back");
        assert!(!second.allows(&crate::store::auth_snapshot()));
        let third = session();
        for server in ["https://other.invalid", "https://example.invalid"] {
            assert!(crate::store::set_store_setting(
                "general_settings",
                "serverUrl",
                server.into()
            ));
        }
        assert!(!third.allows(&crate::store::auth_snapshot()));
        assert!(session().allows(&crate::store::auth_snapshot()));
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn an_observed_change_in_the_shared_store_ends_the_recording_permission() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let select =
            |user: &str| {
                std::fs::write(&path, json!({
                "general_settings":{"serverUrl":"https://example.invalid"},
                "auth":{"user_id":user, "secret":{"api_key":"stub"}, "plan":{"upgraded":true}}
            }).to_string()).unwrap();
                crate::store::auth_snapshot()
            };
        crate::store::set_test_tauri_store_path(Some(path.clone()));
        let enabled = Arc::new(AtomicBool::new(true));
        let initial = select("one");
        let access = RepairAccess::for_live(&initial, &enabled).unwrap();
        let manual = RepairAccess::manual().unwrap();
        assert!(manual.summary_credentials().is_ok());
        let mut meeting = MeetingDetails {
            engine: Some("cloud".into()),
            ..Default::default()
        };
        meeting.extra.insert(
            persist::SCRATCH_PARTS_KEY.into(),
            json!([{"file":"you.ogg","source":"mic"}]),
        );
        assert_eq!(select("another").user_id.as_deref(), Some("another"));
        let current = select("one");
        finish_capture(&mut meeting, Some(&access), Some(&access), &current);
        assert!(RepairAccess::for_meeting(&meeting, &current, &enabled).is_none());
        assert!(RepairAccess::for_summary(&meeting, &current, &enabled, false).is_none());
        assert!(access.transcription_credentials().is_err());
        assert!(access.summary_credentials().is_err());
        assert!(manual.summary_credentials().is_err());
        assert!(
            RepairAccess::for_live(&current, &enabled)
                .unwrap()
                .transcription_credentials()
                .is_ok()
        );
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn stopped_parts_and_automatic_notes_require_continuous_permission() {
        let auth = account("one");
        for revoked in [false, true] {
            let mut engine = Arc::new(AtomicBool::new(true));
            let mut summaries = Arc::new(AtomicBool::new(true));
            let mut meeting = MeetingDetails {
                engine: Some("cloud".into()),
                ..MeetingDetails::default()
            };
            let audio = RepairAccess::for_meeting(&meeting, &auth, &engine);
            let notes = RepairAccess::for_summary(&meeting, &auth, &summaries, true);
            meeting.extra.insert(
                persist::SCRATCH_PARTS_KEY.into(),
                json!([{"file":"you.ogg"},{"file":"you-2.ogg"}]),
            );
            assert!(RepairAccess::for_meeting(&meeting, &auth, &engine).is_none());
            assert!(RepairAccess::for_summary(&meeting, &auth, &summaries, false).is_none());
            if revoked {
                update_permission(&mut engine, false);
                update_permission(&mut summaries, false);
                update_permission(&mut engine, true);
                update_permission(&mut summaries, true);
            }
            finish_capture(&mut meeting, audio.as_ref(), notes.as_ref(), &auth);
            assert_eq!(
                audio
                    .unwrap()
                    .simulate(auth.clone())
                    .transcription_credentials()
                    .is_ok(),
                !revoked
            );
            assert_eq!(
                notes
                    .unwrap()
                    .simulate(auth.clone())
                    .summary_credentials()
                    .is_ok(),
                !revoked
            );
            assert_eq!(
                RepairAccess::for_meeting(&meeting, &auth, &engine).is_some(),
                !revoked
            );
            assert_eq!(
                RepairAccess::for_summary(&meeting, &auth, &summaries, false).is_some(),
                !revoked
            );
        }
    }

    #[test]
    fn a_local_transcript_only_gets_automatic_notes_for_its_original_account() {
        let auth = account("one");
        let enabled = Arc::new(AtomicBool::new(true));
        let mut meeting = MeetingDetails {
            engine: Some("local:test".into()),
            ..MeetingDetails::default()
        };
        let notes = RepairAccess::for_summary(&meeting, &auth, &enabled, true).unwrap();
        finish_capture(&mut meeting, None, Some(&notes), &auth);
        assert!(RepairAccess::for_meeting(&meeting, &auth, &enabled).is_none());
        let mut sends = 0;
        for current in [
            account("two"),
            AuthSnapshot::default(),
            AuthSnapshot {
                server_url: "https://other.invalid".into(),
                ..auth.clone()
            },
            auth,
        ] {
            if let Some(permission) = RepairAccess::for_summary(&meeting, &current, &enabled, false)
            {
                assert_eq!(current.user_id.as_deref(), Some("one"));
                assert_eq!(current.server_url, "https://example.invalid");
                permission
                    .simulate(current.clone())
                    .summary_credentials()
                    .unwrap();
                sends += 1;
            }
        }
        assert_eq!(sends, 1);
    }
}
