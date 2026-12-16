use cidre::{arc, ns, sc};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const RETRY_DELAYS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(250),
    Duration::from_millis(1750),
];
const STABILITY_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub(super) enum TemporaryFailure {
    #[error("ScreenCaptureKit connection interrupted: {0}")]
    Connection(String),
    #[error("The selected display is unavailable")]
    DisplayUnavailable,
}

fn can_reconnect(domain: &str, code: ns::Integer) -> bool {
    matches!(
        code,
        sc::error::code::SYSTEM_STOPPED_STREAM
            | sc::error::code::FAILED_APPLICATION_CONNECTION_INTERRUPTED
            | sc::error::code::FAILED_APPLICATION_CONNECTION_INVALID
    ) && domain == sc::error::domain().to_string()
}

pub(super) fn interrupted(error: &ns::Error) -> bool {
    can_reconnect(&error.domain().to_string(), error.code())
}

pub(super) fn stream_error(error: arc::R<ns::Error>) -> anyhow::Error {
    if interrupted(&error) {
        TemporaryFailure::Connection(error.to_string()).into()
    } else {
        anyhow::anyhow!("{error}")
    }
}

pub(super) fn install<T>(
    active: &std::sync::Mutex<Option<T>>,
    stream: T,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) -> Result<(), T> {
    let Ok(mut active) = active.lock() else {
        return Err(stream);
    };
    if cancel.is_cancelled() || stop.is_cancelled() {
        return Err(stream);
    }
    *active = Some(stream);
    Ok(())
}

#[derive(Default)]
pub(super) struct RestartBudget {
    attempts: usize,
    last_success: Option<Instant>,
}

impl RestartBudget {
    fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        if let Some(start) = self.last_success.take()
            && now.saturating_duration_since(start) >= STABILITY_WINDOW
        {
            self.attempts = 0;
        }
        let delay = RETRY_DELAYS.get(self.attempts).copied()?;
        self.attempts += 1;
        Some(delay)
    }

    pub(super) async fn reconnect<T, F, Fut>(
        &mut self,
        cancel: &CancellationToken,
        stop: &CancellationToken,
        mut rebuild: F,
    ) -> anyhow::Result<Option<T>>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = anyhow::Result<Option<T>>>,
    {
        loop {
            let Some(delay) = self.next_delay(Instant::now()) else {
                anyhow::bail!("Screen capture repeatedly disconnected");
            };
            if !delay.is_zero() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Ok(None),
                    _ = stop.cancelled() => return Ok(None),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            if cancel.is_cancelled() || stop.is_cancelled() {
                return Ok(None);
            }
            match rebuild().await {
                Ok(Some(replacement)) => {
                    self.last_success = Some(Instant::now());
                    return Ok(Some(replacement));
                }
                Ok(None) => return Ok(None),
                Err(_) if cancel.is_cancelled() || stop.is_cancelled() => return Ok(None),
                Err(error)
                    if error.is::<TemporaryFailure>() && self.attempts < RETRY_DELAYS.len() =>
                {
                    tracing::warn!(attempt = self.attempts, %error, "Retrying interrupted screen capture");
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_during_start_returns_the_late_stream_for_cleanup() {
        let active = std::sync::Mutex::new(None);
        let cancel = CancellationToken::new();
        let stop = CancellationToken::new();
        assert_eq!(install(&active, 1, &cancel, &stop), Ok(()));
        cancel.cancel();
        assert_eq!(install(&active, 2, &cancel, &stop), Err(2));
        assert_eq!(*active.lock().unwrap(), Some(1));
    }

    #[test]
    fn only_system_and_connection_interruptions_can_reconnect() {
        let domain = sc::error::domain().to_string();
        for code in [-3821, -3804, -3805] {
            assert!(can_reconnect(&domain, code));
            assert!(!can_reconnect("NSCocoaErrorDomain", code));
        }
        for code in [-3817, -3815, -3801, -3803, -3811, -3802] {
            assert!(!can_reconnect(&domain, code));
        }
    }

    #[test]
    fn rapid_failures_back_off_and_only_a_stable_stream_resets_the_budget() {
        let mut budget = RestartBudget::default();
        let start = Instant::now();
        assert_eq!(budget.next_delay(start), Some(Duration::ZERO));
        budget.last_success = Some(start);
        assert_eq!(budget.next_delay(start), Some(Duration::from_millis(250)));
        assert_eq!(budget.next_delay(start), Some(Duration::from_millis(1750)));
        assert_eq!(budget.next_delay(start + STABILITY_WINDOW), None);
        budget.last_success = Some(start);
        assert_eq!(
            budget.next_delay(start + STABILITY_WINDOW),
            Some(Duration::ZERO)
        );
    }

    #[tokio::test]
    async fn temporary_failure_rebuilds_once_more_but_denial_does_not() {
        let mut attempts = 0;
        let result = RestartBudget::default()
            .reconnect(&CancellationToken::new(), &CancellationToken::new(), || {
                attempts += 1;
                std::future::ready(if attempts == 1 {
                    Err(TemporaryFailure::DisplayUnavailable.into())
                } else {
                    Ok(Some(7))
                })
            })
            .await
            .unwrap();
        assert_eq!(result, Some(7));
        assert_eq!(attempts, 2);

        let mut attempts = 0;
        let denied = RestartBudget::default()
            .reconnect(&CancellationToken::new(), &CancellationToken::new(), || {
                attempts += 1;
                std::future::ready(Err::<Option<()>, _>(anyhow::anyhow!("permission denied")))
            })
            .await;
        assert!(denied.is_err());
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn stop_cancels_a_pending_retry() {
        let cancel = CancellationToken::new();
        let stop = CancellationToken::new();
        let mut attempts = 0;
        let result = RestartBudget::default()
            .reconnect(&cancel, &stop, || {
                attempts += 1;
                stop.cancel();
                std::future::ready(Err::<Option<()>, _>(
                    TemporaryFailure::DisplayUnavailable.into(),
                ))
            })
            .await
            .unwrap();
        assert_eq!(result, None);
        assert_eq!(attempts, 1);
    }
}
