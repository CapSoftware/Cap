use super::{controller::ProbeController, probe::ProbeError};
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq)]
pub struct Scope {
    pub server: String,
    pub account: String,
}

#[derive(Default)]
struct Cache {
    scope: Option<Scope>,
    result: Option<(Instant, Result<f64, ProbeError>)>,
}

pub struct ProbeService {
    controller: Arc<ProbeController>,
    cache: Arc<Mutex<Cache>>,
    refresh: tokio::sync::Mutex<()>,
    updated: tokio::sync::watch::Sender<()>,
}

impl ProbeService {
    pub fn new(controller: Arc<ProbeController>) -> Self {
        Self {
            controller,
            cache: Arc::default(),
            refresh: tokio::sync::Mutex::new(()),
            updated: tokio::sync::watch::channel(()).0,
        }
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.updated.subscribe()
    }

    pub fn invalidate(&self) {
        self.controller.cancel_probe();
        *self.cache.lock().unwrap() = Cache::default();
        self.updated.send_replace(());
    }

    pub fn snapshot(&self, scope: &Scope, now: Instant) -> Option<Result<f64, ProbeError>> {
        let cache = self.cache.lock().unwrap();
        if cache.scope.as_ref() != Some(scope) {
            return None;
        }
        let (measured, result) = cache.result?;
        let ttl = if result.is_ok() {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(30)
        };
        (now.saturating_duration_since(measured) < ttl).then_some(result)
    }

    pub async fn refresh<F, Fut>(&self, scope: Scope, build: F) -> bool
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<f64, ProbeError>> + Send + 'static,
    {
        let _refresh = self.refresh.lock().await;
        let changed = self.cache.lock().unwrap().scope.as_ref() != Some(&scope);
        if changed {
            self.controller.quiesce().await;
            *self.cache.lock().unwrap() = Cache {
                scope: Some(scope.clone()),
                result: None,
            };
        }
        if self.snapshot(&scope, Instant::now()).is_some() {
            return false;
        }
        let cache = self.cache.clone();
        let lifecycle = self.controller.lifecycle.clone();
        let updated = self.updated.clone();
        self.controller
            .start_probe(move |lease| async move {
                let result = build().await.and_then(|speed| {
                    if speed.is_finite() && speed > 0.0 {
                        Ok(speed)
                    } else {
                        Err(ProbeError::InvalidResponse)
                    }
                });
                lifecycle.finish_probe_with(&lease, || {
                    let mut cache = cache.lock().unwrap();
                    if cache.scope.as_ref() == Some(&scope) {
                        cache.result = Some((Instant::now(), result));
                        updated.send_replace(());
                    }
                });
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(account: &str) -> Scope {
        Scope {
            server: "https://example.invalid".into(),
            account: account.into(),
        }
    }

    #[test]
    fn cache_is_account_and_server_bound_and_expires() {
        let service = ProbeService::new(Arc::default());
        let now = Instant::now();
        *service.cache.lock().unwrap() = Cache {
            scope: Some(scope("a")),
            result: Some((now, Ok(8.0))),
        };
        assert_eq!(service.snapshot(&scope("a"), now), Some(Ok(8.0)));
        assert_eq!(service.snapshot(&scope("b"), now), None);
        let mut other = scope("a");
        other.server = "https://other.invalid".into();
        assert_eq!(service.snapshot(&other, now), None);
        assert_eq!(
            service.snapshot(&scope("a"), now + Duration::from_secs(600)),
            None
        );
    }

    #[tokio::test]
    async fn invalidation_clears_cached_results_and_cancels_pending_probe() {
        let controller = Arc::new(ProbeController::default());
        let service = ProbeService::new(controller.clone());
        let entered = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        assert!(
            service
                .refresh(scope("a"), move || async move {
                    signal.notify_one();
                    std::future::pending().await
                })
                .await
        );
        entered.notified().await;
        let mut updates = service.subscribe();
        service.invalidate();
        assert!(updates.has_changed().unwrap());
        updates.borrow_and_update();
        controller.quiesce().await;
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), None);
        assert!(service.refresh(scope("a"), || async { Ok(9.0) }).await);
        tokio::time::timeout(Duration::from_secs(2), updates.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), Some(Ok(9.0)));
        service.invalidate();
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), None);
        controller.quiesce().await;
    }

    #[tokio::test]
    async fn subscribers_are_notified_after_result_is_visible() {
        let controller = Arc::new(ProbeController::default());
        let service = ProbeService::new(controller.clone());
        let mut updates = service.subscribe();
        assert!(service.refresh(scope("a"), || async { Ok(6.0) }).await);
        tokio::time::timeout(Duration::from_secs(2), updates.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), Some(Ok(6.0)));
        assert!(!service.refresh(scope("a"), || async { Ok(7.0) }).await);
        assert!(!updates.has_changed().unwrap());
        controller.quiesce().await;
    }

    #[tokio::test]
    async fn switching_accounts_cancels_old_probe_without_publishing_it() {
        let controller = Arc::new(ProbeController::default());
        let service = ProbeService::new(controller.clone());
        let entered = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        assert!(
            service
                .refresh(scope("a"), move || async move {
                    signal.notify_one();
                    std::future::pending().await
                })
                .await
        );
        entered.notified().await;
        assert!(service.refresh(scope("b"), || async { Ok(4.0) }).await);
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.snapshot(&scope("b"), Instant::now()).is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), None);
        assert_eq!(service.snapshot(&scope("b"), Instant::now()), Some(Ok(4.0)));
        controller.quiesce().await;
    }

    #[tokio::test]
    async fn cancelled_probe_can_refresh_after_recording_returns_to_idle() {
        let controller = Arc::new(ProbeController::default());
        let service = ProbeService::new(controller.clone());
        let entered = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        assert!(
            service
                .refresh(scope("a"), move || async move {
                    signal.notify_one();
                    std::future::pending().await
                })
                .await
        );
        entered.notified().await;
        controller.begin_recording().await;
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), None);
        assert!(!service.refresh(scope("a"), || async { Ok(8.0) }).await);
        controller.end_recording().await;
        let mut updates = service.subscribe();
        assert!(service.refresh(scope("a"), || async { Ok(8.0) }).await);
        tokio::time::timeout(Duration::from_secs(2), updates.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(service.snapshot(&scope("a"), Instant::now()), Some(Ok(8.0)));
        controller.quiesce().await;
    }

    #[tokio::test]
    async fn recording_blocks_refresh_and_invalid_speed_has_short_ttl() {
        let controller = Arc::new(ProbeController::default());
        let service = ProbeService::new(controller.clone());
        controller.block_probes();
        assert!(!service.refresh(scope("a"), || async { Ok(1.0) }).await);
        controller.allow_probes();
        assert!(service.refresh(scope("a"), || async { Ok(f64::NAN) }).await);
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.snapshot(&scope("a"), Instant::now()).is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            service.snapshot(&scope("a"), Instant::now()),
            Some(Err(ProbeError::InvalidResponse))
        );
        assert_eq!(
            service.snapshot(&scope("a"), Instant::now() + Duration::from_secs(31)),
            None
        );
        assert!(!service.refresh(scope("a"), || async { Ok(1.0) }).await);
        controller.quiesce().await;
    }
}
