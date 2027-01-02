pub(crate) mod controller;
mod policy;
mod probe;
pub(crate) mod quality;
pub(crate) mod service;

pub(crate) fn current_scope() -> Option<service::Scope> {
    let account = crate::store::auth_snapshot().user_id?;
    if account.is_empty() {
        return None;
    }
    Some(service::Scope {
        server: crate::auth::server_url(),
        account,
    })
}

pub(crate) async fn refresh_authenticated(service: std::sync::Arc<service::ProbeService>) {
    let Some(scope) = current_scope() else {
        return;
    };
    let request_scope = scope.clone();
    let mut updated = service.subscribe();
    if service
        .refresh(scope, move || async move {
            let context = crate::auth::UploadRequestContext::for_upload(
                &request_scope.server,
                Some(&request_scope.account),
            )
            .map_err(|_| probe::ProbeError::InvalidResponse)?;
            context
                .run(async {
                    let client = reqwest::Client::builder()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .map_err(|_| probe::ProbeError::Network)?;
                    let request = crate::auth::authed_request_builder(
                        &client,
                        reqwest::Method::POST,
                        "/api/desktop/upload-health",
                    )
                    .map_err(|_| probe::ProbeError::InvalidResponse)?;
                    probe::measure(request).await
                })
                .await
        })
        .await
    {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(6), updated.changed()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::Arc,
        time::{Duration, Instant},
    };

    struct IsolatedStore(std::path::PathBuf);

    impl Drop for IsolatedStore {
        fn drop(&mut self) {
            crate::store::set_test_tauri_store_path(None);
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn authenticated_refresh_sends_video_and_publishes_scoped_result() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        let path =
            std::env::temp_dir().join(format!("cap-upload-auth-test-{}.json", std::process::id()));
        std::fs::write(&path, serde_json::to_vec(&serde_json::json!({
            "general_settings": { "serverUrl": server_url },
            "auth": { "user_id": "synthetic-upload-owner", "secret": { "api_key": "synthetic-loopback-only" } }
        })).unwrap()).unwrap();
        crate::store::set_test_tauri_store_path(Some(path.clone()));
        let _store = IsolatedStore(path);
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "authenticated request not received"
                        );
                        std::thread::yield_now();
                    }
                    Err(error) => panic!("accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 8192];
            let header_end = loop {
                let count = stream.read(&mut buffer).unwrap();
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
                if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n")
                    && request.len() >= end + 4 + probe::PROBE_BYTES
                {
                    break end;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
            assert!(headers.starts_with("post /api/desktop/upload-health http/1.1"));
            assert!(headers.contains("authorization: bearer synthetic-loopback-only\r\n"));
            assert!(headers.contains("content-type: video/mp4"));
            assert_eq!(&request[header_end + 4..], include_bytes!("probe.mp4"));
            let body = format!("{{\"receivedBytes\":{}}}", probe::PROBE_BYTES);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let controller = Arc::new(controller::ProbeController::default());
        let service = Arc::new(service::ProbeService::new(controller.clone()));
        refresh_authenticated(service.clone()).await;
        let scope = current_scope().unwrap();
        assert_eq!(scope.server, server_url);
        assert_eq!(scope.account, "synthetic-upload-owner");
        let result = service.snapshot(&scope, Instant::now());
        controller.quiesce().await;
        tokio::task::spawn_blocking(move || server.join().unwrap())
            .await
            .unwrap();
        assert!(result.unwrap().unwrap() > 0.0);
    }
}
