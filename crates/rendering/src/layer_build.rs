use std::{
    sync::Mutex,
    thread::{Scope, ScopedJoinHandle},
};

static GL_CONTEXT: Mutex<()> = Mutex::new(());

fn is_gl(device: &wgpu::Device) -> bool {
    #[cfg(target_os = "linux")]
    unsafe {
        device.as_hal::<wgpu_hal::api::Gles, _, _>(|raw| raw.is_some())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device;
        false
    }
}

#[derive(Clone, Copy)]
pub(super) struct GlContextLock(Option<&'static Mutex<()>>);

impl GlContextLock {
    pub(super) fn for_device(device: &wgpu::Device) -> Self {
        Self(is_gl(device).then_some(&GL_CONTEXT))
    }

    #[cfg(test)]
    pub(super) fn for_test(mutex: &'static Mutex<()>) -> Self {
        Self(Some(mutex))
    }

    pub(super) fn is_gl(self) -> bool {
        self.0.is_some()
    }

    pub(super) fn lock(self) -> Option<std::sync::MutexGuard<'static, ()>> {
        self.0.map(|mutex| {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
    }

    pub(super) fn try_lock(self) -> Option<std::sync::MutexGuard<'static, ()>> {
        match self.0?.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    pub(super) fn wait_for_mask(
        self,
        guard: &mut Option<std::sync::MutexGuard<'static, ()>>,
        ready: &dyn Fn() -> bool,
        mut poll: impl FnMut() -> Result<wgpu::PollStatus, wgpu::PollError>,
    ) -> Result<wgpu::PollStatus, wgpu::PollError> {
        use std::time::{Duration, Instant};

        // Match wgpu-core's CLEANUP_WAIT_MS without making a native fence wait
        // while the process-wide GL context is reserved.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(60) {
            let status = poll()?;
            if ready() {
                return Ok(status);
            }
            drop(guard.take());
            std::thread::sleep(Duration::from_millis(1));
            *guard = self.lock();
        }
        Err(wgpu::PollError::Timeout)
    }

    // Frame preparation interleaves GPU uploads with async image loads. Release
    // the context on every Pending so another renderer can make progress.
    pub(super) async fn guard_polls<F: Future>(self, future: F) -> F::Output {
        if self.0.is_none() {
            return future.await;
        }
        let mut future = std::pin::pin!(future);
        std::future::poll_fn(|cx| {
            let _guard = self.lock();
            future.as_mut().poll(cx)
        })
        .await
    }
}

pub(super) fn with_layer_scope<'env, T>(
    device: &wgpu::Device,
    build: impl for<'scope> FnOnce(LayerScope<'scope, 'env>) -> T,
) -> T {
    build_layers_with_inline(
        GlContextLock::for_device(device),
        crate::pipeline_cache::core_layers_warm(device),
        build,
    )
}

#[cfg(test)]
fn build_layers<'env, T>(
    context: GlContextLock,
    build: impl for<'scope> FnOnce(LayerScope<'scope, 'env>) -> T,
) -> T {
    build_layers_with_inline(context, false, build)
}

fn build_layers_with_inline<'env, T>(
    context: GlContextLock,
    inline: bool,
    build: impl for<'scope> FnOnce(LayerScope<'scope, 'env>) -> T,
) -> T {
    // Both shader compilation and the preparing preview's first draw can hold
    // the shared EGL context past wgpu's one-second timeout.
    let _guard = context.lock();
    let inline = context.is_gl() || inline;
    std::thread::scope(|scope| build(LayerScope { scope, inline }))
}

pub(super) struct LayerScope<'scope, 'env> {
    scope: &'scope Scope<'scope, 'env>,
    inline: bool,
}

pub(super) enum LayerTask<'scope, T> {
    Inline(Box<T>),
    Worker(ScopedJoinHandle<'scope, T>),
}

impl<'scope> LayerScope<'scope, '_> {
    pub(super) fn spawn<T: Send + 'scope>(
        &self,
        build: impl FnOnce() -> T + Send + 'scope,
    ) -> LayerTask<'scope, T> {
        if self.inline {
            LayerTask::Inline(Box::new(build()))
        } else {
            LayerTask::Worker(self.scope.spawn(build))
        }
    }
}

pub(super) fn join_layer<T>(task: LayerTask<'_, T>) -> T {
    match task {
        LayerTask::Inline(layer) => *layer,
        LayerTask::Worker(handle) => handle
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn gl_builds_layers_on_the_calling_thread_under_the_shared_lock() {
        let caller = thread::current().id();
        build_layers(GlContextLock(Some(&GL_CONTEXT)), |scope| {
            let task = scope.spawn(|| {
                assert!(matches!(
                    GL_CONTEXT.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                thread::current().id()
            });
            assert_eq!(join_layer(task), caller);
        });
    }

    #[test]
    fn frame_setup_releases_the_context_between_polls() {
        use std::task::{Context, Poll, Waker};

        static CONTEXT: Mutex<()> = Mutex::new(());
        let context = GlContextLock(Some(&CONTEXT));
        let mut first = true;
        let setup = std::future::poll_fn(|_| {
            assert!(matches!(
                CONTEXT.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            if std::mem::take(&mut first) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        });
        let mut setup = std::pin::pin!(context.guard_polls(setup));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(setup.as_mut().poll(&mut cx).is_pending());
        assert!(CONTEXT.try_lock().is_ok());
        assert!(setup.as_mut().poll(&mut cx).is_ready());
        assert!(CONTEXT.try_lock().is_ok());
    }

    #[test]
    fn mask_polling_allows_another_renderer_to_take_the_context() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static CONTEXT: Mutex<()> = Mutex::new(());
        let gl = GlContextLock(Some(&CONTEXT));
        let ready = AtomicBool::new(false);
        thread::scope(|scope| {
            let mut guard = gl.lock();
            scope.spawn(|| {
                let _guard = gl.lock();
                ready.store(true, Ordering::Release);
            });
            let mut polls = 0;
            gl.wait_for_mask(&mut guard, &|| ready.load(Ordering::Acquire), || {
                assert!(matches!(
                    CONTEXT.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                polls += 1;
                assert!(polls < 1000);
                Ok(wgpu::PollStatus::Poll)
            })
            .unwrap();
            assert!(polls >= 2);
            assert!(guard.is_some());
        });
    }

    #[test]
    fn other_backends_still_build_on_workers() {
        let caller = thread::current().id();
        build_layers(GlContextLock(None), |scope| {
            assert_ne!(join_layer(scope.spawn(|| thread::current().id())), caller);
        });
    }
}
