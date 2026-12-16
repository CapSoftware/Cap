use parking_lot::{Condvar, Mutex};
use std::{
    io::{self, Write},
    os::windows::io::{AsHandle, AsRawHandle, OwnedHandle},
    process::{Child, ChildStdin},
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::Win32::{Foundation::HANDLE, System::Threading::TerminateProcess};

#[derive(Default)]
struct State {
    deadline: Option<Instant>,
    sleeping: bool,
    done: bool,
}

#[derive(Default)]
struct Monitor {
    state: Mutex<State>,
    changed: Condvar,
}

impl Monitor {
    fn watch(&self, process: OwnedHandle) {
        let mut state = self.state.lock();
        while !state.done {
            let Some(deadline) = state.deadline else {
                state.sleeping = true;
                self.changed.wait(&mut state);
                continue;
            };
            state.sleeping = false;
            if Instant::now() >= deadline {
                // Use a handle to the spawned writer even if its process ID has been reused.
                if let Err(error) =
                    unsafe { TerminateProcess(HANDLE(process.as_raw_handle()), 1067) }
                {
                    tracing::warn!(%error, "Failed to stop an unresponsive video writer");
                }
                break;
            }
            self.changed.wait_until(&mut state, deadline);
        }
    }
}

pub(super) struct WindowsPipe {
    stdin: ChildStdin,
    monitor: Arc<Monitor>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsPipe {
    pub(super) fn new(child: &Child, stdin: ChildStdin) -> io::Result<Self> {
        let handle = child.as_handle().try_clone_to_owned()?;
        let monitor = Arc::new(Monitor::default());
        let worker = Arc::clone(&monitor);
        let thread = std::thread::Builder::new()
            .name("cap-muxer-write-timeout".into())
            .spawn(move || worker.watch(handle))?;
        Ok(Self {
            stdin,
            monitor,
            thread: Some(thread),
        })
    }
}

impl Write for WindowsPipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        {
            let mut state = self.monitor.state.lock();
            state.deadline = Some(Instant::now() + Duration::from_secs(1));
            if state.sleeping {
                state.sleeping = false;
                self.monitor.changed.notify_one();
            }
        }
        let result = self.stdin.write(bytes);
        self.monitor.state.lock().deadline = None;
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdin.flush()
    }
}

impl Drop for WindowsPipe {
    fn drop(&mut self) {
        self.monitor.state.lock().done = true;
        self.monitor.changed.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn only_a_blocked_pipe_can_stop_the_writer() {
        if std::env::var_os("CAP_TEST_STALLED_WRITER").is_some() {
            std::thread::sleep(Duration::from_secs(15));
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "only_a_blocked_pipe_can_stop_the_writer",
                "--test-threads=1",
            ])
            .env("CAP_TEST_STALLED_WRITER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut pipe = WindowsPipe::new(&child, stdin).unwrap();
        pipe.write_all(&[1]).unwrap();
        std::thread::sleep(Duration::from_millis(1250));
        assert!(child.try_wait().unwrap().is_none());
        let start = Instant::now();
        let blocked = pipe.write_all(&vec![1; 2 * 1024 * 1024]);
        drop(pipe);
        let status = child.wait().unwrap();
        assert!(blocked.is_err());
        assert_eq!(status.code(), Some(1067));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
