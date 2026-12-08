use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const MIN_PROBE_PAYLOAD_BYTES: usize = 1024;
pub const MAX_PROBE_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
const HEALTH_PROBE_PAYLOAD: &[u8] = b"cap-health-probe";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadHealthStatus {
    Healthy,
    Degraded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadSpeedTier {
    Fast,
    Moderate,
    Slow,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingResolutionCap {
    Captured,
    P1080,
    P720,
    P480,
}

impl RecordingResolutionCap {
    pub fn max_dimensions(self) -> Option<(u32, u32)> {
        match self {
            Self::Captured => None,
            Self::P1080 => Some((1920, 1080)),
            Self::P720 => Some((1280, 720)),
            Self::P480 => Some((854, 480)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadHealthReport {
    pub status: UploadHealthStatus,
    pub http_status: Option<u16>,
    pub round_trip_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadSpeedMeasurement {
    pub bytes_sent: usize,
    pub elapsed_ms: u64,
    pub upload_mbps: f64,
    pub tier: UploadSpeedTier,
    pub recommended_resolution: RecordingResolutionCap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeedProbeError {
    RecordingInProgress,
    InvalidEndpoint(String),
    PayloadTooLarge {
        requested_bytes: usize,
        max_bytes: usize,
    },
    TimedOut,
    Io(String),
    UnexpectedResponse(u16),
}

impl std::fmt::Display for SpeedProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RecordingInProgress => {
                write!(
                    f,
                    "speed check skipped because a recording is already in progress"
                )
            }
            Self::InvalidEndpoint(ep) => write!(f, "invalid upload probe endpoint: {ep}"),
            Self::PayloadTooLarge {
                requested_bytes,
                max_bytes,
            } => write!(
                f,
                "upload probe payload size {requested_bytes} exceeds maximum {max_bytes} bytes"
            ),
            Self::TimedOut => write!(f, "upload probe timed out"),
            Self::Io(err) => write!(f, "upload probe I/O error: {err}"),
            Self::UnexpectedResponse(code) => {
                write!(f, "upload probe endpoint returned HTTP {code}")
            }
        }
    }
}

impl std::error::Error for SpeedProbeError {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandwidthThresholds {
    pub captured_min_mbps: f64,
    pub p1080_min_mbps: f64,
    pub p720_min_mbps: f64,
}

impl Default for BandwidthThresholds {
    fn default() -> Self {
        Self {
            captured_min_mbps: 15.0,
            p1080_min_mbps: 6.0,
            p720_min_mbps: 2.5,
        }
    }
}

pub fn classify_upload_bandwidth(
    upload_mbps: f64,
    thresholds: BandwidthThresholds,
) -> (UploadSpeedTier, RecordingResolutionCap) {
    if !upload_mbps.is_finite() || upload_mbps <= 0.0 {
        return (UploadSpeedTier::Offline, RecordingResolutionCap::P480);
    }
    if upload_mbps >= thresholds.captured_min_mbps {
        (UploadSpeedTier::Fast, RecordingResolutionCap::Captured)
    } else if upload_mbps >= thresholds.p1080_min_mbps {
        (UploadSpeedTier::Moderate, RecordingResolutionCap::P1080)
    } else if upload_mbps >= thresholds.p720_min_mbps {
        (UploadSpeedTier::Slow, RecordingResolutionCap::P720)
    } else {
        (UploadSpeedTier::Slow, RecordingResolutionCap::P480)
    }
}

pub fn evaluate_upload_health_response(
    http_status: u16,
    round_trip: Duration,
    degraded_threshold: Duration,
) -> UploadHealthReport {
    let round_trip_ms = round_trip.as_millis() as u64;
    if (200..300).contains(&http_status) {
        if round_trip > degraded_threshold {
            UploadHealthReport {
                status: UploadHealthStatus::Degraded,
                http_status: Some(http_status),
                round_trip_ms,
                message: format!("Upload health endpoint reachable but slow ({round_trip_ms} ms)"),
            }
        } else {
            UploadHealthReport {
                status: UploadHealthStatus::Healthy,
                http_status: Some(http_status),
                round_trip_ms,
                message: "Upload service is healthy".to_string(),
            }
        }
    } else {
        UploadHealthReport {
            status: UploadHealthStatus::Failed,
            http_status: Some(http_status),
            round_trip_ms,
            message: format!(
                "Upload health check failed with HTTP {http_status}; contact support if this persists"
            ),
        }
    }
}

fn parse_probe_endpoint(endpoint: &str) -> Result<reqwest::Url, SpeedProbeError> {
    let trimmed = endpoint.trim();
    let url = reqwest::Url::parse(trimmed)
        .map_err(|_| SpeedProbeError::InvalidEndpoint(trimmed.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(SpeedProbeError::InvalidEndpoint(trimmed.to_string()));
    }
    Ok(url)
}

fn is_loopback_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    unbracketed
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn build_probe_client(
    url: &reqwest::Url,
    timeout: Duration,
) -> Result<reqwest::Client, SpeedProbeError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        .pool_max_idle_per_host(0);
    if is_loopback_host(url) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|err| SpeedProbeError::Io(err.to_string()))
}

async fn post_probe_payload(
    client: &reqwest::Client,
    url: reqwest::Url,
    payload: impl Into<reqwest::Body>,
    timeout: Duration,
) -> Result<(u16, Duration), SpeedProbeError> {
    if timeout.is_zero() {
        return Err(SpeedProbeError::TimedOut);
    }
    let started = Instant::now();
    let request = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .body(payload)
        .timeout(timeout)
        .send();

    let response = tokio::time::timeout(timeout, request)
        .await
        .map_err(|_| SpeedProbeError::TimedOut)?
        .map_err(|err| {
            if err.is_timeout() {
                SpeedProbeError::TimedOut
            } else {
                SpeedProbeError::Io(err.without_url().to_string())
            }
        })?;

    Ok((response.status().as_u16(), started.elapsed()))
}

pub async fn probe_upload_health(
    endpoint: &str,
    timeout: Duration,
    degraded_threshold: Duration,
) -> UploadHealthReport {
    let started = Instant::now();
    let result = async {
        let url = parse_probe_endpoint(endpoint)?;
        if timeout.is_zero() {
            return Err(SpeedProbeError::TimedOut);
        }
        tokio::time::timeout(timeout, async move {
            let client = build_probe_client(&url, timeout)?;
            let remaining = timeout.saturating_sub(started.elapsed());
            post_probe_payload(&client, url, HEALTH_PROBE_PAYLOAD, remaining).await
        })
        .await
        .map_err(|_| SpeedProbeError::TimedOut)?
    }
    .await;

    match result {
        Ok((status, elapsed)) => {
            evaluate_upload_health_response(status, elapsed, degraded_threshold)
        }
        Err(err) => UploadHealthReport {
            status: UploadHealthStatus::Failed,
            http_status: None,
            round_trip_ms: started.elapsed().as_millis() as u64,
            message: format!("Upload health check failed ({err}); contact support"),
        },
    }
}

pub async fn run_pre_recording_speed_probe(
    endpoint: &str,
    payload_bytes: usize,
    timeout: Duration,
    recording_active: bool,
    thresholds: BandwidthThresholds,
) -> Result<UploadSpeedMeasurement, SpeedProbeError> {
    if recording_active {
        return Err(SpeedProbeError::RecordingInProgress);
    }
    if payload_bytes > MAX_PROBE_PAYLOAD_BYTES {
        return Err(SpeedProbeError::PayloadTooLarge {
            requested_bytes: payload_bytes,
            max_bytes: MAX_PROBE_PAYLOAD_BYTES,
        });
    }
    let url = parse_probe_endpoint(endpoint)?;
    if timeout.is_zero() {
        return Err(SpeedProbeError::TimedOut);
    }

    let size = payload_bytes.max(MIN_PROBE_PAYLOAD_BYTES);
    let deadline_start = Instant::now();
    let (status, elapsed) = tokio::time::timeout(timeout, async move {
        let client = build_probe_client(&url, timeout)?;
        let payload = vec![0x5Au8; size];
        let remaining = timeout.saturating_sub(deadline_start.elapsed());
        post_probe_payload(&client, url, payload, remaining).await
    })
    .await
    .map_err(|_| SpeedProbeError::TimedOut)??;

    if !(200..300).contains(&status) {
        return Err(SpeedProbeError::UnexpectedResponse(status));
    }

    let secs = elapsed.as_secs_f64().max(1e-6);
    let upload_mbps = ((size as f64) * 8.0) / (secs * 1_000_000.0);
    let (tier, recommended_resolution) = classify_upload_bandwidth(upload_mbps, thresholds);

    Ok(UploadSpeedMeasurement {
        bytes_sent: size,
        elapsed_ms: elapsed.as_millis() as u64,
        upload_mbps,
        tier,
        recommended_resolution,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;

    async fn read_full_http_request_body(socket: &mut TcpStream) -> usize {
        let mut received = Vec::new();
        let mut chunk = [0u8; 8192];
        let header_end = loop {
            let n = socket
                .read(&mut chunk)
                .await
                .expect("mock server should read HTTP headers");
            assert!(n > 0, "connection closed before HTTP headers completed");
            received.extend_from_slice(&chunk[..n]);
            if let Some(pos) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text =
            std::str::from_utf8(&received[..header_end]).expect("HTTP headers should be UTF-8");
        let content_length = header_text
            .lines()
            .skip(1)
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.trim().eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .expect("request should include a valid Content-Length header");

        let mut body_received = received.len().saturating_sub(header_end);
        while body_received < content_length {
            let n = socket
                .read(&mut chunk)
                .await
                .expect("mock server should read HTTP body");
            assert!(
                n > 0,
                "connection closed after {body_received} of {content_length} body bytes"
            );
            body_received += n;
        }
        assert_eq!(body_received, content_length);
        body_received
    }

    async fn spawn_mock_upload_server(
        response_chunks: Vec<&'static [u8]>,
    ) -> (String, oneshot::Receiver<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.set_nodelay(true);
            let body_bytes = read_full_http_request_body(&mut socket).await;
            for (idx, part) in response_chunks.iter().enumerate() {
                socket.write_all(part).await.unwrap();
                socket.flush().await.unwrap();
                if idx + 1 < response_chunks.len() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            let _ = tx.send(body_bytes);
        });
        (format!("http://{addr}/api/upload/health"), rx)
    }

    #[test]
    fn bandwidth_classification_selects_adaptive_resolution_caps() {
        let t = BandwidthThresholds::default();
        assert_eq!(
            classify_upload_bandwidth(25.0, t),
            (UploadSpeedTier::Fast, RecordingResolutionCap::Captured)
        );
        assert_eq!(
            classify_upload_bandwidth(10.0, t),
            (UploadSpeedTier::Moderate, RecordingResolutionCap::P1080)
        );
        assert_eq!(
            classify_upload_bandwidth(3.5, t),
            (UploadSpeedTier::Slow, RecordingResolutionCap::P720)
        );
        assert_eq!(
            classify_upload_bandwidth(1.0, t),
            (UploadSpeedTier::Slow, RecordingResolutionCap::P480)
        );
        assert_eq!(
            classify_upload_bandwidth(0.0, t),
            (UploadSpeedTier::Offline, RecordingResolutionCap::P480)
        );
        assert_eq!(RecordingResolutionCap::Captured.max_dimensions(), None);
        assert_eq!(
            RecordingResolutionCap::P720.max_dimensions(),
            Some((1280, 720))
        );
    }

    #[test]
    fn health_response_distinguishes_healthy_degraded_and_failed() {
        let ok = evaluate_upload_health_response(
            200,
            Duration::from_millis(120),
            Duration::from_millis(1500),
        );
        assert_eq!(ok.status, UploadHealthStatus::Healthy);

        let slow = evaluate_upload_health_response(
            200,
            Duration::from_millis(2400),
            Duration::from_millis(1500),
        );
        assert_eq!(slow.status, UploadHealthStatus::Degraded);

        let fail = evaluate_upload_health_response(
            503,
            Duration::from_millis(80),
            Duration::from_millis(1500),
        );
        assert_eq!(fail.status, UploadHealthStatus::Failed);
    }

    #[test]
    fn endpoint_parser_accepts_https_and_http_and_rejects_other_schemes() {
        let https = parse_probe_endpoint("https://cap.so/api/upload/health").unwrap();
        assert_eq!(https.scheme(), "https");
        assert_eq!(https.host_str(), Some("cap.so"));

        let default_host = parse_probe_endpoint("  https://cap.so  ").unwrap();
        assert_eq!(default_host.scheme(), "https");
        assert_eq!(default_host.host_str(), Some("cap.so"));

        let http = parse_probe_endpoint("http://127.0.0.1:8080/api/upload/health").unwrap();
        assert_eq!(http.scheme(), "http");
        assert!(is_loopback_host(&http));
        assert!(!is_loopback_host(&https));

        for invalid in [
            "",
            "cap.so/api/upload/health",
            "ftp://cap.so/upload",
            "https://",
        ] {
            assert!(matches!(
                parse_probe_endpoint(invalid),
                Err(SpeedProbeError::InvalidEndpoint(_))
            ));
        }
    }

    #[tokio::test]
    async fn speed_probe_refuses_to_run_while_recording_is_active() {
        let res = run_pre_recording_speed_probe(
            "https://cap.so/api/upload/health",
            16 * 1024,
            Duration::from_secs(2),
            true,
            BandwidthThresholds::default(),
        )
        .await;
        assert_eq!(res, Err(SpeedProbeError::RecordingInProgress));
    }

    #[tokio::test]
    async fn speed_probe_rejects_oversized_payload_before_allocating() {
        for oversized in [MAX_PROBE_PAYLOAD_BYTES + 1, usize::MAX] {
            let res = run_pre_recording_speed_probe(
                "https://cap.so/api/upload/health",
                oversized,
                Duration::from_secs(2),
                false,
                BandwidthThresholds::default(),
            )
            .await;
            assert_eq!(
                res,
                Err(SpeedProbeError::PayloadTooLarge {
                    requested_bytes: oversized,
                    max_bytes: MAX_PROBE_PAYLOAD_BYTES,
                })
            );
        }
    }

    #[tokio::test]
    async fn https_endpoints_initiate_tls_handshake_instead_of_invalid_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut first_byte = [0u8; 1];
            let n = socket.read(&mut first_byte).await.unwrap();
            let _ = tx.send((n, first_byte[0]));
        });

        let url = format!("https://{addr}/api/upload/health");
        let err = run_pre_recording_speed_probe(
            &url,
            MIN_PROBE_PAYLOAD_BYTES,
            Duration::from_secs(2),
            false,
            BandwidthThresholds::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, SpeedProbeError::Io(_)));

        let (bytes_read, record_type) = rx.await.unwrap();
        assert_eq!(bytes_read, 1);
        assert_eq!(record_type, 0x16);
    }

    #[tokio::test]
    async fn startup_health_check_and_speed_probe_work_against_live_endpoint() {
        let (ok_url, ok_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ])
        .await;
        let report =
            probe_upload_health(&ok_url, Duration::from_secs(2), Duration::from_secs(1)).await;
        assert_eq!(report.status, UploadHealthStatus::Healthy);
        assert_eq!(report.http_status, Some(200));
        assert_eq!(ok_rx.await.unwrap(), HEALTH_PROBE_PAYLOAD.len());

        let payload_len = 128 * 1024;
        let (speed_url, speed_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ])
        .await;
        let meas = run_pre_recording_speed_probe(
            &speed_url,
            payload_len,
            Duration::from_secs(2),
            false,
            BandwidthThresholds::default(),
        )
        .await
        .expect("speed probe should succeed against healthy endpoint");
        assert_eq!(meas.bytes_sent, payload_len);
        assert!(meas.upload_mbps > 0.0);
        assert_eq!(speed_rx.await.unwrap(), payload_len);

        let (fail_url, fail_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno",
        ])
        .await;
        let fail_report =
            probe_upload_health(&fail_url, Duration::from_secs(2), Duration::from_secs(1)).await;
        assert_eq!(fail_report.status, UploadHealthStatus::Failed);
        assert_eq!(fail_report.http_status, Some(503));
        assert_eq!(fail_rx.await.unwrap(), HEALTH_PROBE_PAYLOAD.len());
    }

    #[tokio::test]
    async fn probes_handle_split_http_status_lines() {
        let (health_url, health_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1 20",
            b"0 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ])
        .await;
        let report =
            probe_upload_health(&health_url, Duration::from_secs(2), Duration::from_secs(1)).await;
        assert_eq!(report.status, UploadHealthStatus::Healthy);
        assert_eq!(report.http_status, Some(200));
        assert_eq!(health_rx.await.unwrap(), HEALTH_PROBE_PAYLOAD.len());

        let (speed_url, speed_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1",
            b" 20",
            b"0 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ])
        .await;
        let meas = run_pre_recording_speed_probe(
            &speed_url,
            32 * 1024,
            Duration::from_secs(2),
            false,
            BandwidthThresholds::default(),
        )
        .await
        .expect("speed probe should parse split HTTP status lines");
        assert_eq!(meas.bytes_sent, 32 * 1024);
        assert_eq!(speed_rx.await.unwrap(), 32 * 1024);
    }

    #[tokio::test]
    async fn speed_probe_enforces_minimum_payload_and_reports_unexpected_status() {
        let (min_url, min_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ])
        .await;
        let meas = run_pre_recording_speed_probe(
            &min_url,
            64,
            Duration::from_secs(2),
            false,
            BandwidthThresholds::default(),
        )
        .await
        .expect("small payload should clamp up to MIN_PROBE_PAYLOAD_BYTES");
        assert_eq!(meas.bytes_sent, MIN_PROBE_PAYLOAD_BYTES);
        assert_eq!(min_rx.await.unwrap(), MIN_PROBE_PAYLOAD_BYTES);

        let (err_url, err_rx) = spawn_mock_upload_server(vec![
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno",
        ])
        .await;
        let err = run_pre_recording_speed_probe(
            &err_url,
            2048,
            Duration::from_secs(2),
            false,
            BandwidthThresholds::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(err, SpeedProbeError::UnexpectedResponse(503));
        assert_eq!(err_rx.await.unwrap(), 2048);
    }

    #[tokio::test]
    async fn zero_timeout_returns_timed_out_immediately() {
        let err = run_pre_recording_speed_probe(
            "https://cap.so/api/upload/health",
            MIN_PROBE_PAYLOAD_BYTES,
            Duration::ZERO,
            false,
            BandwidthThresholds::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(err, SpeedProbeError::TimedOut);

        let report = probe_upload_health(
            "https://cap.so/api/upload/health",
            Duration::ZERO,
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(report.status, UploadHealthStatus::Failed);
        assert_eq!(report.http_status, None);
    }
}
