//! Resolves the credentials `cap upload` needs without making an agent hunt for an API key.
//!
//! Priority: explicit `CAP_API_KEY`/`CAP_SERVER_URL` env vars (for CI/headless), then the login the
//! desktop app already stored. The CLI is the same product as Cap Desktop, so if the user is signed
//! in there, `cap upload` just works — no key to copy, no env var to set. The desktop persists its
//! auth as a plain JSON store file, so we read it directly.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(unix)]
use crate::atomic;
use crate::{OutputFormat, write_json};

pub const DEFAULT_SERVER: &str = "https://cap.so";
const AGENT_KEYRING_SERVICE: &str = "so.cap.cli";
const AGENT_KEYRING_USER: &str = "agent-api";
const AGENT_GRANTS_KEYRING_USER: &str = "agent-access-grants";
// Prod first, then the dev bundle, so a released install wins on a machine that has both.
const DESKTOP_BUNDLE_IDS: [&str; 2] = ["so.cap.desktop", "so.cap.desktop.dev"];

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CredentialSource {
    /// CAP_API_KEY env var.
    Env,
    /// The login stored by Cap Desktop.
    Desktop,
}

pub struct Credentials {
    pub api_key: String,
    pub server: String,
    pub source: CredentialSource,
    pub user_id: Option<String>,
}

pub fn require_stored_auth() -> Result<(), &'static str> {
    if cap_cli_install::app_data_override().is_some() {
        return Err(
            "Stored credentials are disabled while CAP_GPUI_APP_DATA_DIR is set. Use CAP_AGENT_TOKEN or CAP_API_KEY.",
        );
    }
    if std::env::var_os("CAP_DISABLE_STORED_AUTH").is_some_and(|value| value == "1") {
        return Err("Stored credentials are disabled by CAP_DISABLE_STORED_AUTH=1");
    }
    Ok(())
}

fn load_desktop_store() -> Option<Value> {
    if require_stored_auth().is_err() {
        return None;
    }
    let data_dir = dirs::data_dir()?;
    DESKTOP_BUNDLE_IDS.into_iter().find_map(|id| {
        let bytes = std::fs::read(data_dir.join(id).join("store")).ok()?;
        let store: Value = serde_json::from_slice(&bytes).ok()?;
        // Only accept a store that actually carries an auth secret.
        store
            .get("auth")
            .and_then(|auth| auth.get("secret"))
            .is_some()
            .then_some(store)
    })
}

fn store_api_key(store: &Value) -> Option<String> {
    let secret = store.get("auth")?.get("secret")?;
    // ApiKey { api_key } or Session { token } — both are sent as `Authorization: Bearer <value>`.
    secret
        .get("api_key")
        .or_else(|| secret.get("token"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn store_server(store: &Value) -> Option<String> {
    store
        .get("general_settings")?
        .get("serverUrl")?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn normalize_server(server: String) -> String {
    server.trim_end_matches('/').to_string()
}

fn validate_agent_server(server: String) -> Result<String, String> {
    let server = normalize_server(server);
    let url = url::Url::parse(&server).map_err(|_| "The Cap server URL is invalid".to_string())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "The Cap server URL cannot include credentials, a query, or a fragment".to_string(),
        );
    }
    let hostname = url
        .host_str()
        .ok_or_else(|| "The Cap server URL must include a host".to_string())?;
    let is_loopback = matches!(hostname, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    if url.scheme() != "https" && !(url.scheme() == "http" && is_loopback) {
        return Err(
            "Cap CLI agent credentials require HTTPS. HTTP is allowed only for loopback development servers."
                .to_string(),
        );
    }
    Ok(server)
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Tokens minted for the CLI (from `cap auth login` or the dashboard's CLI API keys section) carry
/// this prefix. A `cap_cli_` value in `CAP_API_KEY` is an agent token the user pasted from the
/// dashboard, not a legacy desktop key, so it must take the agent path.
const AGENT_TOKEN_PREFIX: &str = "cap_cli_";

pub fn is_agent_api_key(value: &str) -> bool {
    value.starts_with(AGENT_TOKEN_PREFIX)
}

fn agent_env_token() -> Option<String> {
    env_var("CAP_AGENT_TOKEN").or_else(|| env_var("CAP_API_KEY").filter(|v| is_agent_api_key(v)))
}

fn legacy_env_key() -> Option<String> {
    env_var("CAP_API_KEY").filter(|v| !is_agent_api_key(v))
}

fn server_override() -> Option<String> {
    env_var("CAP_SERVER_URL").map(normalize_server)
}

fn same_server(left: &str, right: &str) -> bool {
    match (url::Url::parse(left), url::Url::parse(right)) {
        (Ok(left), Ok(right)) => {
            left.origin() == right.origin()
                && left.path().trim_end_matches('/') == right.path().trim_end_matches('/')
        }
        _ => normalize_server(left.to_string()) == normalize_server(right.to_string()),
    }
}

fn ensure_server_override_matches(
    server_override: Option<&str>,
    credential_server: &str,
    credential: &str,
) -> Result<(), String> {
    match server_override {
        Some(requested) if !same_server(requested, credential_server) => Err(format!(
            "CAP_SERVER_URL is {requested}, but the {credential} belongs to {credential_server}. \
             Cap will not send requests to a different server than CAP_SERVER_URL. Set \
             CAP_AGENT_TOKEN or CAP_API_KEY to a credential for {requested}, run `cap auth login` \
             with CAP_SERVER_URL set, or unset CAP_SERVER_URL."
        )),
        _ => Ok(()),
    }
}

/// The environment variable currently supplying the agent token, for messages that tell the user
/// what to unset.
pub fn agent_env_var_name() -> Option<&'static str> {
    if env_var("CAP_AGENT_TOKEN").is_some() {
        Some("CAP_AGENT_TOKEN")
    } else if env_var("CAP_API_KEY").is_some_and(|v| is_agent_api_key(&v)) {
        Some("CAP_API_KEY")
    } else {
        None
    }
}

pub fn server_url() -> String {
    normalize_server(
        env_var("CAP_SERVER_URL")
            .or_else(|| load_desktop_store().as_ref().and_then(store_server))
            .unwrap_or_else(|| DEFAULT_SERVER.to_string()),
    )
}

pub fn agent_server_url() -> Result<String, String> {
    validate_agent_server(server_url())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAgentCredential {
    pub access_token: String,
    pub expires_at: String,
    pub scopes: Vec<String>,
    pub server: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAgentAccessGrant {
    access_grant: String,
    expires_at: String,
}

#[derive(Default, Serialize, Deserialize)]
struct StoredAgentAccessGrants {
    grants: BTreeMap<String, StoredAgentAccessGrant>,
}

#[derive(Clone)]
pub struct AgentAccessGrant {
    pub value: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AgentCredentialSource {
    Env,
    Keyring,
    File,
    LegacyEnv,
    Desktop,
}

pub struct AgentCredentials {
    pub access_token: String,
    pub server: String,
    pub source: AgentCredentialSource,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum AgentCredentialStorage {
    Keyring,
    PermissionRestrictedFile,
}

const fn file_fallback_supported() -> bool {
    cfg!(unix)
}

fn agent_credential_path() -> Result<std::path::PathBuf, String> {
    dirs::config_dir()
        .map(|path| path.join("cap").join("agent-credentials.json"))
        .ok_or_else(|| "Could not locate the user configuration directory".to_string())
}

fn agent_grants_path() -> Result<std::path::PathBuf, String> {
    dirs::config_dir()
        .map(|path| path.join("cap").join("agent-access-grants.json"))
        .ok_or_else(|| "Could not locate the user configuration directory".to_string())
}

// A stalled Secret Service (headless box, locked keyring, no provider) must
// not hang every CLI invocation: reads time out and existing fallbacks
// (permission-restricted file on unix, then the desktop store) take over. The
// detached worker may still complete against the store later; CLI processes
// are short-lived and exit without it. Writes and deletes stay unbounded:
// a timed-out write could land after a later store or a rollback delete.
const KEYRING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

fn with_keyring<T: Send + 'static>(
    operation: impl FnOnce() -> keyring::Result<T> + Send + 'static,
) -> Result<T, String> {
    with_keyring_timeout(operation, Some(KEYRING_TIMEOUT))
}

fn with_keyring_unbounded<T: Send + 'static>(
    operation: impl FnOnce() -> keyring::Result<T> + Send + 'static,
) -> Result<T, String> {
    with_keyring_timeout(operation, None)
}

fn with_keyring_timeout<T: Send + 'static>(
    operation: impl FnOnce() -> keyring::Result<T> + Send + 'static,
    timeout: Option<std::time::Duration>,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("cap-keyring".to_string())
        .spawn(move || {
            let _ = tx.send(operation().map_err(|error| error.to_string()));
        })
        .map_err(|error| error.to_string())?;
    let received = match timeout {
        Some(timeout) => rx.recv_timeout(timeout).map_err(|error| match error {
            std::sync::mpsc::RecvTimeoutError::Timeout => {
                "The OS credential store timed out".to_string()
            }
            std::sync::mpsc::RecvTimeoutError::Disconnected => {
                "The OS credential store panicked".to_string()
            }
        }),
        None => rx
            .recv()
            .map_err(|_| "The OS credential store panicked".to_string()),
    };
    received?
}

fn load_agent_keyring() -> Result<StoredAgentCredential, String> {
    let value = with_keyring(|| {
        keyring::Entry::new(AGENT_KEYRING_SERVICE, AGENT_KEYRING_USER)?.get_password()
    })?;
    serde_json::from_str(&value).map_err(|error| error.to_string())
}

#[cfg(unix)]
fn load_agent_file() -> Result<StoredAgentCredential, String> {
    let bytes = std::fs::read(agent_credential_path()?).map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn load_agent_file() -> Result<StoredAgentCredential, String> {
    Err("File credential fallback is unavailable on this platform".to_string())
}

#[cfg(unix)]
fn write_agent_file(credential: &StoredAgentCredential) -> Result<(), String> {
    let path = agent_credential_path()?;
    let parent = path
        .parent()
        .ok_or_else(|| "Agent credential path has no parent directory".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    let temporary = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec(credential).map_err(|error| error.to_string())?;
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| error.to_string())?;
    if let Err(error) = atomic::replace(&temporary, &path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_agent_file(_credential: &StoredAgentCredential) -> Result<(), String> {
    Err(
        "File credential fallback is unavailable on this platform. Use the OS credential store or CAP_AGENT_TOKEN."
            .to_string(),
    )
}

#[cfg(unix)]
fn write_restricted_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Credential path has no parent directory".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    let temporary = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| error.to_string())?;
    if let Err(error) = atomic::replace(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_restricted_file(_path: &std::path::Path, _bytes: &[u8]) -> Result<(), String> {
    Err(
        "File credential fallback is unavailable on this platform. Use the OS credential store or CAP_AGENT_TOKEN."
            .to_string(),
    )
}

fn load_agent_access_grants() -> StoredAgentAccessGrants {
    load_agent_access_grants_with(true)
}

fn load_agent_access_grants_with(bounded: bool) -> StoredAgentAccessGrants {
    if require_stored_auth().is_err() {
        return StoredAgentAccessGrants::default();
    }
    let read_keyring =
        || keyring::Entry::new(AGENT_KEYRING_SERVICE, AGENT_GRANTS_KEYRING_USER)?.get_password();
    let keyring = if bounded {
        with_keyring(read_keyring)
    } else {
        with_keyring_unbounded(read_keyring)
    }
    .ok()
    .and_then(|value| serde_json::from_str(&value).ok());
    if let Some(grants) = keyring {
        return grants;
    }
    #[cfg(unix)]
    {
        std::fs::read(agent_grants_path().unwrap_or_default())
            .ok()
            .and_then(|value| serde_json::from_slice(&value).ok())
            .unwrap_or_default()
    }
    #[cfg(not(unix))]
    {
        StoredAgentAccessGrants::default()
    }
}

pub fn agent_access_grant(video_id: &str) -> Option<AgentAccessGrant> {
    let grant = load_agent_access_grants().grants.remove(video_id)?;
    let expires_at = chrono::DateTime::parse_from_rfc3339(&grant.expires_at)
        .ok()?
        .with_timezone(&chrono::Utc);
    (expires_at > chrono::Utc::now()).then_some(AgentAccessGrant {
        value: grant.access_grant,
        expires_at,
    })
}

pub fn store_agent_access_grant(
    video_id: &str,
    access_grant: String,
    expires_at: String,
    allow_file_fallback: bool,
) -> Result<AgentCredentialStorage, String> {
    require_stored_auth()?;
    let mut grants = load_agent_access_grants_with(false);
    grants.grants.retain(|_, grant| {
        chrono::DateTime::parse_from_rfc3339(&grant.expires_at)
            .is_ok_and(|expires_at| expires_at > chrono::Utc::now())
    });
    grants.grants.insert(
        video_id.to_string(),
        StoredAgentAccessGrant {
            access_grant,
            expires_at,
        },
    );
    let serialized = serde_json::to_string(&grants).map_err(|error| error.to_string())?;
    let keyring_serialized = serialized.clone();
    let keyring_result = with_keyring_unbounded(move || {
        keyring::Entry::new(AGENT_KEYRING_SERVICE, AGENT_GRANTS_KEYRING_USER)?
            .set_password(&keyring_serialized)
    });
    if keyring_result.is_ok() {
        let _ = std::fs::remove_file(agent_grants_path()?);
        return Ok(AgentCredentialStorage::Keyring);
    }
    if !allow_file_fallback {
        return Err(
            "The OS credential store is unavailable. Re-run with --allow-file-credential to acknowledge storing the access grant in a permission-restricted file."
                .to_string(),
        );
    }
    if !file_fallback_supported() {
        return Err(
            "File credential fallback is unavailable on this platform. Use the OS credential store or CAP_AGENT_TOKEN."
                .to_string(),
        );
    }
    write_restricted_file(&agent_grants_path()?, serialized.as_bytes())?;
    Ok(AgentCredentialStorage::PermissionRestrictedFile)
}

pub fn store_agent(
    credential: &StoredAgentCredential,
    allow_file_fallback: bool,
) -> Result<AgentCredentialStorage, String> {
    require_stored_auth()?;
    validate_agent_server(credential.server.clone())?;
    let serialized = serde_json::to_string(credential).map_err(|error| error.to_string())?;
    let keyring_serialized = serialized.clone();
    let keyring_result = with_keyring_unbounded(move || {
        keyring::Entry::new(AGENT_KEYRING_SERVICE, AGENT_KEYRING_USER)?
            .set_password(&keyring_serialized)
    });
    if keyring_result.is_ok() {
        let _ = std::fs::remove_file(agent_credential_path()?);
        return Ok(AgentCredentialStorage::Keyring);
    }
    if !allow_file_fallback {
        return Err(
            "The OS credential store is unavailable. Re-run with --allow-file-credential to acknowledge storing the token in a permission-restricted file."
                .to_string(),
        );
    }
    if !file_fallback_supported() {
        return Err(
            "File credential fallback is unavailable on this platform. Use the OS credential store or CAP_AGENT_TOKEN."
                .to_string(),
        );
    }
    write_agent_file(credential)?;
    Ok(AgentCredentialStorage::PermissionRestrictedFile)
}

fn load_stored_agent() -> Option<(StoredAgentCredential, AgentCredentialSource)> {
    if require_stored_auth().is_err() {
        return None;
    }
    load_agent_keyring()
        .map(|stored| (stored, AgentCredentialSource::Keyring))
        .or_else(|_| load_agent_file().map(|stored| (stored, AgentCredentialSource::File)))
        .ok()
}

pub fn resolve_agent() -> Result<AgentCredentials, String> {
    resolve_agent_from(
        server_override(),
        agent_env_token(),
        legacy_env_key().is_some(),
        server_url,
        load_stored_agent,
        resolve,
    )
}

/// Explicit environment credentials always win, and a stored credential is never sent anywhere
/// other than CAP_SERVER_URL when it is set: a stored login for another server is refused instead.
fn resolve_agent_from(
    server_override: Option<String>,
    agent_env: Option<String>,
    has_legacy_env: bool,
    default_server: impl FnOnce() -> String,
    load_stored: impl FnOnce() -> Option<(StoredAgentCredential, AgentCredentialSource)>,
    load_legacy: impl FnOnce() -> Result<Credentials, String>,
) -> Result<AgentCredentials, String> {
    if let Some(access_token) = agent_env {
        return Ok(AgentCredentials {
            access_token,
            server: validate_agent_server(server_override.unwrap_or_else(default_server))?,
            source: AgentCredentialSource::Env,
        });
    }
    if !has_legacy_env && let Some((stored, source)) = load_stored() {
        let server = validate_agent_server(stored.server)?;
        let credential = match source {
            AgentCredentialSource::Keyring => "Cap CLI login in the OS credential store",
            _ => "Cap CLI login in the permission-restricted credential file",
        };
        ensure_server_override_matches(server_override.as_deref(), &server, credential)?;
        return Ok(AgentCredentials {
            access_token: stored.access_token,
            server,
            source,
        });
    }
    let legacy = load_legacy()?;
    let source = match legacy.source {
        CredentialSource::Env => AgentCredentialSource::LegacyEnv,
        CredentialSource::Desktop => AgentCredentialSource::Desktop,
    };
    Ok(AgentCredentials {
        access_token: legacy.api_key,
        server: legacy.server,
        source,
    })
}

pub fn delete_agent() -> Result<(), String> {
    require_stored_auth()?;
    for user in [AGENT_KEYRING_USER, AGENT_GRANTS_KEYRING_USER] {
        let _ = with_keyring_unbounded(move || {
            keyring::Entry::new(AGENT_KEYRING_SERVICE, user)?.delete_credential()
        });
    }
    for path in [agent_credential_path()?, agent_grants_path()?] {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// Resolve the upload credential and target server. Returns a clear, actionable error when neither an
/// env var nor a desktop login is available.
pub fn resolve() -> Result<Credentials, String> {
    let api_key = env_var("CAP_API_KEY");
    if api_key.is_none() && cap_cli_install::app_data_override().is_some() {
        return Err(
            "Not signed in. Set CAP_AGENT_TOKEN or CAP_API_KEY for this isolated profile.".into(),
        );
    }
    resolve_from(server_override(), api_key, load_desktop_store().as_ref())
}

fn resolve_from(
    server_override: Option<String>,
    env_api_key: Option<String>,
    store: Option<&Value>,
) -> Result<Credentials, String> {
    let desktop_server = normalize_server(
        store
            .and_then(store_server)
            .unwrap_or_else(|| DEFAULT_SERVER.to_string()),
    );

    if let Some(api_key) = env_api_key {
        return Ok(Credentials {
            api_key,
            server: server_override.unwrap_or(desktop_server),
            source: CredentialSource::Env,
            user_id: None,
        });
    }

    if let Some(store) = store
        && let Some(api_key) = store_api_key(store)
    {
        ensure_server_override_matches(
            server_override.as_deref(),
            &desktop_server,
            "Cap Desktop login",
        )?;
        let user_id = store
            .get("auth")
            .and_then(|auth| auth.get("user_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        return Ok(Credentials {
            api_key,
            server: server_override.unwrap_or(desktop_server),
            source: CredentialSource::Desktop,
            user_id,
        });
    }

    Err(
        "Not signed in. Run `cap auth login` (needs a browser), sign in to Cap Desktop (the CLI \
         reuses its login), or create a CLI API key in the Cap dashboard under Settings -> Account \
         and set it as CAP_API_KEY."
            .to_string(),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthStatus {
    authenticated: bool,
    credential_present: bool,
    server_verified: bool,
    verification_status: AuthVerificationStatus,
    source: AuthStatusSource,
    server: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scopes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum AuthVerificationStatus {
    Verified,
    Rejected,
    Unavailable,
    LocalOnly,
    Missing,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum AuthStatusSource {
    Env,
    Keyring,
    File,
    Desktop,
    None,
}

enum StatusCredentials {
    Agent(AgentCredentials),
    Legacy(Credentials),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentServerStatus {
    authenticated: bool,
    expires_at: Option<String>,
    scopes: Vec<String>,
}

struct AgentVerification {
    authenticated: bool,
    server_verified: bool,
    status: AuthVerificationStatus,
    expires_at: Option<String>,
    scopes: Option<Vec<String>>,
    hint: Option<String>,
}

async fn verify_agent_status(credentials: &AgentCredentials) -> AgentVerification {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            return AgentVerification {
                authenticated: false,
                server_verified: false,
                status: AuthVerificationStatus::Unavailable,
                expires_at: None,
                scopes: None,
                hint: Some("Could not initialize secure authentication verification".to_string()),
            };
        }
    };
    let response = match client
        .get(format!("{}/api/v1/auth/status", credentials.server))
        .bearer_auth(&credentials.access_token)
        .send()
        .await
    {
        Ok(response) => response,
        Err(_) => {
            return AgentVerification {
                authenticated: false,
                server_verified: false,
                status: AuthVerificationStatus::Unavailable,
                expires_at: None,
                scopes: None,
                hint: Some(
                    "The credential is present, but the Cap server could not be reached"
                        .to_string(),
                ),
            };
        }
    };
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return AgentVerification {
            authenticated: false,
            server_verified: true,
            status: AuthVerificationStatus::Rejected,
            expires_at: None,
            scopes: None,
            hint: Some(
                "The Cap server rejected this credential. Run `cap auth login` again".to_string(),
            ),
        };
    }
    if !response.status().is_success() {
        return AgentVerification {
            authenticated: false,
            server_verified: false,
            status: AuthVerificationStatus::Unavailable,
            expires_at: None,
            scopes: None,
            hint: Some(format!(
                "The credential is present, but Cap could not verify it (HTTP {})",
                response.status()
            )),
        };
    }
    let status = match response.json::<AgentServerStatus>().await {
        Ok(status) => status,
        Err(_) => {
            return AgentVerification {
                authenticated: false,
                server_verified: false,
                status: AuthVerificationStatus::Unavailable,
                expires_at: None,
                scopes: None,
                hint: Some("Cap returned an invalid authentication status".to_string()),
            };
        }
    };
    AgentVerification {
        authenticated: status.authenticated,
        server_verified: true,
        status: if status.authenticated {
            AuthVerificationStatus::Verified
        } else {
            AuthVerificationStatus::Rejected
        },
        expires_at: status.expires_at,
        scopes: Some(status.scopes),
        hint: (!status.authenticated).then(|| {
            "The Cap server rejected this credential. Run `cap auth login` again".to_string()
        }),
    }
}

fn resolve_status() -> Result<StatusCredentials, String> {
    let agent = resolve_agent()?;
    match agent.source {
        AgentCredentialSource::Env
        | AgentCredentialSource::Keyring
        | AgentCredentialSource::File => Ok(StatusCredentials::Agent(agent)),
        AgentCredentialSource::LegacyEnv | AgentCredentialSource::Desktop => {
            resolve().map(StatusCredentials::Legacy)
        }
    }
}

/// `cap auth status` — report whether a credential is available and where it came from, without ever
/// printing the secret. Lets an agent check before attempting an upload.
pub async fn status(format: OutputFormat) -> Result<(), String> {
    let status = match resolve_status() {
        Ok(StatusCredentials::Agent(creds)) => {
            let verification = verify_agent_status(&creds).await;
            AuthStatus {
                authenticated: verification.authenticated,
                credential_present: true,
                server_verified: verification.server_verified,
                verification_status: verification.status,
                source: match creds.source {
                    AgentCredentialSource::Env => AuthStatusSource::Env,
                    AgentCredentialSource::Keyring => AuthStatusSource::Keyring,
                    AgentCredentialSource::File => AuthStatusSource::File,
                    AgentCredentialSource::LegacyEnv => AuthStatusSource::Env,
                    AgentCredentialSource::Desktop => AuthStatusSource::Desktop,
                },
                server: creds.server,
                user_id: None,
                expires_at: verification.expires_at,
                scopes: verification.scopes,
                hint: verification.hint,
            }
        }
        Ok(StatusCredentials::Legacy(creds)) => AuthStatus {
            authenticated: true,
            credential_present: true,
            server_verified: false,
            verification_status: AuthVerificationStatus::LocalOnly,
            source: match creds.source {
                CredentialSource::Env => AuthStatusSource::Env,
                CredentialSource::Desktop => AuthStatusSource::Desktop,
            },
            server: creds.server,
            user_id: creds.user_id,
            expires_at: None,
            scopes: None,
            hint: None,
        },
        Err(hint) => {
            let server = normalize_server(
                env_var("CAP_SERVER_URL")
                    .or_else(|| load_desktop_store().as_ref().and_then(store_server))
                    .unwrap_or_else(|| DEFAULT_SERVER.to_string()),
            );
            AuthStatus {
                authenticated: false,
                credential_present: false,
                server_verified: false,
                verification_status: AuthVerificationStatus::Missing,
                source: AuthStatusSource::None,
                server,
                user_id: None,
                expires_at: None,
                scopes: None,
                hint: Some(hint),
            }
        }
    };

    match format {
        OutputFormat::Json => write_json(&status),
        OutputFormat::Text => {
            if status.authenticated {
                let source = match status.source {
                    AuthStatusSource::Env => "environment credential",
                    AuthStatusSource::Keyring => "OS credential store",
                    AuthStatusSource::File => "permission-restricted file",
                    AuthStatusSource::Desktop => "Cap Desktop login",
                    AuthStatusSource::None => "none",
                };
                println!("authenticated: yes (via {source})");
                println!("server: {}", status.server);
            } else if status.credential_present {
                println!("credential: present");
                if status.server_verified {
                    println!("authenticated: no (server rejected credential)");
                } else {
                    println!("authenticated: unknown (server verification unavailable)");
                }
                println!("server: {}", status.server);
                if let Some(hint) = &status.hint {
                    println!("{hint}");
                }
            } else {
                println!("authenticated: no");
                println!("server: {}", status.server);
                if let Some(hint) = &status.hint {
                    println!("{hint}");
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keyring_operations_run_outside_the_async_runtime() {
        assert_eq!(
            with_keyring(|| {
                assert!(tokio::runtime::Handle::try_current().is_err());
                Ok(42)
            }),
            Ok(42)
        );
    }

    #[test]
    fn keyring_operations_preserve_backend_errors() {
        assert_eq!(
            with_keyring(|| Err::<(), _>(keyring::Error::NoEntry)),
            Err(keyring::Error::NoEntry.to_string())
        );
    }

    #[test]
    fn keyring_operations_time_out_instead_of_blocking_forever() {
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let result = with_keyring(move || {
            let _ = gate_rx.recv_timeout(std::time::Duration::from_secs(10));
            Ok(42)
        });
        assert_eq!(result, Err("The OS credential store timed out".to_string()));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        drop(gate_tx);
    }

    #[test]
    fn agent_servers_require_https_except_for_loopback_development() {
        assert_eq!(
            validate_agent_server("https://cap.so/".to_string()).unwrap(),
            "https://cap.so"
        );
        assert!(validate_agent_server("http://127.0.0.1:3000".to_string()).is_ok());
        assert!(validate_agent_server("http://[::1]:3000".to_string()).is_ok());
        assert!(validate_agent_server("http://localhost:3000".to_string()).is_ok());
        for server in [
            "http://cap.so",
            "ftp://cap.so",
            "https://user:secret@cap.so",
            "https://cap.so?token=secret",
            "https://cap.so#secret",
        ] {
            assert!(validate_agent_server(server.to_string()).is_err());
        }
    }

    #[test]
    fn file_fallback_is_only_available_where_permissions_are_enforced() {
        assert_eq!(file_fallback_supported(), cfg!(unix));
    }

    const STORED_SERVER: &str = "https://stored.example";
    const OVERRIDE_SERVER: &str = "https://override.example";

    fn stored(
        source: AgentCredentialSource,
    ) -> Option<(StoredAgentCredential, AgentCredentialSource)> {
        Some((
            StoredAgentCredential {
                access_token: "cap_cli_stored".to_string(),
                expires_at: "2099-01-01T00:00:00.000Z".to_string(),
                scopes: vec!["caps:read".to_string()],
                server: STORED_SERVER.to_string(),
            },
            source,
        ))
    }

    fn not_loaded<T>() -> T {
        panic!("an explicit environment credential must not read stored credentials")
    }

    fn resolve_case(
        server_override: Option<&str>,
        agent_env: Option<&str>,
        legacy_env: Option<&str>,
        stored_source: Option<AgentCredentialSource>,
        store: Option<&Value>,
    ) -> Result<AgentCredentials, String> {
        let server_override = server_override.map(|server| normalize_server(server.to_string()));
        let legacy_override = server_override.clone();
        resolve_agent_from(
            server_override,
            agent_env.map(str::to_string),
            legacy_env.is_some(),
            || "https://desktop.example".to_string(),
            || match (agent_env, legacy_env) {
                (None, None) => stored_source.and_then(stored),
                _ => not_loaded(),
            },
            || resolve_from(legacy_override, legacy_env.map(str::to_string), store),
        )
    }

    fn desktop_store(server: Option<&str>) -> Value {
        let mut store = serde_json::json!({
            "auth": { "secret": { "api_key": "desktop-key" }, "user_id": "user-1" }
        });
        if let Some(server) = server {
            store["general_settings"] = serde_json::json!({ "serverUrl": server });
        }
        store
    }

    #[test]
    fn without_environment_the_stored_login_keeps_its_own_server() {
        for source in [AgentCredentialSource::Keyring, AgentCredentialSource::File] {
            let resolved = resolve_case(None, None, None, Some(source), None).unwrap();
            assert!(resolved.source == source);
            assert_eq!(resolved.server, STORED_SERVER);
            assert_eq!(resolved.access_token, "cap_cli_stored");
        }
    }

    #[test]
    fn without_environment_or_stored_login_the_desktop_login_is_used() {
        let store = desktop_store(Some("https://desktop.example/"));
        let resolved = resolve_case(None, None, None, None, Some(&store)).unwrap();
        assert!(resolved.source == AgentCredentialSource::Desktop);
        assert_eq!(resolved.server, "https://desktop.example");
        assert_eq!(resolved.access_token, "desktop-key");
        let store = desktop_store(None);
        let resolved = resolve_case(None, None, None, None, Some(&store)).unwrap();
        assert_eq!(resolved.server, DEFAULT_SERVER);
    }

    #[test]
    fn agent_environment_credential_beats_a_stored_login() {
        let resolved = resolve_case(
            Some(OVERRIDE_SERVER),
            Some("cap_cli_env"),
            None,
            Some(AgentCredentialSource::Keyring),
            None,
        )
        .unwrap();
        assert!(resolved.source == AgentCredentialSource::Env);
        assert_eq!(resolved.server, OVERRIDE_SERVER);
        assert_eq!(resolved.access_token, "cap_cli_env");
        let resolved = resolve_case(
            None,
            Some("cap_cli_env"),
            None,
            Some(AgentCredentialSource::Keyring),
            None,
        )
        .unwrap();
        assert_eq!(resolved.server, "https://desktop.example");
    }

    #[test]
    fn legacy_environment_key_beats_a_stored_login() {
        let store = desktop_store(Some(STORED_SERVER));
        let resolved = resolve_case(
            Some(OVERRIDE_SERVER),
            None,
            Some("legacy-key"),
            Some(AgentCredentialSource::Keyring),
            Some(&store),
        )
        .unwrap();
        assert!(resolved.source == AgentCredentialSource::LegacyEnv);
        assert_eq!(resolved.server, OVERRIDE_SERVER);
        assert_eq!(resolved.access_token, "legacy-key");
        let resolved = resolve_case(
            None,
            None,
            Some("legacy-key"),
            Some(AgentCredentialSource::File),
            Some(&store),
        )
        .unwrap();
        assert_eq!(resolved.server, STORED_SERVER);
    }

    #[test]
    fn server_override_refuses_a_stored_login_for_another_server() {
        for source in [AgentCredentialSource::Keyring, AgentCredentialSource::File] {
            let error = resolve_case(Some(OVERRIDE_SERVER), None, None, Some(source), None)
                .err()
                .unwrap();
            assert!(error.contains(OVERRIDE_SERVER), "{error}");
            assert!(error.contains(STORED_SERVER), "{error}");
        }
        let store = desktop_store(Some(STORED_SERVER));
        let error = resolve_case(Some(OVERRIDE_SERVER), None, None, None, Some(&store))
            .err()
            .unwrap();
        assert!(error.contains("Cap Desktop login"), "{error}");
        let store = desktop_store(None);
        let error = resolve_case(Some(OVERRIDE_SERVER), None, None, None, Some(&store))
            .err()
            .unwrap();
        assert!(error.contains(DEFAULT_SERVER), "{error}");
    }

    #[test]
    fn server_override_matching_the_stored_login_uses_it() {
        let resolved = resolve_case(
            Some("https://STORED.example/"),
            None,
            None,
            Some(AgentCredentialSource::Keyring),
            None,
        )
        .unwrap();
        assert!(resolved.source == AgentCredentialSource::Keyring);
        assert_eq!(resolved.server, STORED_SERVER);
        let store = desktop_store(Some(STORED_SERVER));
        let resolved = resolve_case(Some(STORED_SERVER), None, None, None, Some(&store)).unwrap();
        assert!(resolved.source == AgentCredentialSource::Desktop);
        assert_eq!(resolved.server, STORED_SERVER);
    }

    #[test]
    fn server_override_never_changes_a_stored_logins_server() {
        assert!(!same_server("https://cap.so", "https://preview.cap.so"));
        assert!(!same_server("https://cap.so", "https://cap.so/base"));
        assert!(!same_server(
            "http://localhost:3000",
            "http://localhost:3001"
        ));
        assert!(same_server("https://cap.so", "https://cap.so:443/"));
    }

    #[test]
    fn dashboard_minted_keys_are_recognized_as_agent_tokens() {
        assert!(is_agent_api_key(
            "cap_cli_0123456789abcdefghijklmnopqrstuvwxyzABCDEF-"
        ));
        assert!(!is_agent_api_key("00000000-0000-0000-0000-000000000000"));
        assert!(!is_agent_api_key(""));
    }
}
