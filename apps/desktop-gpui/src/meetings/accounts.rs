use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use cap_calendar::{
    CalendarEvent, CalendarInfo, HttpMethod, HttpRequestSpec,
    google::{
        GoogleOptions, google_calendar_list_request, google_events_request,
        parse_google_calendar_list, parse_google_events_with,
    },
    graph::{
        GraphOptions, graph_calendar_view_request, graph_calendars_request, parse_graph_calendars,
        parse_graph_events_with,
    },
    oauth::{self, AuthError, OAuthClient, Pkce},
};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use super::persist;

pub use cap_calendar::oauth::OAuthProvider as Provider;

const ACCOUNTS_FILE: &str = "calendar-accounts.json";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
const ACCEPT_POLL: Duration = Duration::from_millis(40);
const REQUEST_LIMIT: usize = 16 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(2);
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;
const MAX_CALENDAR_PAGES: usize = 128;
const MAX_EVENT_PAGES: usize = 8;
const TOKEN_MARGIN: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectError {
    NotConfigured,
    Cancelled,
    Denied,
    Network,
    Rejected,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectState {
    #[default]
    Idle,
    WaitingForBrowser(Provider),
    Finishing(Provider),
    Failed(Provider, ConnectError),
}

impl ConnectState {
    pub fn busy(self) -> Option<Provider> {
        match self {
            Self::WaitingForBrowser(provider) | Self::Finishing(provider) => Some(provider),
            Self::Idle | Self::Failed(..) => None,
        }
    }
}

fn setting(runtime: &str, built_in: Option<&'static str>) -> Option<String> {
    chosen(std::env::var(runtime).ok(), built_in)
}

fn chosen(runtime: Option<String>, built_in: Option<&'static str>) -> Option<String> {
    runtime
        .or_else(|| built_in.map(str::to_string))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn client_id(provider: Provider) -> Option<String> {
    match provider {
        Provider::Google => setting(
            "CAP_GOOGLE_CALENDAR_CLIENT_ID",
            option_env!("CAP_GOOGLE_CALENDAR_CLIENT_ID"),
        ),
        Provider::Microsoft => setting(
            "CAP_MICROSOFT_CALENDAR_CLIENT_ID",
            option_env!("CAP_MICROSOFT_CALENDAR_CLIENT_ID"),
        ),
    }
}

pub fn configured(provider: Provider) -> bool {
    sign_in_client(provider).is_some()
}

fn sign_in_client(provider: Provider) -> Option<OAuthClient> {
    client(provider).filter(|client| provider != Provider::Google || client.client_secret.is_some())
}

fn client(provider: Provider) -> Option<OAuthClient> {
    let id = client_id(provider)?;
    Some(match provider {
        // Google issues a "secret" to installed-app clients and requires it at
        // the token endpoint; it identifies the app and protects nothing, PKCE
        // does that.
        Provider::Google => OAuthClient::google(
            id,
            setting(
                "CAP_GOOGLE_CALENDAR_CLIENT_SECRET",
                option_env!("CAP_GOOGLE_CALENDAR_CLIENT_SECRET"),
            ),
        ),
        Provider::Microsoft => OAuthClient::microsoft(id),
    })
}

fn random(len: usize) -> Result<Vec<u8>, ConnectError> {
    let mut bytes = vec![0u8; len];
    getrandom::getrandom(&mut bytes).map_err(|_| ConnectError::Rejected)?;
    Ok(bytes)
}

pub struct Connected {
    pub provider: Provider,
    pub email: String,
    pub refresh_token: String,
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub struct Pending {
    provider: Provider,
    client: OAuthClient,
    listener: TcpListener,
    redirect_uri: String,
    state: String,
    verifier: String,
    pub authorize_url: String,
    pub cancel: Cancel,
}

impl Pending {
    pub fn new(provider: Provider) -> Result<Self, ConnectError> {
        let client = sign_in_client(provider).ok_or(ConnectError::NotConfigured)?;
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| ConnectError::Rejected)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| ConnectError::Rejected)?;
        let port = listener
            .local_addr()
            .map_err(|_| ConnectError::Rejected)?
            .port();
        // Microsoft only treats `localhost` as a loopback redirect whose port
        // may vary; Google documents the literal address.
        let redirect_uri = match provider {
            Provider::Google => format!("http://127.0.0.1:{port}"),
            Provider::Microsoft => format!("http://localhost:{port}"),
        };
        let pkce = Pkce::from_random(&random(64)?).map_err(|_| ConnectError::Rejected)?;
        let state = oauth::state_from_random(&random(24)?).map_err(|_| ConnectError::Rejected)?;
        let authorize_url =
            oauth::authorize_url(&client, &redirect_uri, &state, &pkce.challenge, None);
        Ok(Self {
            provider,
            client,
            listener,
            redirect_uri,
            state,
            verifier: pkce.verifier,
            authorize_url,
            cancel: Cancel::default(),
        })
    }

    pub async fn finish(self) -> Result<Connected, ConnectError> {
        let Self {
            provider,
            client,
            listener,
            redirect_uri,
            state,
            verifier,
            cancel,
            ..
        } = self;
        let code = tokio::task::spawn_blocking(move || wait_for_code(&listener, &state, &cancel))
            .await
            .map_err(|_| ConnectError::Rejected)??;
        let http = http_client().map_err(|_| ConnectError::Network)?;
        let spec = oauth::token_request(&client, &code, &verifier, &redirect_uri);
        let (_, body) = send(&http, &spec, None)
            .await
            .map_err(|_| ConnectError::Network)?;
        let tokens = oauth::parse_token_response(&body).map_err(|error| {
            tracing::warn!(?provider, %error, "calendar sign-in was rejected");
            match error {
                AuthError::AccessDenied => ConnectError::Denied,
                _ => ConnectError::Rejected,
            }
        })?;
        if !oauth::grants_calendar(&client, tokens.scope.as_deref()) {
            tracing::warn!(?provider, "calendar sign-in did not grant calendar access");
            return Err(ConnectError::Denied);
        }
        let Some(refresh_token) = tokens.refresh_token else {
            tracing::warn!(?provider, "calendar sign-in returned no refresh token");
            return Err(ConnectError::Rejected);
        };
        Ok(Connected {
            provider,
            email: tokens.id_token_email.unwrap_or_default(),
            refresh_token,
        })
    }
}

fn respond(stream: &mut TcpStream, status: &str, page: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.flush();
}

/// One deadline for the whole request line: the listener serves one
/// connection at a time, so a client that trickles bytes must not hold the
/// browser's redirect behind it.
fn request_target(stream: &mut TcpStream) -> Option<String> {
    stream.set_nonblocking(false).ok()?;
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let mut buffer = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    while !buffer.windows(2).any(|pair| pair == b"\r\n") {
        if buffer.len() >= REQUEST_LIMIT {
            return None;
        }
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    let line = buffer.split(|byte| *byte == b'\r').next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut parts = line.split(' ');
    (parts.next()? == "GET").then_some(())?;
    parts.next().map(str::to_string)
}

fn wait_for_code(
    listener: &TcpListener,
    state: &str,
    cancel: &Cancel,
) -> Result<String, ConnectError> {
    let deadline = Instant::now() + SIGN_IN_TIMEOUT;
    loop {
        if cancel.cancelled() || Instant::now() >= deadline {
            return Err(ConnectError::Cancelled);
        }
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL);
                continue;
            }
            Err(_) => return Err(ConnectError::Rejected),
        };
        let Some(target) = request_target(&mut stream) else {
            continue;
        };
        let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
        if path != "/" || query.is_empty() {
            respond(&mut stream, "404 Not Found", &crate::local_page::unknown());
            continue;
        }
        match oauth::parse_redirect(query, state) {
            Ok(code) => {
                respond(
                    &mut stream,
                    "200 OK",
                    &crate::local_page::calendar_connected(),
                );
                return Ok(code.code);
            }
            Err(AuthError::AccessDenied) => {
                respond(
                    &mut stream,
                    "200 OK",
                    &crate::local_page::calendar_not_connected(),
                );
                return Err(ConnectError::Denied);
            }
            Err(AuthError::Provider { error, .. }) => {
                tracing::warn!(error, "calendar sign-in redirect carried an error");
                respond(
                    &mut stream,
                    "200 OK",
                    &crate::local_page::calendar_not_connected(),
                );
                return Err(ConnectError::Rejected);
            }
            Err(_) => respond(
                &mut stream,
                "400 Bad Request",
                &crate::local_page::unknown(),
            ),
        }
    }
}

fn http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Cap/", env!("CARGO_PKG_VERSION")))
        .build()
}

#[derive(Debug)]
enum SendError {
    Network(reqwest::Error),
    TooLarge,
}

async fn send(
    http: &reqwest::Client,
    spec: &HttpRequestSpec,
    bearer: Option<&str>,
) -> Result<(u16, String), SendError> {
    let url = spec.url_with_query();
    let mut request = match spec.method {
        HttpMethod::Get => http.get(url),
        HttpMethod::Post => http.post(url).form(&spec.form),
    };
    for (name, value) in &spec.headers {
        if !name.eq_ignore_ascii_case("content-type") {
            request = request.header(name, value);
        }
    }
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(SendError::Network)?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(SendError::Network)?;
        if body.len() + chunk.len() > RESPONSE_LIMIT {
            return Err(SendError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Stored {
    refresh_token: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AccountsFile {
    accounts: BTreeMap<String, Stored>,
}

fn accounts_path(dir: &Path) -> PathBuf {
    dir.join(ACCOUNTS_FILE)
}

fn read_accounts(dir: &Path) -> AccountsFile {
    persist::read_store(&accounts_path(dir)).unwrap_or_default()
}

fn write_accounts(dir: &Path, file: &AccountsFile) -> std::io::Result<()> {
    persist::atomic_write_private(&accounts_path(dir), &serde_json::to_vec_pretty(file)?)
}

/// Held for every change to the accounts file and the access token cache, so
/// a refresh that finishes as its account is removed cannot bring it back.
fn accounts_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn store_refresh_token(dir: &Path, id: &str, refresh_token: &str) -> std::io::Result<()> {
    let _held = accounts_lock();
    let mut file = read_accounts(dir);
    file.accounts.insert(
        id.to_string(),
        Stored {
            refresh_token: refresh_token.to_string(),
        },
    );
    write_accounts(dir, &file)?;
    access_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    Ok(())
}

pub fn forget(dir: &Path, id: &str) {
    let _held = accounts_lock();
    access_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    let mut file = read_accounts(dir);
    if file.accounts.remove(id).is_some()
        && let Err(error) = write_accounts(dir, &file)
    {
        tracing::warn!(%error, "could not update the calendar accounts file");
    }
}

fn refresh_token(dir: &Path, id: &str) -> Option<String> {
    read_accounts(dir)
        .accounts
        .remove(id)
        .map(|stored| stored.refresh_token)
        .filter(|token| !token.is_empty())
}

// A cached token is reused only while both clocks say it is fresh: `Instant`
// stops while macOS and Linux are asleep, and the wall clock can be set back.
struct CachedToken {
    token: String,
    until: Instant,
    until_wall: SystemTime,
}

fn access_tokens() -> &'static Mutex<HashMap<String, CachedToken>> {
    static TOKENS: std::sync::OnceLock<Mutex<HashMap<String, CachedToken>>> =
        std::sync::OnceLock::new();
    TOKENS.get_or_init(Default::default)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    SignInAgain,
    NotConfigured,
    Offline,
    /// The provider asked Cap to slow down; the sign-in is fine.
    RateLimited,
    /// Refused for this one resource (a calendar Cap may not read), not for
    /// the account.
    Forbidden(String),
    Server(String),
}

impl FetchError {
    /// Whether every other request of the account would fail the same way.
    fn ends_the_account(&self) -> bool {
        matches!(
            self,
            Self::SignInAgain | Self::NotConfigured | Self::Offline | Self::RateLimited
        )
    }
}

/// Reads why a 403 or 429 was sent. Google lists `reason`s (and a `status`)
/// under `error`; Graph puts a `code` there.
fn refusal(status: u16, body: &str) -> FetchError {
    if status == 429 {
        return FetchError::RateLimited;
    }
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let error = &value["error"];
    let mut reasons: Vec<&str> = error["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|item| [item["reason"].as_str(), item["domain"].as_str()])
        .chain(
            error["details"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| item["reason"].as_str()),
        )
        .flatten()
        .collect();
    reasons.extend(error["status"].as_str());
    reasons.extend(error["code"].as_str());
    let rate_limited = reasons.iter().any(|reason| {
        matches!(
            *reason,
            "usageLimits"
                | "rateLimitExceeded"
                | "userRateLimitExceeded"
                | "quotaExceeded"
                | "dailyLimitExceeded"
                | "RATE_LIMIT_EXCEEDED"
                | "RESOURCE_EXHAUSTED"
        )
    });
    let not_granted = reasons.iter().any(|reason| {
        matches!(
            *reason,
            "insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT" | "authError"
        )
    });
    if rate_limited {
        FetchError::RateLimited
    } else if not_granted {
        FetchError::SignInAgain
    } else {
        FetchError::Forbidden(format!("the calendar service answered {status}"))
    }
}

async fn access_token(
    http: &reqwest::Client,
    dir: &Path,
    id: &str,
    client: &OAuthClient,
) -> Result<String, FetchError> {
    if let Some(token) = cached_access_token(id) {
        return Ok(token);
    }
    let refresh = refresh_token(dir, id).ok_or(FetchError::SignInAgain)?;
    let spec = oauth::refresh_request(client, &refresh);
    let (status, body) = send(http, &spec, None).await.map_err(|error| match error {
        SendError::Network(_) => FetchError::Offline,
        SendError::TooLarge => FetchError::Server("oversized token response".into()),
    })?;
    let tokens = match oauth::parse_token_response(&body) {
        Ok(tokens) => tokens,
        Err(AuthError::Provider { error, .. })
            if matches!(error.as_str(), "invalid_grant" | "interaction_required") =>
        {
            return Err(FetchError::SignInAgain);
        }
        Err(AuthError::AccessDenied) => return Err(FetchError::SignInAgain),
        Err(error) => {
            return Err(FetchError::Server(format!(
                "token refresh failed with {status}: {error}"
            )));
        }
    };
    if !keep_refreshed(dir, id, &refresh, &tokens) {
        return Err(FetchError::SignInAgain);
    }
    Ok(tokens.access_token)
}

fn cached_access_token(id: &str) -> Option<String> {
    access_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .filter(|cached| cached.until > Instant::now() && cached.until_wall > SystemTime::now())
        .map(|cached| cached.token.clone())
}

/// Saves what a refresh returned, unless the account was removed while it
/// ran: then nothing is saved or cached and this returns false.
fn keep_refreshed(dir: &Path, id: &str, refresh: &str, tokens: &oauth::Tokens) -> bool {
    let _held = accounts_lock();
    let mut file = read_accounts(dir);
    let Some(stored) = file.accounts.get_mut(id) else {
        return false;
    };
    if stored.refresh_token != refresh {
        return false;
    }
    if let Some(rotated) = tokens.refresh_token.as_deref().filter(|t| *t != refresh) {
        stored.refresh_token = rotated.to_string();
        if let Err(error) = write_accounts(dir, &file) {
            tracing::warn!(%error, "could not save the rotated calendar token");
        }
    }
    let lifetime =
        Duration::from_secs(tokens.expires_in.unwrap_or(600)).saturating_sub(TOKEN_MARGIN);
    let (now, wall) = (Instant::now(), SystemTime::now());
    access_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            id.to_string(),
            CachedToken {
                token: tokens.access_token.clone(),
                until: now.checked_add(lifetime).unwrap_or(now),
                until_wall: wall.checked_add(lifetime).unwrap_or(wall),
            },
        );
    true
}

async fn get_json(
    http: &reqwest::Client,
    spec: &HttpRequestSpec,
    token: &str,
    id: &str,
) -> Result<String, FetchError> {
    let (status, body) = send(http, spec, Some(token))
        .await
        .map_err(|error| match error {
            SendError::Network(_) => FetchError::Offline,
            SendError::TooLarge => FetchError::Server("oversized calendar response".into()),
        })?;
    match status {
        200..=299 => Ok(body),
        401 => {
            access_tokens()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            Err(FetchError::SignInAgain)
        }
        403 | 429 => Err(refusal(status, &body)),
        _ => Err(FetchError::Server(format!(
            "the calendar service answered {status}"
        ))),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CalendarSelection {
    #[default]
    Legacy,
    Pending,
    Selected(BTreeSet<String>),
}

pub struct AccountFetch {
    pub events: Vec<CalendarEvent>,
    pub calendars: Vec<(CalendarInfo, bool)>,
    /// Calendars that could not be read this time; their events from the
    /// last good read stay.
    pub unread: Vec<String>,
}

fn shape(error: cap_calendar::Error) -> FetchError {
    FetchError::Server(error.to_string())
}

pub async fn fetch(
    dir: &Path,
    id: &str,
    provider: Provider,
    email: &str,
    selection: &CalendarSelection,
    window: std::ops::Range<DateTime<Utc>>,
) -> Result<AccountFetch, FetchError> {
    let client = client(provider).ok_or(FetchError::NotConfigured)?;
    let http = http_client().map_err(|_| FetchError::Offline)?;
    let token = access_token(&http, dir, id, &client).await?;
    let http = &http;
    let token = token.as_str();
    fetch_with(provider, email, selection, window, |spec| async move {
        get_json(http, &spec, token, id).await
    })
    .await
}

async fn fetch_with<F: Future<Output = Result<String, FetchError>>>(
    provider: Provider,
    email: &str,
    selection: &CalendarSelection,
    window: std::ops::Range<DateTime<Utc>>,
    mut get: impl FnMut(HttpRequestSpec) -> F,
) -> Result<AccountFetch, FetchError> {
    let mut self_emails: Vec<String> = Some(email.to_string())
        .filter(|email| !email.is_empty())
        .into_iter()
        .collect();

    let mut calendars = Vec::new();
    let mut next: Option<String> = None;
    let mut seen_pages = HashSet::new();
    let mut seen_ids = HashSet::new();
    loop {
        let spec = match provider {
            Provider::Google => google_calendar_list_request(next.as_deref()),
            Provider::Microsoft => graph_calendars_request(next.as_deref()).map_err(shape)?,
        };
        let body = get(spec).await.map_err(|error| match error {
            FetchError::Forbidden(_) => FetchError::SignInAgain,
            error => error,
        })?;
        let page = match provider {
            Provider::Google => parse_google_calendar_list(&body),
            Provider::Microsoft => parse_graph_calendars(&body),
        }
        .map_err(shape)?;
        calendars.extend(
            page.items
                .into_iter()
                .filter(|cal| seen_ids.insert(cal.id.clone())),
        );
        next = page.next;
        match &next {
            None => break,
            Some(_) if seen_pages.len() + 1 >= MAX_CALENDAR_PAGES => {
                return Err(FetchError::Server(
                    "calendar list exceeded the page limit".into(),
                ));
            }
            Some(page) if seen_pages.insert(page.clone()) => {}
            Some(_) => return Err(FetchError::Server("calendar list repeated a page".into())),
        }
    }

    self_emails = self_addresses(self_emails, &calendars);

    let mut chosen: Vec<(CalendarInfo, bool)> = calendars
        .into_iter()
        .map(|calendar| {
            let wanted = match selection {
                CalendarSelection::Selected(ids) => ids.contains(&calendar.id),
                CalendarSelection::Pending | CalendarSelection::Legacy => {
                    calendar.primary || calendar.selected
                }
            };
            (calendar, wanted)
        })
        .collect();
    chosen.sort_by_key(|(calendar, wanted)| (!wanted, !calendar.primary));
    if selection == &CalendarSelection::Pending {
        return Ok(AccountFetch {
            events: Vec::new(),
            calendars: chosen,
            unread: Vec::new(),
        });
    }

    let mut gathered = Gathered::default();
    for (calendar, _) in chosen.iter().filter(|(_, wanted)| *wanted) {
        let read = calendar_events(&mut get, provider, calendar, &window, &self_emails)
            .await
            .map(|events| keep_for_account(calendar, &self_emails, events));
        gathered.add(&calendar.id, read)?;
    }
    let (events, unread) = gathered.finish()?;
    Ok(AccountFetch {
        events,
        calendars: chosen,
        unread,
    })
}

/// The account's addresses: the one it signed in with, plus the owner of its
/// main calendar. In Microsoft tenants the sign-in name (UPN) can differ from
/// the mailbox address that Outlook puts on the user's calendars and
/// invitations.
fn self_addresses(mut emails: Vec<String>, calendars: &[CalendarInfo]) -> Vec<String> {
    for owner in calendars
        .iter()
        .filter(|calendar| calendar.primary)
        .filter_map(|calendar| calendar.owner_email.as_deref())
    {
        if !emails
            .iter()
            .any(|e| e.trim().eq_ignore_ascii_case(owner.trim()))
        {
            emails.push(owner.to_string());
        }
    }
    emails
}

/// The account's calendars as they are read: one Cap may not read (or that
/// fails on its own) is skipped, so the others still sync; an error that
/// every request would hit ends the account's refresh.
#[derive(Default)]
struct Gathered {
    events: Vec<CalendarEvent>,
    read: usize,
    unread: Vec<String>,
    first_failure: Option<FetchError>,
}

impl Gathered {
    fn add(
        &mut self,
        calendar_id: &str,
        read: Result<Vec<CalendarEvent>, FetchError>,
    ) -> Result<(), FetchError> {
        match read {
            Ok(events) => {
                self.read += 1;
                self.events.extend(events);
            }
            Err(error) if error.ends_the_account() => return Err(error),
            Err(error) => {
                tracing::warn!(?error, "skipped a calendar that could not be read");
                self.unread.push(calendar_id.to_string());
                self.first_failure.get_or_insert(error);
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<(Vec<CalendarEvent>, Vec<String>), FetchError> {
        match self.first_failure {
            Some(error) if self.read == 0 => Err(error),
            _ => Ok((self.events, self.unread)),
        }
    }
}

async fn calendar_events<F: Future<Output = Result<String, FetchError>>>(
    get: &mut impl FnMut(HttpRequestSpec) -> F,
    provider: Provider,
    calendar: &CalendarInfo,
    window: &std::ops::Range<DateTime<Utc>>,
    self_emails: &[String],
) -> Result<Vec<CalendarEvent>, FetchError> {
    let mut events = Vec::new();
    let mut next: Option<String> = None;
    for _ in 0..MAX_EVENT_PAGES {
        let spec = match provider {
            Provider::Google => google_events_request(&calendar.id, window, next.as_deref()),
            Provider::Microsoft => {
                graph_calendar_view_request(Some(&calendar.id), window, next.as_deref())
                    .map_err(shape)?
            }
        };
        let body = get(spec).await?;
        let page = match provider {
            Provider::Google => parse_google_events_with(
                &body,
                &calendar.id,
                &GoogleOptions {
                    self_emails: self_emails.to_vec(),
                    ..GoogleOptions::default()
                },
            ),
            Provider::Microsoft => parse_graph_events_with(
                &body,
                &calendar.id,
                &GraphOptions {
                    self_emails: self_emails.to_vec(),
                    ..GraphOptions::default()
                },
            ),
        }
        .map_err(shape)?;
        events.extend(page.items);
        next = page.next;
        if next.is_none() {
            break;
        }
    }
    Ok(events)
}

/// A calendar shared by someone else (a coworker's, ticked in Google's
/// sidebar) only adds the meetings the user is on, so their private meetings
/// never become the user's prompts or notes.
fn keep_for_account(
    calendar: &CalendarInfo,
    self_emails: &[String],
    events: Vec<CalendarEvent>,
) -> Vec<CalendarEvent> {
    if calendar.is_own(self_emails) {
        return events;
    }
    events
        .into_iter()
        .filter_map(|mut event| event.mark_self_by_email(self_emails).then_some(event))
        .collect()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::fs;

    use super::*;

    #[tokio::test]
    async fn new_connections_list_all_pages_and_only_request_events_after_confirmation() {
        for provider in [Provider::Google, Provider::Microsoft] {
            let now = Utc::now();
            let window = now..now + chrono::Duration::days(1);
            let mut page = 0;
            let mut event_requests = Vec::new();
            let pending = fetch_with(
                provider,
                "ada@example.com",
                &CalendarSelection::Pending,
                window.clone(),
                |spec: HttpRequestSpec| {
                    let prefix = match provider {
                        Provider::Google => {
                            "https://www.googleapis.com/calendar/v3/users/me/calendarList"
                        }
                        Provider::Microsoft => "https://graph.microsoft.com/v1.0/me/calendars",
                    };
                    assert_eq!(spec.url.split('?').next(), Some(prefix));
                    if page > 0 {
                        match provider {
                            Provider::Google => assert!(
                                spec.query
                                    .contains(&("pageToken".to_string(), format!("token-{page}")))
                            ),
                            Provider::Microsoft => {
                                assert_eq!(spec.url, format!("{prefix}?page={page}"))
                            }
                        }
                    }
                    let mut items = Vec::new();
                    for index in [page * 2, page * 2 + 1] {
                        items.push(serde_json::json!({
                            "id": format!("cal-{index}"),
                            "summary": format!("Calendar {index}"),
                            "name": format!("Calendar {index}"),
                            "accessRole": "reader",
                            "owner": {"address": "team@example.com"},
                            "hidden": true,
                            "selected": false,
                            "primary": index == 0,
                            "isDefaultCalendar": index == 0,
                        }));
                    }
                    page += 1;
                    let response = match provider {
                        Provider::Google => serde_json::json!({
                            "items": items,
                            "nextPageToken": (page < 9).then(|| format!("token-{page}")),
                        }),
                        Provider::Microsoft => serde_json::json!({
                            "value": items,
                            "@odata.nextLink": (page < 9).then(|| format!("{prefix}?page={page}")),
                        }),
                    };
                    std::future::ready(Ok(response.to_string()))
                },
            )
            .await
            .unwrap();
            assert_eq!(page, 9);
            assert_eq!(pending.calendars.len(), 18);
            assert!(pending.events.is_empty());
            assert!(pending.calendars[0].1);
            assert_eq!(pending.calendars[17].0.name, "Calendar 17");
            assert_eq!(pending.calendars[17].1, provider == Provider::Microsoft);

            let selected: BTreeSet<_> = (3..18).map(|i| format!("cal-{i}")).collect();
            for ids in [BTreeSet::new(), selected] {
                event_requests.clear();
                let fetched = fetch_with(
                    provider,
                    "ada@example.com",
                    &CalendarSelection::Selected(ids.clone()),
                    window.clone(),
                    |spec: HttpRequestSpec| {
                        if spec.url.ends_with("/calendarList")
                            || spec.url.ends_with("/me/calendars")
                        {
                            let items = (0..18)
                                .map(|i| serde_json::json!({"id": format!("cal-{i}")}))
                                .collect::<Vec<_>>();
                            return std::future::ready(Ok(match provider {
                                Provider::Google => serde_json::json!({"items": items}),
                                Provider::Microsoft => serde_json::json!({"value": items}),
                            }
                            .to_string()));
                        }
                        event_requests.push(spec.url);
                        std::future::ready(Ok(r#"{"items":[],"value":[]}"#.to_string()))
                    },
                )
                .await
                .unwrap();
                assert_eq!(event_requests.len(), ids.len());
                assert_eq!(
                    fetched.calendars.iter().filter(|(_, on)| *on).count(),
                    ids.len()
                );
                for id in ids {
                    let suffix = match provider {
                        Provider::Google => format!("/{id}/events"),
                        Provider::Microsoft => format!("/{id}/calendarView"),
                    };
                    assert!(event_requests.iter().any(|url| url.ends_with(&suffix)));
                }
            }
        }
    }

    #[tokio::test]
    async fn a_calendar_list_with_endless_distinct_tokens_stops_without_publishing() {
        let now = Utc::now();
        let mut requests = 0;
        let result = fetch_with(
            Provider::Google,
            "ada@example.com",
            &CalendarSelection::Pending,
            now..now + chrono::Duration::days(1),
            |_| {
                requests += 1;
                assert!(requests <= MAX_CALENDAR_PAGES);
                std::future::ready(Ok(format!(
                    r#"{{"items":[],"nextPageToken":"page-{requests}"}}"#
                )))
            },
        )
        .await;
        assert!(matches!(result, Err(FetchError::Server(_))));
        assert_eq!(requests, MAX_CALENDAR_PAGES);
    }

    #[tokio::test]
    async fn a_repeated_calendar_page_cannot_loop_or_publish_an_incomplete_list() {
        let now = Utc::now();
        let mut requests = 0;
        let result = fetch_with(
            Provider::Google,
            "ada@example.com",
            &CalendarSelection::Pending,
            now..now + chrono::Duration::days(1),
            |_| {
                requests += 1;
                assert!(requests <= 2);
                std::future::ready(Ok(r#"{"items":[],"nextPageToken":"loop"}"#.to_string()))
            },
        )
        .await;
        assert!(matches!(result, Err(FetchError::Server(_))));
        assert_eq!(requests, 2);
    }

    #[test]
    fn an_outlook_account_whose_sign_in_name_is_not_its_mailbox_keeps_its_own_calendars() {
        use cap_calendar::{Person, Response};
        // Signed in as the tenant UPN; Outlook names the mailbox address.
        let upn = vec!["jo@corp.onmicrosoft.com".to_string()];
        let calendar = |id: &str, primary: bool, owner: &str| CalendarInfo {
            id: id.into(),
            primary,
            access_role: Some("writer".into()),
            owner_email: Some(owner.into()),
            ..CalendarInfo::default()
        };
        let calendars = vec![
            calendar("default", true, "Jo@corp.com"),
            calendar("side project", false, "jo@corp.com"),
            calendar("boss", false, "boss@corp.com"),
        ];
        let selfs = self_addresses(upn, &calendars);
        assert_eq!(selfs, ["jo@corp.onmicrosoft.com", "Jo@corp.com"]);

        let solo = CalendarEvent {
            id: "focus".into(),
            ..CalendarEvent::default()
        };
        assert_eq!(
            keep_for_account(&calendars[1], &selfs, vec![solo.clone()]),
            vec![solo.clone()],
            "an event alone on the user's own second calendar stays"
        );
        let invited = CalendarEvent {
            id: "review".into(),
            organizer: Some(Person {
                email: Some("boss@corp.com".into()),
                is_self: true,
                response: Response::Accepted,
                ..Person::default()
            }),
            attendees: vec![Person {
                email: Some("jo@corp.com".into()),
                response: Response::Accepted,
                ..Person::default()
            }],
            ..CalendarEvent::default()
        };
        let kept = keep_for_account(&calendars[2], &selfs, vec![solo, invited]);
        assert_eq!(kept.len(), 1, "the boss's own block stays out");
        assert_eq!(
            kept[0].id, "review",
            "an invitation to the mailbox address counts"
        );
        assert!(kept[0].attendees[0].is_self);
    }

    #[test]
    fn a_shared_calendar_adds_only_the_meetings_the_user_is_on() {
        use cap_calendar::{Person, Response};
        let me = "me@example.com";
        let selfs = vec![me.to_string()];
        let person = |email: &str, is_self: bool, response: Response| Person {
            name: None,
            email: Some(email.into()),
            is_self,
            response,
        };
        let event = |id: &str, organizer: Person, attendees: Vec<Person>| CalendarEvent {
            id: id.into(),
            organizer: Some(organizer),
            attendees,
            ..CalendarEvent::default()
        };
        // On the boss's calendar Google marks the boss as `self`.
        let boss = |response| person("boss@example.com", true, response);
        let private = event("private", boss(Response::Accepted), vec![]);
        let invited = event(
            "invited",
            boss(Response::Accepted),
            vec![
                boss(Response::Accepted),
                person("ME@example.com", false, Response::Declined),
            ],
        );
        let organized = event(
            "organized",
            person(me, false, Response::Unknown),
            vec![boss(Response::Accepted)],
        );
        let shared = CalendarInfo {
            id: "boss@example.com".into(),
            access_role: Some("writer".into()),
            owner_email: Some("boss@example.com".into()),
            ..CalendarInfo::default()
        };

        let kept = keep_for_account(
            &shared,
            &selfs,
            vec![private.clone(), invited.clone(), organized],
        );
        let ids: Vec<&str> = kept.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            ["invited", "organized"],
            "the boss's private meeting stays out"
        );
        let selves = |e: &CalendarEvent| -> Vec<bool> {
            e.organizer
                .iter()
                .chain(&e.attendees)
                .map(|p| p.is_self)
                .collect()
        };
        assert_eq!(
            selves(&kept[0]),
            [false, false, true],
            "the user, not the boss, is You"
        );
        assert_eq!(
            kept[0].self_response,
            Response::Declined,
            "the user's own answer"
        );
        assert_eq!(selves(&kept[1]), [true, false]);
        assert_eq!(kept[1].self_response, Response::Accepted);

        let own_calendars = [
            CalendarInfo {
                primary: true,
                ..shared.clone()
            },
            CalendarInfo {
                access_role: Some("owner".into()),
                ..shared.clone()
            },
            CalendarInfo {
                owner_email: Some("Me@Example.com".into()),
                ..shared.clone()
            },
        ];
        for own in own_calendars {
            assert_eq!(
                keep_for_account(&own, &selfs, vec![private.clone(), invited.clone()]),
                vec![private.clone(), invited.clone()],
                "the user's own calendar keeps every event as it was: {own:?}"
            );
        }
        assert!(
            keep_for_account(&shared, &[], vec![invited]).is_empty(),
            "without the account's address a shared calendar adds nothing"
        );
    }

    #[test]
    fn a_google_rate_limit_is_not_a_reason_to_sign_in_again() {
        let google = |reason: &str| {
            format!(
                r#"{{"error":{{"code":403,"message":"Rate Limit Exceeded","errors":[{{"domain":"usageLimits","reason":"{reason}"}}],"status":"PERMISSION_DENIED"}}}}"#
            )
        };
        for reason in [
            "rateLimitExceeded",
            "userRateLimitExceeded",
            "quotaExceeded",
        ] {
            assert_eq!(
                refusal(403, &google(reason)),
                FetchError::RateLimited,
                "{reason}"
            );
        }
        assert_eq!(refusal(429, ""), FetchError::RateLimited);
        assert_eq!(
            refusal(
                403,
                r#"{"error":{"code":403,"errors":[{"domain":"global","reason":"insufficientPermissions"}],"status":"PERMISSION_DENIED","details":[{"reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}}"#
            ),
            FetchError::SignInAgain,
            "a token without calendar access needs a new sign-in"
        );
        for body in [
            r#"{"error":{"code":403,"errors":[{"domain":"global","reason":"forbidden"}]}}"#,
            r#"{"error":{"code":"ErrorAccessDenied","message":"Access is denied."}}"#,
            "<html>Forbidden</html>",
        ] {
            assert!(
                matches!(refusal(403, body), FetchError::Forbidden(_)),
                "{body}"
            );
        }
    }

    #[test]
    fn one_calendar_that_fails_leaves_the_others_syncing() {
        let event = |id: &str, calendar: &str| CalendarEvent {
            id: id.into(),
            calendar_id: calendar.into(),
            ..CalendarEvent::default()
        };
        let mut gathered = Gathered::default();
        gathered
            .add("work", Ok(vec![event("standup", "work")]))
            .unwrap();
        gathered
            .add(
                "boss",
                Err(FetchError::Forbidden(
                    "the calendar service answered 403".into(),
                )),
            )
            .unwrap();
        gathered
            .add(
                "team",
                Err(FetchError::Server(
                    "the calendar service answered 500".into(),
                )),
            )
            .unwrap();
        let (events, unread) = gathered.finish().unwrap();
        assert_eq!(events, vec![event("standup", "work")]);
        assert_eq!(unread, ["boss", "team"]);

        let mut all_failed = Gathered::default();
        all_failed
            .add("boss", Err(FetchError::Forbidden("403".into())))
            .unwrap();
        assert_eq!(
            all_failed.finish().unwrap_err(),
            FetchError::Forbidden("403".into()),
            "nothing read is an error, so the last good events stay"
        );

        for ends in [
            FetchError::SignInAgain,
            FetchError::Offline,
            FetchError::RateLimited,
        ] {
            let mut gathered = Gathered::default();
            gathered.add("work", Ok(vec![])).unwrap();
            assert_eq!(gathered.add("team", Err(ends.clone())), Err(ends));
        }
    }

    fn listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    fn get(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        response
    }

    fn serve(
        state: &'static str,
    ) -> (
        u16,
        Cancel,
        std::thread::JoinHandle<Result<String, ConnectError>>,
    ) {
        let (listener, port) = listener();
        let cancel = Cancel::default();
        let handle = std::thread::spawn({
            let cancel = cancel.clone();
            move || wait_for_code(&listener, state, &cancel)
        });
        (port, cancel, handle)
    }

    fn refreshed(access: &str, rotated: Option<&str>) -> oauth::Tokens {
        oauth::Tokens {
            access_token: access.to_string(),
            refresh_token: rotated.map(str::to_string),
            expires_in: Some(3600),
            id_token_email: None,
            scope: None,
        }
    }

    fn cached(id: &str) -> bool {
        access_tokens()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id)
    }

    #[test]
    fn reconnecting_evicts_old_access_and_rejects_an_in_flight_token_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let id = "reconnected-mid-refresh";
        store_refresh_token(dir.path(), id, "old").unwrap();
        assert!(keep_refreshed(
            dir.path(),
            id,
            "old",
            &refreshed("old-access", None)
        ));
        store_refresh_token(dir.path(), id, "new").unwrap();
        assert!(!cached(id));
        assert!(!keep_refreshed(
            dir.path(),
            id,
            "old",
            &refreshed("stale", Some("rotated"))
        ));
        assert!(!cached(id));
        assert_eq!(refresh_token(dir.path(), id).as_deref(), Some("new"));
    }

    #[test]
    fn a_refresh_that_finishes_after_the_account_is_removed_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let id = "removed-mid-refresh";
        store_refresh_token(dir.path(), id, "old-refresh").unwrap();
        forget(dir.path(), id);
        assert!(!keep_refreshed(
            dir.path(),
            id,
            "old-refresh",
            &refreshed("access", Some("new-refresh"))
        ));
        assert!(
            refresh_token(dir.path(), id).is_none(),
            "no token written back"
        );
        assert!(!cached(id), "no access token kept");
    }

    #[test]
    fn a_cached_token_expires_by_the_wall_clock() {
        let dir = tempfile::tempdir().unwrap();
        let id = "closed-overnight";
        store_refresh_token(dir.path(), id, "refresh").unwrap();
        assert!(keep_refreshed(
            dir.path(),
            id,
            "refresh",
            &refreshed("access", None)
        ));
        assert_eq!(cached_access_token(id).as_deref(), Some("access"));

        let cache = |until: Instant, until_wall: SystemTime| {
            access_tokens()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    id.to_string(),
                    CachedToken {
                        token: "access".to_string(),
                        until,
                        until_wall,
                    },
                );
        };
        let hour = Duration::from_secs(3600);
        cache(Instant::now() + hour, SystemTime::now() - hour);
        assert_eq!(
            cached_access_token(id),
            None,
            "a token past its expiry is refreshed, however long the computer was asleep"
        );
        cache(Instant::now(), SystemTime::now() + hour);
        assert_eq!(
            cached_access_token(id),
            None,
            "setting the clock back does not extend a token"
        );

        let endless = oauth::Tokens {
            expires_in: Some(u64::MAX),
            ..refreshed("endless", None)
        };
        assert!(keep_refreshed(dir.path(), id, "refresh", &endless));
        assert_eq!(cached_access_token(id), None);
        forget(dir.path(), id);
    }

    #[test]
    fn a_refresh_for_a_connected_account_keeps_the_rotated_token() {
        let dir = tempfile::tempdir().unwrap();
        let id = "still-connected";
        store_refresh_token(dir.path(), id, "old-refresh").unwrap();
        assert!(keep_refreshed(
            dir.path(),
            id,
            "old-refresh",
            &refreshed("access", Some("new-refresh"))
        ));
        assert_eq!(
            refresh_token(dir.path(), id).as_deref(),
            Some("new-refresh")
        );
        assert!(cached(id));
        forget(dir.path(), id);
        assert!(!cached(id));
    }

    #[test]
    fn the_redirect_with_the_right_state_yields_the_code() {
        let (port, _cancel, handle) = serve("expected-state");
        let response = get(port, "/?code=abc123&state=expected-state");
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("Return to Cap"));
        assert!(!response.contains("abc123"));
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("Content-Type: text/html; charset=utf-8"));
        assert!(head.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(body.contains("<svg class=\"mark\"") && body.contains("badge done"));
        assert_eq!(handle.join().unwrap(), Ok("abc123".to_string()));
    }

    #[test]
    fn stray_and_forged_requests_are_ignored_until_the_real_one() {
        let (port, _cancel, handle) = serve("expected-state");
        assert!(get(port, "/favicon.ico").starts_with("HTTP/1.1 404"));
        assert!(get(port, "/").starts_with("HTTP/1.1 404"));
        assert!(get(port, "/?code=evil&state=wrong").starts_with("HTTP/1.1 400"));
        assert!(get(port, "/?code=evil").starts_with("HTTP/1.1 400"));
        assert!(get(port, "/other?code=evil&state=expected-state").starts_with("HTTP/1.1 404"));
        let mut post = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(
            post,
            "POST /?code=evil&state=expected-state HTTP/1.1\r\n\r\n"
        )
        .unwrap();
        drop(post);
        assert!(get(port, "/?code=real&state=expected-state").starts_with("HTTP/1.1 200"));
        assert_eq!(handle.join().unwrap(), Ok("real".to_string()));
    }

    #[test]
    fn a_denied_consent_ends_the_wait() {
        let (port, _cancel, handle) = serve("expected-state");
        let response = get(port, "/?error=access_denied&state=expected-state");
        assert!(response.contains("Nothing was connected"));
        assert_eq!(handle.join().unwrap(), Err(ConnectError::Denied));
    }

    #[test]
    fn cancelling_ends_the_wait() {
        let (_port, cancel, handle) = serve("expected-state");
        cancel.cancel();
        assert_eq!(handle.join().unwrap(), Err(ConnectError::Cancelled));
    }

    #[test]
    fn an_oversized_request_line_is_dropped() {
        let (port, _cancel, handle) = serve("expected-state");
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let _ = stream.write_all(&vec![b'a'; REQUEST_LIMIT + 4096]);
        drop(stream);
        assert!(get(port, "/?code=ok&state=expected-state").starts_with("HTTP/1.1 200"));
        assert_eq!(handle.join().unwrap(), Ok("ok".to_string()));
    }

    #[test]
    fn a_client_that_trickles_bytes_cannot_hold_the_redirect_back() {
        let (port, _cancel, handle) = serve("expected-state");
        let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        // One byte every 300 ms and never a full line, for at most 8 s: each
        // read finishes well inside any per-read timeout.
        let trickle = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(8);
            while Instant::now() < until && slow.write_all(b"G").is_ok() {
                if stopped.recv_timeout(Duration::from_millis(300)).is_ok() {
                    return;
                }
            }
        });
        let started = Instant::now();
        let response = get(port, "/?code=real&state=expected-state");
        let waited = started.elapsed();
        let _ = stop.send(());
        trickle.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert_eq!(handle.join().unwrap(), Ok("real".to_string()));
        assert!(
            waited < REQUEST_DEADLINE + Duration::from_secs(2),
            "the real redirect waited {waited:?}"
        );
    }

    /// The refresh tokens are owner-only from the first byte: the temp file
    /// is created 0600 (not chmodded after the rename), and the folder that
    /// holds it is 0700 even when an older build made it 0755.
    #[cfg(unix)]
    #[test]
    fn the_token_file_is_never_readable_by_others_while_it_is_written() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("meetings");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let (seen, watch) = persist::private_watch();
        persist::watch_temp_files(Some(watch));
        let stored = store_refresh_token(&dir, "account-1", "refresh-a");
        persist::watch_temp_files(None);
        stored.unwrap();
        assert_eq!(
            *seen.borrow(),
            vec![(0o600, 0)],
            "temp file mode and size when created"
        );
        assert_eq!(persist::mode(&accounts_path(&dir)), 0o600);
        assert_eq!(persist::mode(&dir), 0o700);
        assert_eq!(
            refresh_token(&dir, "account-1").as_deref(),
            Some("refresh-a")
        );
    }

    #[test]
    fn tokens_are_stored_privately_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        store_refresh_token(dir.path(), "account-1", "refresh-a").unwrap();
        store_refresh_token(dir.path(), "account-2", "refresh-b").unwrap();
        assert_eq!(
            refresh_token(dir.path(), "account-1").as_deref(),
            Some("refresh-a")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(accounts_path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        forget(dir.path(), "account-1");
        assert_eq!(refresh_token(dir.path(), "account-1"), None);
        assert_eq!(
            refresh_token(dir.path(), "account-2").as_deref(),
            Some("refresh-b")
        );
    }

    #[test]
    fn a_blank_client_id_is_no_client_id() {
        assert_eq!(chosen(None, None), None);
        assert_eq!(chosen(None, Some("  ")), None);
        assert_eq!(chosen(None, Some(" built ")).as_deref(), Some("built"));
        assert_eq!(
            chosen(Some("run".into()), Some("built")).as_deref(),
            Some("run")
        );
        assert_eq!(chosen(Some(String::new()), Some("built")), None);
    }

    #[test]
    fn an_unconfigured_provider_cannot_start() {
        for provider in [Provider::Google, Provider::Microsoft] {
            if !configured(provider) {
                assert!(matches!(
                    Pending::new(provider),
                    Err(ConnectError::NotConfigured)
                ));
            }
        }
    }
}
