use super::policy::{ProbeLease, ProbeLifecycle};
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

#[derive(Default)]
pub struct ProbeController {
    pub(super) lifecycle: Arc<ProbeLifecycle>,
    task: Mutex<Option<JoinHandle<()>>>,
}

struct Completion {
    lifecycle: Arc<ProbeLifecycle>,
    lease: ProbeLease,
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.lifecycle.finish_probe(&self.lease);
    }
}

impl ProbeController {
    pub async fn start_probe<F, Fut>(&self, build: F) -> bool
    where
        F: FnOnce(ProbeLease) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut task = self.task.lock().await;
        let Some(lease) = self.lifecycle.begin_probe() else {
            return false;
        };
        let completion = Completion {
            lifecycle: self.lifecycle.clone(),
            lease: lease.clone(),
        };
        *task = Some(tokio::spawn(async move {
            let _completion = completion;
            build(lease).await;
        }));
        true
    }

    pub async fn begin_recording(&self) {
        self.block_probes();
        self.quiesce().await;
    }

    pub fn block_probes(&self) {
        self.lifecycle.begin_recording();
    }

    pub fn allow_probes(&self) {
        self.lifecycle.end_recording();
    }

    pub fn cancel_probe(&self) {
        self.lifecycle.cancel_probe();
        if let Ok(task) = self.task.try_lock()
            && let Some(task) = task.as_ref()
        {
            task.abort();
        }
    }

    pub async fn quiesce(&self) {
        let mut task = self.task.lock().await;
        if let Some(task) = task.take() {
            task.abort();
            let _ = task.await;
        }
    }

    pub async fn end_recording(&self) {
        let _task = self.task.lock().await;
        self.lifecycle.end_recording();
    }
}

impl Drop for ProbeController {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

    struct Dropped(Arc<AtomicBool>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[tokio::test]
    async fn recording_barrier_waits_for_probe_future_to_drop() {
        let controller = ProbeController::default();
        let entered = Arc::new(Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let probe_entered = entered.clone();
        let probe_dropped = dropped.clone();
        assert!(
            controller
                .start_probe(move |_| async move {
                    let _drop = Dropped(probe_dropped);
                    probe_entered.notify_one();
                    std::future::pending::<()>().await;
                })
                .await
        );
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        controller.begin_recording().await;
        assert!(dropped.load(Ordering::Acquire));
        assert!(!controller.start_probe(|_| async {}).await);
        controller.end_recording().await;
        assert!(controller.start_probe(|_| async {}).await);
    }

    #[tokio::test]
    async fn controller_drop_aborts_the_owned_task() {
        let controller = ProbeController::default();
        let entered = Arc::new(Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let probe_entered = entered.clone();
        let probe_dropped = dropped.clone();
        assert!(
            controller
                .start_probe(move |_| async move {
                    let _drop = Dropped(probe_dropped);
                    probe_entered.notify_one();
                    std::future::pending::<()>().await;
                })
                .await
        );
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        drop(controller);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dropped.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn delayed_quiescence_does_not_reblock_a_cancelled_recording() {
        let controller = ProbeController::default();
        controller.block_probes();
        assert!(!controller.start_probe(|_| async {}).await);
        controller.allow_probes();
        controller.quiesce().await;
        assert!(controller.start_probe(|_| async {}).await);
        controller.begin_recording().await;
    }
}
