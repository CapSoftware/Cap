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
