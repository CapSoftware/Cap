use super::policy::upload_mbps;
use std::time::{Duration, Instant};

const PROBE_VIDEO: &[u8] = include_bytes!("probe.mp4");
pub const PROBE_BYTES: usize = PROBE_VIDEO.len();
const MAX_RESPONSE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    Network,
    Status(u16),
    InvalidResponse,
    ResponseTooLarge,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeResponse {
    received_bytes: usize,
}

pub async fn measure(request: reqwest::RequestBuilder) -> Result<f64, ProbeError> {
    let started = Instant::now();
    let mut response = request
        .timeout(Duration::from_secs(4))
        .header(reqwest::header::CONTENT_TYPE, "video/mp4")
        .body(PROBE_VIDEO)
        .send()
        .await
        .map_err(|_| ProbeError::Network)?;
    if !response.status().is_success() {
        return Err(ProbeError::Status(response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(ProbeError::ResponseTooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ProbeError::Network)? {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
            return Err(ProbeError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    let decoded: ProbeResponse =
        serde_json::from_slice(&body).map_err(|_| ProbeError::InvalidResponse)?;
    upload_mbps(PROBE_BYTES, decoded.received_bytes, started.elapsed())
        .ok_or(ProbeError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::super::controller::ProbeController;
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use tokio::sync::Notify;

    fn fixture(response: Vec<u8>, entered: Arc<Notify>) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/upload-health", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut received = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                let count = stream.read(&mut buffer).unwrap();
                assert_ne!(count, 0);
                received.extend_from_slice(&buffer[..count]);
                if let Some(header_end) = received.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                    && received.len() >= header_end + 4 + PROBE_BYTES
                {
                    break;
                }
            }
            let header_end = received
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
                .unwrap();
            let headers = String::from_utf8_lossy(&received[..header_end]).to_ascii_lowercase();
            assert!(headers.contains("content-type: video/mp4"));
            assert_eq!(
                &received[header_end + 4..header_end + 4 + PROBE_BYTES],
                PROBE_VIDEO
            );
            entered.notify_one();
            if response.is_empty() {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).unwrap(), 0);
            } else {
                stream.write_all(&response).unwrap();
            }
        });
        (url, thread)
    }

    fn response(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn actual_http_response_counts_are_validated() {
        for bytes in [PROBE_BYTES, PROBE_BYTES - 1] {
            let (url, server) = fixture(
                response(&format!("{{\"receivedBytes\":{bytes}}}")),
                Arc::new(Notify::new()),
            );
            let result = measure(
                reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .post(url),
            )
            .await;
            if bytes == PROBE_BYTES {
                assert!(result.unwrap() > 0.0);
            } else {
                assert_eq!(result, Err(ProbeError::InvalidResponse));
            }
            tokio::task::spawn_blocking(move || server.join().unwrap())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn recording_barrier_cancels_a_real_pending_http_request() {
        let entered = Arc::new(Notify::new());
        let (url, server) = fixture(Vec::new(), entered.clone());
        let controller = ProbeController::default();
        assert!(
            controller
                .start_probe(move |_| async move {
                    let _ = measure(
                        reqwest::Client::builder()
                            .no_proxy()
                            .build()
                            .unwrap()
                            .post(url),
                    )
                    .await;
                })
                .await
        );
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        controller.begin_recording().await;
        assert!(!controller.start_probe(|_| async {}).await);
        tokio::task::spawn_blocking(move || server.join().unwrap())
            .await
            .unwrap();
    }
}
