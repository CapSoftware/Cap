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

fn lock_context(gl: bool) -> Option<std::sync::MutexGuard<'static, ()>> {
    gl.then(|| {
        GL_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    })
}

pub(super) fn lock_for_readback(
    device: &wgpu::Device,
) -> Option<std::sync::MutexGuard<'static, ()>> {
    lock_context(is_gl(device))
}

pub(super) fn with_layer_scope<'env, T>(
    device: &wgpu::Device,
    build: impl for<'scope> FnOnce(LayerScope<'scope, 'env>) -> T,
) -> T {
    build_layers(is_gl(device), build)
}

fn build_layers<'env, T>(
    gl: bool,
    build: impl for<'scope> FnOnce(LayerScope<'scope, 'env>) -> T,
) -> T {
    // Both shader compilation and the preparing preview's first draw can hold
    // the shared EGL context past wgpu's one-second timeout.
    let _guard = lock_context(gl);
    std::thread::scope(|scope| build(LayerScope { scope, gl }))
}

pub(super) struct LayerScope<'scope, 'env> {
    scope: &'scope Scope<'scope, 'env>,
    gl: bool,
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
        if self.gl {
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
        build_layers(true, |scope| {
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
    fn other_backends_still_build_on_workers() {
        let caller = thread::current().id();
        build_layers(false, |scope| {
            assert_ne!(join_layer(scope.spawn(|| thread::current().id())), caller);
        });
    }
}
