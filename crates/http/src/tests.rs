use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

use super::*;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Accepts connections, reads the first bytes (a ClientHello) and closes the
/// socket, counting every connection.
async fn closing_server() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            counted.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0_u8; 512];
            let _ = socket.read(&mut buf).await;
            drop(socket);
        }
    });
    (addr, connections)
}

async fn http_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = [0_u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                    )
                    .await;
            });
        }
    });
    addr
}

fn client() -> Client {
    Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

#[test]
fn env_flag_values() {
    for on in ["1", "true", "yes", "on", "TRUE"] {
        assert!(env_flag_enabled(on), "{on}");
    }
    for off in ["", "0", "false", "no", "off", " Off "] {
        assert!(!env_flag_enabled(off), "{off}");
    }
}

#[tokio::test]
async fn setup_failure_retries_once_on_the_system_stack() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = closing_server().await;
    let client = client();
    assert!(client.inner.primary_is_rustls);

    let error = client
        .post(format!("https://{addr}/"))
        .body("replayable")
        .send()
        .await
        .unwrap_err();

    assert!(error.is_connect(), "{error:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    // The system stack failed too, so this was not a TLS stack problem.
    assert!(!fell_back_to_system_tls());

    let _ = client.get(format!("https://{addr}/")).send().await;
    assert_eq!(connections.load(Ordering::SeqCst), 4);
    reset_fallback();
}

#[tokio::test]
async fn streamed_body_is_not_replayed() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = closing_server().await;
    let body = reqwest::Body::wrap_stream(futures_stream());

    let error = client()
        .put(format!("https://{addr}/"))
        .body(body)
        .send()
        .await
        .unwrap_err();

    assert!(error.is_connect(), "{error:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    // Nothing of it was written, so later requests use the system stack.
    assert!(fell_back_to_system_tls());
    reset_fallback();
}

fn has_rustls_error(error: &reqwest::Error) -> bool {
    causes(error).any(|cause| cause.downcast_ref::<rustls::Error>().is_some())
}

/// Answers every connection with plain HTTP, which rustls rejects.
async fn plaintext_server() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0_u8; 512];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 400 Bad Request\r\nconnection: close\r\n\r\n")
                .await;
        }
    });
    (addr, connections)
}

#[tokio::test]
async fn a_streamed_body_refused_by_rustls_moves_later_requests_to_the_system_stack() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = plaintext_server().await;
    let client = client();

    let error = client
        .put(format!("https://{addr}/"))
        .body(reqwest::Body::wrap_stream(futures_stream()))
        .send()
        .await
        .unwrap_err();
    assert!(error.is_connect(), "{error:?}");
    assert!(has_rustls_error(&error), "{error:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert!(fell_back_to_system_tls());

    let error = client
        .get(format!("https://{addr}/"))
        .send()
        .await
        .unwrap_err();
    assert!(!has_rustls_error(&error), "{error:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    reset_fallback();
}

/// Accepts connections and never answers.
async fn silent_server() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            held.push(socket);
        }
    });
    (addr, connections)
}

#[tokio::test]
async fn a_retry_after_a_stalled_handshake_keeps_the_whole_request_timeout() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = silent_server().await;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(800))
        .build()
        .unwrap();
    assert_eq!(
        Client::builder()
            .timeout(Duration::from_millis(800))
            .default_stack_connect_timeout(),
        Duration::from_millis(400)
    );

    let started = std::time::Instant::now();
    let error = client
        .get(format!("https://{addr}/"))
        .send()
        .await
        .unwrap_err();
    assert!(error.is_timeout(), "{error:?}");
    // The default stack gave up on the handshake after 400 ms, and the
    // system stack then had the caller's whole 800 ms.
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1150) && elapsed < Duration::from_millis(2000),
        "{elapsed:?}"
    );
    reset_fallback();
}

/// Holds the first connection without answering and closes every later one,
/// recording when each arrived.
async fn holding_first_server() -> (SocketAddr, Arc<std::sync::Mutex<Vec<std::time::Instant>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let arrivals = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = arrivals.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            let mut arrivals = recorded.lock().unwrap();
            arrivals.push(std::time::Instant::now());
            if arrivals.len() == 1 {
                held.push(socket);
            }
        }
    });
    (addr, arrivals)
}

/// How long after `started` the system stack's retry connected.
async fn retry_after(client: &Client) -> Duration {
    let (addr, arrivals) = holding_first_server().await;
    let started = std::time::Instant::now();
    let _ = client.get(format!("https://{addr}/")).send().await;
    let arrivals = arrivals.lock().unwrap();
    assert_eq!(arrivals.len(), 2, "{arrivals:?}");
    arrivals[1].duration_since(started)
}

fn near(actual: Duration, expected: Duration) -> bool {
    actual >= expected.saturating_sub(Duration::from_millis(100))
        && actual < expected + Duration::from_millis(1500)
}

#[tokio::test]
async fn the_first_default_stack_connection_gives_up_after_the_bound() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    // No timeouts of its own: the default stack's limit is 30 s.
    let client = Client::builder().no_proxy().build().unwrap();

    let waited = retry_after(&client).await;
    assert!(near(waited, FIRST_CONNECT_BOUND), "{waited:?}");
    reset_fallback();
}

#[tokio::test]
async fn the_bound_ends_once_a_default_stack_connection_worked() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(7))
        .build()
        .unwrap();

    let waited = retry_after(&client).await;
    assert!(near(waited, FIRST_CONNECT_BOUND), "{waited:?}");

    reset_fallback();
    DEFAULT_STACK_WORKED.store(true, Ordering::Relaxed);
    let waited = retry_after(&client).await;
    assert!(near(waited, Duration::from_secs(7)), "{waited:?}");
    reset_fallback();
}

#[tokio::test]
async fn only_https_requests_take_the_bound() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let client = Client::builder().no_proxy().build().unwrap();
    let https = Url::parse("https://example.com/").unwrap();
    let http = Url::parse("http://example.com/").unwrap();

    assert!(client.bounded_for(&https).is_some());
    // A plain HTTP connection can never move to the system stack, so it keeps
    // the caller's own connect timeout.
    assert!(client.bounded_for(&http).is_none());

    DEFAULT_STACK_WORKED.store(true, Ordering::Relaxed);
    assert!(client.bounded_for(&https).is_none());
    reset_fallback();
}

#[tokio::test]
async fn plain_http_failures_are_not_retried() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = silent_server().await;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(300))
        .build()
        .unwrap();

    let error = client
        .get(format!("http://{addr}/"))
        .send()
        .await
        .unwrap_err();
    assert!(error.is_timeout(), "{error:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert!(!fell_back_to_system_tls());
    assert!(!TIMEOUT_RETRY_FAILED.load(Ordering::Relaxed));
    reset_fallback();
}

#[tokio::test]
async fn a_streamed_body_that_times_out_moves_later_requests_to_the_system_stack() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = silent_server().await;
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(300))
        .build()
        .unwrap();

    let error = client
        .put(format!("https://{addr}/"))
        .body(reqwest::Body::wrap_stream(futures_stream()))
        .send()
        .await
        .unwrap_err();
    assert!(error.is_timeout(), "{error:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert!(fell_back_to_system_tls());
    assert!(!TIMEOUT_RETRY_FAILED.load(Ordering::Relaxed));

    // The next request goes straight to the system stack: one connection.
    let _ = client.get(format!("https://{addr}/")).send().await;
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    reset_fallback();
}

#[tokio::test]
async fn send_rebuilt_sends_a_streamed_body_again_on_the_system_stack() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = silent_server().await;
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(300))
        .build()
        .unwrap();
    let built = std::sync::Mutex::new(Vec::new());
    let (client, built, url) = (&client, &built, format!("https://{addr}/"));
    let url = url.as_str();

    let result = send_rebuilt(move || async move {
        let request = client
            .put(url)
            .body(reqwest::Body::wrap_stream(futures_stream()));
        built.lock().unwrap().push(request.via_rustls);
        Ok::<_, ()>(request)
    })
    .await
    .unwrap();

    assert!(result.unwrap_err().is_timeout());
    assert_eq!(*built.lock().unwrap(), [true, false]);
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    reset_fallback();
}

#[tokio::test]
async fn send_rebuilt_builds_once_when_the_failure_is_not_tls_setup() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = client();
    let built = AtomicUsize::new(0);
    let (client, built) = (&client, &built);

    let result = send_rebuilt(move || async move {
        built.fetch_add(1, Ordering::SeqCst);
        Ok::<_, ()>(
            client
                .put(format!("https://{addr}/"))
                .body(reqwest::Body::wrap_stream(futures_stream())),
        )
    })
    .await
    .unwrap();

    assert!(result.unwrap_err().is_connect());
    assert_eq!(built.load(Ordering::SeqCst), 1);
    assert!(!fell_back_to_system_tls());
}

#[tokio::test]
async fn timeouts_stop_being_retried_once_the_system_stack_times_out_too() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = silent_server().await;
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(300))
        .build()
        .unwrap();

    for expected in [2, 3, 4] {
        let error = client
            .get(format!("https://{addr}/"))
            .send()
            .await
            .unwrap_err();
        assert!(error.is_timeout(), "{error:?}");
        assert_eq!(connections.load(Ordering::SeqCst), expected);
    }
    assert!(!fell_back_to_system_tls());
    reset_fallback();
}

#[tokio::test]
async fn concurrent_connect_timeouts_are_each_retried() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let (addr, connections) = silent_server().await;
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(300))
        .build()
        .unwrap();

    // Both default-stack attempts time out before either system-stack retry
    // has finished, so each request gets its own retry.
    let (first, second) = tokio::join!(
        client.get(format!("https://{addr}/")).send(),
        client.get(format!("https://{addr}/")).send(),
    );
    assert!(first.unwrap_err().is_timeout());
    assert!(second.unwrap_err().is_timeout());
    assert_eq!(connections.load(Ordering::SeqCst), 4);
    assert!(TIMEOUT_RETRY_FAILED.load(Ordering::Relaxed));
    reset_fallback();
}

fn futures_stream()
-> impl futures_core::Stream<Item = std::result::Result<Vec<u8>, std::io::Error>> + Send + 'static {
    struct Once(Option<Vec<u8>>);
    impl futures_core::Stream for Once {
        type Item = std::result::Result<Vec<u8>, std::io::Error>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.0.take().map(Ok))
        }
    }
    Once(Some(b"streamed".to_vec()))
}

#[tokio::test]
async fn refused_connection_is_not_retried() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let url = Url::parse(&format!("https://{addr}/")).unwrap();
    let error = client().get(url.clone()).send().await.unwrap_err();

    assert!(error.is_connect(), "{error:?}");
    assert!(!is_tls_setup_failure(&error, &url));
    assert!(!fell_back_to_system_tls());
}

#[tokio::test]
async fn plain_http_is_unchanged() {
    let _serial = SERIAL.lock().await;
    reset_fallback();
    let addr = http_server().await;
    let response = client()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "ok");
    assert!(!fell_back_to_system_tls());
}

#[test]
fn rustls_prefers_the_hybrid_group() {
    let config = rustls_config().expect("rustls config");
    let first = config.crypto_provider().kx_groups[0].name();
    assert_eq!(first, rustls::NamedGroup::X25519MLKEM768);
}
