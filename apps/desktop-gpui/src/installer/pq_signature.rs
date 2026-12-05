//! Observe-only ML-DSA-65 check of a downloaded update, next to minisign.
//!
//! The signature file is fetched while the update downloads and checked once
//! the download is complete. The result is only logged: minisign alone
//! decides whether an update installs, and nothing here can delay or fail
//! one. Builds without `CAP_UPDATER_MLDSA_PUBLIC_KEY` and
//! `CAP_UPDATER_MLDSA_SIGNATURE_BASE` set at compile time make no request.

use std::time::Duration;

use cap_updater_signature::{ArtifactDigest, Digest, signature_file_name, verify};

const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SIGNATURE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub public_key: String,
    pub base_url: String,
}

impl Config {
    pub(crate) fn compiled() -> Option<Self> {
        let public_key = option_env!("CAP_UPDATER_MLDSA_PUBLIC_KEY")?.trim();
        let base_url = option_env!("CAP_UPDATER_MLDSA_SIGNATURE_BASE")?.trim();
        (!public_key.is_empty() && base_url.starts_with("https://")).then(|| Self {
            public_key: public_key.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Pass,
    Fail(String),
    Missing,
    Slow,
    Error(String),
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail(_) => "fail",
            Self::Missing => "missing",
            Self::Slow => "slow",
            Self::Error(_) => "error",
        }
    }

    fn log(&self, version: &str) {
        let detail = match self {
            Self::Fail(detail) | Self::Error(detail) => detail.as_str(),
            _ => "",
        };
        tracing::info!(
            target: "cap::updater",
            version,
            outcome = self.label(),
            detail,
            "ML-DSA update signature check"
        );
    }
}

enum Fetched {
    Found(Vec<u8>),
    Missing,
    Error(String),
}

async fn fetch(url: String) -> Fetched {
    let request = async {
        let response = super::client()?
            .get(&url)
            .timeout(FETCH_TIMEOUT)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Fetched::Missing);
        }
        let mut response = response
            .error_for_status()
            .map_err(|error| error.to_string())?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
            if body.len() + chunk.len() > MAX_SIGNATURE_BYTES {
                return Err("signature file too large".to_string());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Fetched::Found(body))
    };
    match tokio::time::timeout(FETCH_TIMEOUT, request).await {
        Ok(Ok(fetched)) => fetched,
        Ok(Err(error)) => Fetched::Error(error),
        Err(_) => Fetched::Error("timed out".to_string()),
    }
}

pub(crate) struct Observer {
    public_key: String,
    version: String,
    digest: Digest,
    fetched: tokio::sync::oneshot::Receiver<Fetched>,
    fetch: tokio::task::JoinHandle<()>,
}

impl Observer {
    /// Starts fetching the signature file. Must be called inside a Tokio
    /// runtime.
    pub(crate) fn start(config: &Config, minisign_signature: &str, version: String) -> Self {
        let url = format!(
            "{}/{}",
            config.base_url,
            signature_file_name(minisign_signature)
        );
        let (send, fetched) = tokio::sync::oneshot::channel();
        let fetch = tokio::spawn(async move {
            let _ = send.send(fetch(url.clone()).await);
            #[cfg(test)]
            tests::fetched(&url);
        });
        Self {
            public_key: config.public_key.clone(),
            version,
            digest: Digest::default(),
            fetched,
            fetch,
        }
    }

    pub(crate) fn update(&mut self, chunk: &[u8]) {
        self.digest.update(chunk);
    }

    /// Checks and logs the result without waiting: a signature file that has
    /// not arrived by now is reported as slow and its fetch is dropped.
    pub(crate) fn finish(self) -> Outcome {
        let Self {
            public_key,
            version,
            digest,
            mut fetched,
            fetch,
        } = self;
        let outcome = match fetched.try_recv() {
            Ok(fetched) => check(&public_key, fetched, &digest.finish()),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                fetch.abort();
                Outcome::Slow
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                Outcome::Error("signature fetch stopped".to_string())
            }
        };
        outcome.log(&version);
        #[cfg(test)]
        tests::record(&version, &outcome);
        outcome
    }
}

fn check(public_key: &str, fetched: Fetched, digest: &ArtifactDigest) -> Outcome {
    match fetched {
        Fetched::Missing => Outcome::Missing,
        Fetched::Error(error) => Outcome::Error(error),
        Fetched::Found(signature) => match verify(public_key, &signature, digest) {
            Ok(()) => Outcome::Pass,
            Err(error) => Outcome::Fail(error.to_string()),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use cap_updater_signature::SigningKey;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };

    use super::*;

    #[derive(Clone, Copy)]
    pub(crate) enum Serve {
        Body,
        Status(u16),
        Hang,
        Endless,
    }

    static OUTCOMES: std::sync::Mutex<Vec<(String, Outcome)>> = std::sync::Mutex::new(Vec::new());

    pub(crate) fn record(version: &str, outcome: &Outcome) {
        OUTCOMES
            .lock()
            .unwrap()
            .push((version.to_string(), outcome.clone()));
    }

    static FETCHED: (std::sync::Mutex<Vec<String>>, std::sync::Condvar) =
        (std::sync::Mutex::new(Vec::new()), std::sync::Condvar::new());

    pub(crate) fn fetched(url: &str) {
        FETCHED.0.lock().unwrap().push(url.to_string());
        FETCHED.1.notify_all();
    }

    pub(crate) fn fetched_count(base_url: &str) -> usize {
        count(&FETCHED.0.lock().unwrap(), base_url)
    }

    fn count(urls: &[String], base_url: &str) -> usize {
        urls.iter().filter(|url| url.starts_with(base_url)).count()
    }

    /// Blocks until more than `seen` signatures under `base_url` have been
    /// fetched and handed to their observers, or 10 s pass.
    pub(crate) fn wait_fetched(base_url: &str, seen: usize) {
        let urls = FETCHED.0.lock().unwrap();
        let _ = FETCHED
            .1
            .wait_timeout_while(urls, Duration::from_secs(10), |urls| {
                count(urls, base_url) <= seen
            })
            .unwrap();
    }

    pub(crate) fn outcome_for(version: &str) -> Option<Outcome> {
        OUTCOMES
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(recorded, _)| recorded == version)
            .map(|(_, outcome)| outcome.clone())
    }

    pub(crate) async fn signature_server(serve: Serve, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let body = body.clone();
                tokio::spawn(async move {
                    let mut request = [0_u8; 4096];
                    let _ = socket.read(&mut request).await;
                    let response = match serve {
                        Serve::Hang => {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            return;
                        }
                        Serve::Endless => {
                            let _ = socket
                                .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n")
                                .await;
                            let chunk = format!("{:x}\r\n{}\r\n", 16 * 1024, "A".repeat(16 * 1024));
                            for _ in 0..1024 {
                                if socket.write_all(chunk.as_bytes()).await.is_err() {
                                    break;
                                }
                            }
                            return;
                        }
                        Serve::Status(code) => format!(
                            "HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        ),
                        Serve::Body => format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        base
    }

    pub(crate) fn test_key() -> (SigningKey, String) {
        let (private, public) = SigningKey::generate().unwrap();
        (SigningKey::from_base64(&private).unwrap(), public)
    }

    async fn observe(config: &Config, artifact: &[u8]) -> Outcome {
        let base_url = config.base_url.clone();
        let seen = fetched_count(&base_url);
        let mut observer = Observer::start(config, "minisign", "9.9.9".to_string());
        observer.update(artifact);
        tokio::task::spawn_blocking(move || wait_fetched(&base_url, seen))
            .await
            .unwrap();
        observer.finish()
    }

    fn config(public_key: &str, base_url: String) -> Config {
        Config {
            public_key: public_key.to_string(),
            base_url,
        }
    }

    #[tokio::test]
    async fn reports_each_outcome() {
        let (key, public_key) = test_key();
        let signed = key.sign(&ArtifactDigest::of(b"artifact")).unwrap();

        let good = config(&public_key, signature_server(Serve::Body, signed).await);
        assert_eq!(observe(&good, b"artifact").await, Outcome::Pass);
        assert!(matches!(
            observe(&good, b"artifacT").await,
            Outcome::Fail(_)
        ));

        let (_, other_key) = test_key();
        let wrong_key = config(&other_key, good.base_url.clone());
        assert!(matches!(
            observe(&wrong_key, b"artifact").await,
            Outcome::Fail(_)
        ));

        let garbage = config(
            &public_key,
            signature_server(Serve::Body, "not a signature".to_string()).await,
        );
        assert!(matches!(
            observe(&garbage, b"artifact").await,
            Outcome::Fail(_)
        ));

        let missing = config(
            &public_key,
            signature_server(Serve::Status(404), String::new()).await,
        );
        assert_eq!(observe(&missing, b"artifact").await, Outcome::Missing);

        let endless = config(
            &public_key,
            signature_server(Serve::Endless, String::new()).await,
        );
        assert_eq!(
            observe(&endless, b"artifact").await,
            Outcome::Error("signature file too large".to_string())
        );

        let broken = config(
            &public_key,
            signature_server(Serve::Status(500), String::new()).await,
        );
        assert!(matches!(
            observe(&broken, b"artifact").await,
            Outcome::Error(_)
        ));
    }

    #[tokio::test]
    async fn a_signature_still_on_its_way_is_not_waited_for() {
        let (_, public_key) = test_key();
        let slow = config(
            &public_key,
            signature_server(Serve::Hang, String::new()).await,
        );
        let mut observer = Observer::start(&slow, "minisign", "9.9.9".to_string());
        observer.update(b"artifact");
        let started = Instant::now();
        assert_eq!(observer.finish(), Outcome::Slow);
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn builds_without_the_settings_make_no_request() {
        if option_env!("CAP_UPDATER_MLDSA_PUBLIC_KEY").is_none() {
            assert!(Config::compiled().is_none());
        }
    }
}
