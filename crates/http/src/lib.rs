//! The HTTP client Cap's desktop app and CLI use for every outbound request.
//!
//! Requests go out over rustls with the aws-lc-rs provider, so the TLS 1.3
//! key exchange offers X25519MLKEM768 first, and server certificates are
//! checked by the operating system's verifier (`rustls-platform-verifier`), so
//! roots installed in the OS store keep working.
//!
//! If a connection cannot be set up on that stack, the request is retried once
//! on the system TLS stack (native-tls) with the caller's own timeouts; when
//! that works, every later request in the process goes there too. Until one
//! connection on the default stack has worked, setting one up there gives up
//! after [`FIRST_CONNECT_BOUND`]. A body that cannot be replayed (a stream) is
//! not retried, but later requests move to the system stack; [`send_rebuilt`]
//! builds such a request again for that. Setting `CAP_TLS_LEGACY=1` selects
//! the system TLS stack from the start.

use std::{
    fmt,
    future::Future,
    net::SocketAddr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub use reqwest::{
    Body, Error, IntoUrl, Method, Response, Result, StatusCode, Url, header, multipart, redirect,
};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;

pub const LEGACY_TLS_ENV: &str = "CAP_TLS_LEGACY";

static FELL_BACK: AtomicBool = AtomicBool::new(false);
/// Set once a connect timeout has been retried on the system stack and that
/// failed too (an unreachable network), so later timeouts are not each tried
/// twice.
static TIMEOUT_RETRY_FAILED: AtomicBool = AtomicBool::new(false);
/// Set once a request over https on the default stack got a response.
static DEFAULT_STACK_WORKED: AtomicBool = AtomicBool::new(false);

/// How long the default stack may take to set up a connection until one has
/// worked in this process. A network that silently drops the post-quantum
/// ClientHello then moves to the system stack after this, not after the
/// caller's whole connect timeout.
pub const FIRST_CONNECT_BOUND: Duration = Duration::from_secs(5);

#[cfg(test)]
fn reset_fallback() {
    FELL_BACK.store(false, Ordering::Relaxed);
    TIMEOUT_RETRY_FAILED.store(false, Ordering::Relaxed);
    DEFAULT_STACK_WORKED.store(false, Ordering::Relaxed);
}

fn fall_back(host: &str, error: &reqwest::Error) {
    if !FELL_BACK.swap(true, Ordering::Relaxed) {
        // The causes only: the error's own text includes the URL, which can
        // carry signed query parameters.
        let cause = causes(error)
            .skip(1)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(": ");
        tracing::warn!(
            %host,
            timeout = error.is_timeout(),
            %cause,
            "connection setup failed on the default TLS stack, using the system TLS stack from now on"
        );
    }
}

/// The error and every error under it, including the one an `io::Error`
/// wraps (`io::Error::source` skips it).
fn causes<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(
        Some(error),
        |&cause: &&'a (dyn std::error::Error + 'static)| match cause
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref())
        {
            Some(inner) => Some(inner as &(dyn std::error::Error + 'static)),
            None => cause.source(),
        },
    )
}

pub fn legacy_tls_forced() -> bool {
    static FORCED: OnceLock<bool> = OnceLock::new();
    *FORCED.get_or_init(|| {
        let forced = std::env::var(LEGACY_TLS_ENV)
            .map(|value| env_flag_enabled(&value))
            .unwrap_or(false);
        if forced {
            tracing::info!("{LEGACY_TLS_ENV} is set: using the system TLS stack");
        }
        forced
    })
}

fn env_flag_enabled(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "false" | "no" | "off"
    )
}

pub fn fell_back_to_system_tls() -> bool {
    FELL_BACK.load(Ordering::Relaxed)
}

fn rustls_config() -> Option<rustls::ClientConfig> {
    static CONFIG: OnceLock<Option<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| match build_rustls_config() {
            Ok(config) => Some(config),
            Err(error) => {
                tracing::warn!(%error, "TLS setup failed, using the system TLS stack");
                None
            }
        })
        .clone()
}

fn build_rustls_config() -> std::result::Result<rustls::ClientConfig, rustls::Error> {
    use rustls_platform_verifier::BuilderVerifierExt as _;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    // No ALPN, as with native-tls today: every connection stays HTTP/1.1.
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth())
}

/// True when setting up a TLS connection to `url` failed in a way another TLS
/// stack could get past. An error for a different URL came from a redirect
/// after the request was sent, so it does not count.
fn is_tls_setup_failure(error: &reqwest::Error, url: &Url) -> bool {
    if !error.is_connect() || url.scheme() != "https" || error.url() != Some(url) {
        return false;
    }
    error.is_timeout()
        || causes(error).any(|cause| {
            cause.downcast_ref::<rustls::Error>().is_some()
                || cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
                    matches!(
                        io.kind(),
                        std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::UnexpectedEof
                            | std::io::ErrorKind::BrokenPipe
                    )
                })
        })
}

type Step = Arc<dyn Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync>;

/// Every setting is applied to both TLS stacks' clients.
#[derive(Default)]
#[must_use]
pub struct ClientBuilder {
    steps: Vec<Step>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
}

/// The longest the default stack waits to set up a connection when the
/// caller set no shorter limit. A network path that silently drops the
/// larger post-quantum ClientHello then ends in a connect timeout, which is
/// retried on the system stack, instead of using up the whole request.
const DEFAULT_STACK_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

impl ClientBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn step(
        mut self,
        step: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.steps.push(Arc::new(step));
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self.step(move |builder| builder.timeout(timeout))
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self.step(move |builder| builder.connect_timeout(timeout))
    }

    /// The caller's connect timeout, or else half the request timeout, at
    /// most [`DEFAULT_STACK_CONNECT_TIMEOUT`].
    fn default_stack_connect_timeout(&self) -> Duration {
        self.connect_timeout.unwrap_or_else(|| {
            self.timeout
                .map_or(DEFAULT_STACK_CONNECT_TIMEOUT, |timeout| {
                    (timeout / 2).min(DEFAULT_STACK_CONNECT_TIMEOUT)
                })
        })
    }

    pub fn read_timeout(self, timeout: Duration) -> Self {
        self.step(move |builder| builder.read_timeout(timeout))
    }

    pub fn pool_idle_timeout(self, timeout: impl Into<Option<Duration>>) -> Self {
        let timeout = timeout.into();
        self.step(move |builder| builder.pool_idle_timeout(timeout))
    }

    pub fn tcp_keepalive(self, interval: impl Into<Option<Duration>>) -> Self {
        let interval = interval.into();
        self.step(move |builder| builder.tcp_keepalive(interval))
    }

    pub fn user_agent(self, user_agent: &'static str) -> Self {
        self.step(move |builder| builder.user_agent(user_agent))
    }

    /// Takes a function rather than a policy because each TLS stack's client
    /// needs its own.
    pub fn redirect(self, policy: impl Fn() -> redirect::Policy + Send + Sync + 'static) -> Self {
        self.step(move |builder| builder.redirect(policy()))
    }

    pub fn no_proxy(self) -> Self {
        self.step(reqwest::ClientBuilder::no_proxy)
    }

    pub fn resolve(self, domain: &str, addr: SocketAddr) -> Self {
        let domain = domain.to_string();
        self.step(move |builder| builder.resolve(&domain, addr))
    }

    fn apply(steps: &[Step], mut builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        for step in steps {
            builder = step(builder);
        }
        builder
    }

    fn build_system(steps: &[Step]) -> reqwest::Result<reqwest::Client> {
        Self::apply(steps, reqwest::Client::builder().use_native_tls()).build()
    }

    pub fn build(self) -> reqwest::Result<Client> {
        let rustls = if legacy_tls_forced() {
            None
        } else {
            rustls_config()
        };
        let limit = self.default_stack_connect_timeout();
        let default_stack = |config: &rustls::ClientConfig, connect_timeout| {
            Self::apply(
                &self.steps,
                reqwest::Client::builder().use_preconfigured_tls(config.clone()),
            )
            .connect_timeout(connect_timeout)
            .build()
        };
        let (primary, first, primary_is_rustls) = match rustls {
            Some(config) => (
                default_stack(&config, limit)?,
                if limit > FIRST_CONNECT_BOUND {
                    Some(default_stack(&config, FIRST_CONNECT_BOUND)?)
                } else {
                    None
                },
                true,
            ),
            None => (Self::build_system(&self.steps)?, None, false),
        };
        Ok(Client {
            inner: Arc::new(Inner {
                primary,
                first,
                primary_is_rustls,
                steps: self.steps,
                system: OnceLock::new(),
            }),
        })
    }
}

struct Inner {
    primary: reqwest::Client,
    /// The default stack with its connect timeout cut to
    /// [`FIRST_CONNECT_BOUND`], used for https until a connection there has
    /// worked.
    first: Option<reqwest::Client>,
    primary_is_rustls: bool,
    steps: Vec<Step>,
    system: OnceLock<Option<reqwest::Client>>,
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("rustls", &self.inner.primary_is_rustls)
            .finish_non_exhaustive()
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// Panics if the client cannot be built, like `reqwest::Client::new`.
    pub fn new() -> Self {
        ClientBuilder::new()
            .build()
            .expect("Client::new() failed to build an HTTP client")
    }

    pub fn builder() -> ClientBuilder {
        ClientBuilder::new()
    }

    fn system(&self) -> Option<&reqwest::Client> {
        self.inner
            .system
            .get_or_init(|| match ClientBuilder::build_system(&self.inner.steps) {
                Ok(client) => Some(client),
                Err(error) => {
                    tracing::warn!(%error, "could not build a system TLS client");
                    None
                }
            })
            .as_ref()
    }

    fn active(&self) -> (&reqwest::Client, bool) {
        if self.inner.primary_is_rustls
            && fell_back_to_system_tls()
            && let Some(system) = self.system()
        {
            return (system, false);
        }
        (&self.inner.primary, self.inner.primary_is_rustls)
    }

    /// The default-stack client with the shorter connect timeout, for an
    /// https request sent before a connection there has worked.
    fn bounded_for(&self, url: &Url) -> Option<&reqwest::Client> {
        self.inner
            .first
            .as_ref()
            .filter(|_| url.scheme() == "https" && !DEFAULT_STACK_WORKED.load(Ordering::Relaxed))
    }

    pub fn request<U: IntoUrl>(&self, method: Method, url: U) -> RequestBuilder {
        let (client, via_rustls) = self.active();
        RequestBuilder {
            inner: client.request(method, url),
            client: self.clone(),
            via_rustls,
        }
    }

    pub fn get<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn post<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    pub fn put<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::PUT, url)
    }

    pub fn patch<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::PATCH, url)
    }

    pub fn delete<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }

    pub fn head<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::HEAD, url)
    }
}

#[must_use = "RequestBuilder does nothing until you 'send' it"]
pub struct RequestBuilder {
    inner: reqwest::RequestBuilder,
    client: Client,
    via_rustls: bool,
}

impl fmt::Debug for RequestBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl RequestBuilder {
    fn map(self, f: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Self {
        Self {
            inner: f(self.inner),
            ..self
        }
    }

    pub fn header<K, V>(self, key: K, value: V) -> Self
    where
        HeaderName: TryFrom<K>,
        <HeaderName as TryFrom<K>>::Error: Into<http::Error>,
        HeaderValue: TryFrom<V>,
        <HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
    {
        self.map(|inner| inner.header(key, value))
    }

    pub fn headers(self, headers: HeaderMap) -> Self {
        self.map(|inner| inner.headers(headers))
    }

    pub fn bearer_auth<T: fmt::Display>(self, token: T) -> Self {
        self.map(|inner| inner.bearer_auth(token))
    }

    pub fn basic_auth<U: fmt::Display, P: fmt::Display>(
        self,
        username: U,
        password: Option<P>,
    ) -> Self {
        self.map(|inner| inner.basic_auth(username, password))
    }

    pub fn body<T: Into<Body>>(self, body: T) -> Self {
        self.map(|inner| inner.body(body))
    }

    pub fn json<T: Serialize + ?Sized>(self, json: &T) -> Self {
        self.map(|inner| inner.json(json))
    }

    pub fn query<T: Serialize + ?Sized>(self, query: &T) -> Self {
        self.map(|inner| inner.query(query))
    }

    pub fn form<T: Serialize + ?Sized>(self, form: &T) -> Self {
        self.map(|inner| inner.form(form))
    }

    pub fn multipart(self, form: multipart::Form) -> Self {
        self.map(|inner| inner.multipart(form))
    }

    pub fn timeout(self, timeout: Duration) -> Self {
        self.map(|inner| inner.timeout(timeout))
    }

    pub fn build(self) -> reqwest::Result<reqwest::Request> {
        self.inner.build()
    }

    pub fn try_clone(&self) -> Option<Self> {
        Some(Self {
            inner: self.inner.try_clone()?,
            client: self.client.clone(),
            via_rustls: self.via_rustls,
        })
    }

    /// Sends the request. If the connection could not be set up on the
    /// default stack, the request is sent once more on the system TLS stack
    /// when its body can be replayed, and returns that result. When that
    /// succeeds, the process uses the system stack from then on. A streamed
    /// body cannot be replayed, so that request returns the connect error
    /// (nothing of it was written) and later requests use the system stack;
    /// [`send_rebuilt`] sends such a request again. Connect timeouts are
    /// retried until a retry fails on the system stack too.
    pub async fn send(self) -> reqwest::Result<Response> {
        self.send_once().await.0
    }

    /// [`Self::send`], plus whether the request failed before any of it was
    /// written and should be built again for the system stack.
    async fn send_once(self) -> (reqwest::Result<Response>, bool) {
        let Self {
            inner,
            client,
            via_rustls,
        } = self;
        let (sender, request) = inner.build_split();
        let request = match request {
            Ok(request) => request,
            Err(error) => return (Err(error), false),
        };
        if !via_rustls {
            return (sender.execute(request).await, false);
        }

        let retry = request.try_clone();
        let url = request.url().clone();
        let host = url.host_str().unwrap_or_default().to_string();
        let result = match client.bounded_for(&url) {
            Some(bounded) => bounded.execute(request).await,
            None => sender.execute(request).await,
        };
        let error = match result {
            Err(error) if is_tls_setup_failure(&error, &url) => error,
            result => {
                if result.is_ok() && url.scheme() == "https" {
                    DEFAULT_STACK_WORKED.store(true, Ordering::Relaxed);
                }
                return (result, false);
            }
        };

        let Some(system) = client.system() else {
            return (Err(error), false);
        };
        let Some(retry) = retry else {
            // Nothing of the request was written, so it is as safe to move
            // to the system stack as when a replayed request worked there.
            fall_back(&host, &error);
            return (Err(error), true);
        };
        // The retry keeps the caller's own timeouts, so a connection the
        // system stack alone could set up in time is not cut short by the
        // time spent on the default stack.
        if error.is_timeout() && TIMEOUT_RETRY_FAILED.load(Ordering::Relaxed) {
            return (Err(error), false);
        }
        let result = system.execute(retry).await;
        match &result {
            Ok(_) => fall_back(&host, &error),
            Err(_) if error.is_timeout() => TIMEOUT_RETRY_FAILED.store(true, Ordering::Relaxed),
            Err(_) => {}
        }
        (result, false)
    }
}

/// Sends a request whose body cannot be replayed, such as a file stream, made
/// by `build`. If its connection could not be set up on the default TLS
/// stack, nothing of it was written and the process moved to the system
/// stack, so `build` makes it once more and it is sent there.
pub async fn send_rebuilt<F, Fut, E>(build: F) -> std::result::Result<Result<Response>, E>
where
    F: Fn() -> Fut,
    Fut: Future<Output = std::result::Result<RequestBuilder, E>>,
{
    let (result, rebuild) = build().await?.send_once().await;
    if !rebuild {
        return Ok(result);
    }
    Ok(build().await?.send().await)
}

#[cfg(test)]
mod tests;
