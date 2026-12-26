//! Vision keeps a loaded text model in the process for the rest of its life
//! (+175 MB footprint measured on an M4), so every recognition, the warm-up
//! included, runs in a short-lived copy of Cap that prints its result and
//! exits. The copy is the same executable in the same bundle, so it shares the
//! app's compiled-model cache.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::format::Recognized;

pub const ARG: &str = "--cap-text-recognition";
const LANGUAGE_ARG: &str = "--language";
const BACKGROUND_ARG: &str = "--background";
const MANAGED_ARG: &str = "--parent-pipe";
const LIVE_TEXT_ARG: &str = "--live-text";
const CODES_ONLY_ARG: &str = "--codes-only";
pub(super) const VISION_TIMEOUT: Duration = Duration::from_secs(90);
const CODES_TIMEOUT: Duration = Duration::from_secs(4);

/// In the copy: recognise the image named after [`ARG`], print the result as
/// one JSON line and return the exit code. `None` in every other process.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let position = args.iter().position(|arg| arg == ARG)?;
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if args.get(position + 1).map(String::as_str) == Some(downloaded_daemon::DAEMON_ARG) {
        return Some(downloaded_daemon::run_from_args(&args[position + 2..]));
    }
    let Some(path) = args.get(position + 1) else {
        eprintln!("{ARG} needs an image path");
        return Some(2);
    };
    if args.iter().any(|arg| arg == MANAGED_ARG)
        && let Err(error) = watch_parent(io::stdin(), || std::process::exit(1))
    {
        eprintln!("Could not monitor the recognition request: {error}");
        return Some(1);
    }
    if args.iter().any(|arg| arg == BACKGROUND_ARG) {
        // SAFETY: sets this thread's own QoS class.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0);
        }
    }
    let language = args
        .iter()
        .position(|arg| arg == LANGUAGE_ARG)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str);
    let path = Path::new(path);
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if args
        .iter()
        .skip(position + 2)
        .any(|arg| arg == "--downloaded-reader")
    {
        return report(super::offline::recognize(
            path,
            &super::model_files::model_dir(),
        ));
    }
    let found = if args.iter().any(|arg| arg == LIVE_TEXT_ARG) {
        super::live_text::read_with_timeout(path, language, super::live_text::HELPER_TIMEOUT)
            .ok_or_else(|| "Live Text did not answer".to_string())
    } else if args.iter().any(|arg| arg == CODES_ONLY_ARG) {
        super::engine::recognize_codes(path)
    } else {
        super::engine::recognize_file(path, language)
    };
    report(found)
}

fn report(found: Result<Recognized, String>) -> Option<i32> {
    match found {
        Ok(found) => match serde_json::to_string(&found) {
            Ok(json) => {
                println!("{json}");
                Some(0)
            }
            Err(error) => {
                eprintln!("Could not encode the recognised text: {error}");
                Some(1)
            }
        },
        Err(error) => {
            eprintln!("{error}");
            Some(1)
        }
    }
}

// The parent owns the only writer. Closing it also cancels a background
// compile when a recording starts, even if Vision is blocked inside macOS.
fn watch_parent(
    mut parent: impl Read + Send + 'static,
    stop: impl FnOnce() + Send + 'static,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("text-capture-parent".into())
        .spawn(move || {
            let _ = parent.read_exact(&mut [0_u8]);
            stop();
        })?;
    Ok(())
}

pub(super) enum Parent {
    Foreground(io::PipeReader),
    Background(io::PipeReader),
}

pub(super) fn recognize(
    path: &Path,
    language: Option<&str>,
    parent: Option<Parent>,
    limit: Duration,
) -> Result<Recognized, String> {
    let mut command = command(path)?;
    if let Some(language) = language {
        command.arg(LANGUAGE_ARG).arg(language);
    }
    if let Some(parent) = parent {
        let cancel = match parent {
            Parent::Foreground(reader) => reader,
            Parent::Background(reader) => {
                command.arg(BACKGROUND_ARG);
                reader
            }
        };
        command.stdin(cancel);
    }
    run(command, limit)
}

pub fn live_text(path: &Path, language: Option<&str>) -> Option<Recognized> {
    let mut command = command(path).ok()?;
    command.arg(LIVE_TEXT_ARG);
    if let Some(language) = language {
        command.arg(LANGUAGE_ARG).arg(language);
    }
    let started = Instant::now();
    let timeout = super::live_text::HELPER_TIMEOUT + Duration::from_millis(600);
    let found = run(command, timeout).ok();
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        read = found.is_some(),
        "text capture live text helper"
    );
    found
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) fn downloaded(path: &Path) -> Result<Recognized, String> {
    downloaded_daemon::recognize(path)
}

pub fn recognize_codes(path: &Path) -> Result<Recognized, String> {
    let mut command = command(path)?;
    command.arg(CODES_ONLY_ARG);
    run(command, CODES_TIMEOUT)
}

fn command(path: &Path) -> Result<Command, String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not find Cap to read the text: {error}"))?;
    let mut command = Command::new(exe);
    command
        .arg(ARG)
        .arg(path)
        .arg(MANAGED_ARG)
        .stdin(Stdio::piped());
    Ok(command)
}

fn run(command: Command, timeout: Duration) -> Result<Recognized, String> {
    let output = bounded_output(command, timeout).map_err(|error| match error.kind() {
        io::ErrorKind::TimedOut => format!("Text recognition timed out after {timeout:?}"),
        _ => format!("Could not start text recognition: {error}"),
    })?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            format!("Text recognition stopped ({})", output.status)
        } else {
            message
        });
    }
    decode(&output.stdout)
}

fn drain_pipe(
    mut pipe: impl Read + Send + 'static,
) -> io::Result<mpsc::Receiver<io::Result<Vec<u8>>>> {
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .name("text-capture-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe.read_to_end(&mut bytes).map(|_| bytes);
            let _ = send.send(result);
        })?;
    Ok(receive)
}

fn bounded_output(mut command: Command, timeout: Duration) -> io::Result<Output> {
    let started = Instant::now();
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = (|| {
        let stdout = drain_pipe(child.stdout.take().expect("piped helper output"))?;
        let stderr = drain_pipe(child.stderr.take().expect("piped helper errors"))?;
        let read = |pipe: mpsc::Receiver<io::Result<Vec<u8>>>| {
            pipe.recv_timeout(timeout.saturating_sub(started.elapsed()))
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => io::Error::from(io::ErrorKind::TimedOut),
                    mpsc::RecvTimeoutError::Disconnected => {
                        io::Error::other("Text recognition stopped")
                    }
                })?
        };
        let stdout = read(stdout)?;
        let stderr = read(stderr)?;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn decode(bytes: &[u8]) -> Result<Recognized, String> {
    let stdout = String::from_utf8_lossy(bytes);
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .ok_or_else(|| "Text recognition returned nothing".to_string())?;
    serde_json::from_str(line)
        .map_err(|error| format!("Could not read the recognised text: {error}"))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod downloaded_daemon {
    use std::fs::File;
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::fd::FromRawFd as _;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak, mpsc};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use super::{ARG, MANAGED_ARG, Recognized};

    pub(super) const DAEMON_ARG: &str = "--downloaded-reader-daemon";
    const IDLE_TIMEOUT_ARG: &str = "--idle-timeout-ms";
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
    const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
    const MAX_STDERR_TAIL: usize = 8 * 1024;

    #[derive(serde::Serialize, serde::Deserialize)]
    struct DaemonRequest {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<PathBuf>,
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    enum DaemonResponse {
        Ok(Recognized),
        Err(String),
    }

    enum TransportError {
        TimedOut,
        Broken(String),
    }

    static CLIENT: OnceLock<DownloadedClient> = OnceLock::new();

    pub(super) fn recognize(path: &Path) -> Result<Recognized, String> {
        CLIENT
            .get_or_init(|| DownloadedClient::new(REQUEST_TIMEOUT, Box::new(daemon_command)))
            .recognize(path, None)
    }

    fn daemon_command() -> Result<Command, String> {
        let exe = std::env::current_exe()
            .map_err(|error| format!("Could not find Cap to read the text: {error}"))?;
        let mut command = Command::new(exe);
        command.arg(ARG).arg(DAEMON_ARG).arg(MANAGED_ARG);
        Ok(command)
    }

    fn idle_timeout_from_args(args: &[String]) -> Duration {
        args.iter()
            .position(|arg| arg == IDLE_TIMEOUT_ARG)
            .and_then(|index| args.get(index + 1))
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_IDLE_TIMEOUT)
    }

    fn exit_on_parent_eof() {
        std::process::exit(1);
    }

    // Isolate the JSON-line response stream from any stdout writes inside ONNX Runtime or C libs.
    fn redirect_stdout_to_stderr() -> io::Result<File> {
        let fd = unsafe { libc::dup(libc::STDOUT_FILENO) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn run_from_args(args: &[String]) -> i32 {
        let idle = idle_timeout_from_args(args);
        let parent_pipe = args.iter().any(|arg| arg == MANAGED_ARG);
        let mut protocol_out = match redirect_stdout_to_stderr() {
            Ok(file) => file,
            Err(error) => {
                eprintln!("Could not prepare text recognition output: {error}");
                return 1;
            }
        };
        let code = {
            let mut engine = super::super::offline::OfflineEngine::new();
            serve_daemon(
                BufReader::new(io::stdin()),
                &mut protocol_out,
                idle,
                parent_pipe.then_some(exit_on_parent_eof),
                |path, dir| engine.recognize(path, dir),
            )
        };
        drop(protocol_out);
        code
    }

    fn serve_daemon<R, W, F>(
        input: R,
        mut output: W,
        idle: Duration,
        on_parent_eof_while_busy: Option<fn()>,
        mut recognize: F,
    ) -> i32
    where
        R: BufRead + Send + 'static,
        W: Write,
        F: FnMut(&Path, &Path) -> Result<Recognized, String>,
    {
        let in_flight = Arc::new(AtomicBool::new(false));
        let busy = Arc::clone(&in_flight);
        let (send, receive) = mpsc::channel::<io::Result<String>>();
        if let Err(error) = std::thread::Builder::new()
            .name("text-capture-daemon-in".into())
            .spawn(move || {
                let mut reader = input;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            if busy.load(Ordering::Acquire)
                                && let Some(stop) = on_parent_eof_while_busy
                            {
                                stop();
                            }
                            break;
                        }
                        Ok(_) => {
                            if send.send(Ok(line)).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = send.send(Err(error));
                            break;
                        }
                    }
                }
            })
        {
            eprintln!("Could not monitor the recognition requests: {error}");
            return 1;
        }

        loop {
            let line = match receive.recv_timeout(idle) {
                Ok(Ok(line)) => line,
                Ok(Err(error)) => {
                    eprintln!("Could not read the recognition request: {error}");
                    return 1;
                }
                Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                    return 0;
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<DaemonRequest>(trimmed) {
                Ok(request) => {
                    let dir = request
                        .dir
                        .unwrap_or_else(super::super::model_files::model_dir);
                    in_flight.store(true, Ordering::Release);
                    let result = recognize(&request.path, &dir);
                    in_flight.store(false, Ordering::Release);
                    match result {
                        Ok(found) => DaemonResponse::Ok(found),
                        Err(error) => DaemonResponse::Err(error),
                    }
                }
                Err(error) => DaemonResponse::Err(format!("Invalid recognition request: {error}")),
            };
            let mut encoded = match serde_json::to_string(&response) {
                Ok(json) => json,
                Err(error) => {
                    eprintln!("Could not encode the recognised text: {error}");
                    return 1;
                }
            };
            encoded.push('\n');
            if output.write_all(encoded.as_bytes()).is_err() || output.flush().is_err() {
                return 0;
            }
        }
    }

    const IDLE_EXIT_GRACE: Duration = Duration::from_millis(250);

    type CommandFactory = Box<dyn Fn() -> Result<Command, String> + Send + Sync>;

    struct ClientState {
        busy: bool,
        child: Option<WarmChild>,
    }

    struct ClientSlot {
        state: Mutex<ClientState>,
        available: Condvar,
    }

    impl ClientSlot {
        fn new() -> Self {
            Self {
                state: Mutex::new(ClientState {
                    busy: false,
                    child: None,
                }),
                available: Condvar::new(),
            }
        }
    }

    struct TurnGuard<'a> {
        slot: &'a ClientSlot,
    }

    impl Drop for TurnGuard<'_> {
        fn drop(&mut self) {
            let mut state = self
                .slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.busy = false;
            self.slot.available.notify_one();
        }
    }

    struct DownloadedClient {
        slot: Arc<ClientSlot>,
        timeout: Duration,
        spawn_cmd: CommandFactory,
    }

    impl Drop for DownloadedClient {
        fn drop(&mut self) {
            let child = self
                .slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .child
                .take();
            drop(child);
        }
    }

    impl DownloadedClient {
        fn new(timeout: Duration, spawn_cmd: CommandFactory) -> Self {
            Self {
                slot: Arc::new(ClientSlot::new()),
                timeout,
                spawn_cmd,
            }
        }

        fn acquire_turn(
            &self,
            deadline: Instant,
        ) -> Result<(TurnGuard<'_>, Option<WarmChild>), String> {
            let mut state = self
                .slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while state.busy {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(format!(
                        "Text recognition timed out after {:?}",
                        self.timeout
                    ));
                }
                let (guard, _) = self
                    .slot
                    .available
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state = guard;
            }
            state.busy = true;
            let child = state.child.take();
            Ok((TurnGuard { slot: &self.slot }, child))
        }

        fn store_child(&self, child: WarmChild) {
            let mut state = self
                .slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.child = Some(child);
        }

        fn recognize(&self, path: &Path, dir: Option<&Path>) -> Result<Recognized, String> {
            let deadline = Instant::now() + self.timeout;
            let (_turn, cached) = self.acquire_turn(deadline)?;
            let request = DaemonRequest {
                path: path.to_path_buf(),
                dir: dir.map(Path::to_path_buf),
            };
            if let Some(mut child) = cached {
                if child.is_alive() {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        child.terminate(true);
                        return Err(format!(
                            "Text recognition timed out after {:?}",
                            self.timeout
                        ));
                    }
                    match child.request(&request, remaining) {
                        Ok(result) => {
                            self.store_child(child);
                            return result;
                        }
                        Err(TransportError::TimedOut) => {
                            child.terminate(true);
                            return Err(format!(
                                "Text recognition timed out after {:?}",
                                self.timeout
                            ));
                        }
                        Err(TransportError::Broken(_)) => {
                            child.terminate(true);
                        }
                    }
                } else {
                    child.terminate(false);
                }
            }
            if deadline.saturating_duration_since(Instant::now()).is_zero() {
                return Err(format!(
                    "Text recognition timed out after {:?}",
                    self.timeout
                ));
            }
            let command = (self.spawn_cmd)()?;
            let mut child = WarmChild::spawn(command, Arc::downgrade(&self.slot))?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                child.terminate(true);
                return Err(format!(
                    "Text recognition timed out after {:?}",
                    self.timeout
                ));
            }
            match child.request(&request, remaining) {
                Ok(result) => {
                    self.store_child(child);
                    result
                }
                Err(TransportError::TimedOut) => {
                    child.terminate(true);
                    Err(format!(
                        "Text recognition timed out after {:?}",
                        self.timeout
                    ))
                }
                Err(TransportError::Broken(fallback)) => {
                    let stderr = child.terminate(true);
                    Err(if stderr.is_empty() { fallback } else { stderr })
                }
            }
        }

        #[cfg(test)]
        fn pid(&self) -> Option<u32> {
            self.slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .child
                .as_ref()
                .map(WarmChild::pid)
        }
    }

    struct WarmChild {
        child: Child,
        stdin: Option<ChildStdin>,
        responses: mpsc::Receiver<io::Result<String>>,
        stderr: Arc<Mutex<Vec<u8>>>,
        stdout_thread: Option<JoinHandle<()>>,
        stderr_thread: Option<JoinHandle<()>>,
        reaped: bool,
    }

    impl WarmChild {
        fn spawn(mut command: Command, slot: Weak<ClientSlot>) -> Result<Self, String> {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| format!("Could not start text recognition: {error}"))?;
            let pid = child.id();
            let stdin = child.stdin.take().expect("piped helper stdin");
            let stdout = child.stdout.take().expect("piped helper stdout");
            let stderr_pipe = child.stderr.take().expect("piped helper stderr");
            let stderr = Arc::new(Mutex::new(Vec::new()));
            let stderr_buf = Arc::clone(&stderr);

            let (send, responses) = mpsc::channel();
            let stdout_thread = match std::thread::Builder::new()
                .name("text-capture-daemon-out".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) => {
                                if send.send(Ok(line)).is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = send.send(Err(error));
                                break;
                            }
                        }
                    }
                    drop(send);
                    if let Some(slot) = slot.upgrade()
                        && let Ok(mut guard) = slot.state.try_lock()
                        && !guard.busy
                        && guard
                            .child
                            .as_ref()
                            .is_some_and(|cached| cached.pid() == pid)
                    {
                        let expired = guard.child.take();
                        drop(guard);
                        if let Some(expired) = expired {
                            expired.reap_after_eof();
                        }
                    }
                }) {
                Ok(handle) => handle,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "Could not monitor text recognition output: {error}"
                    ));
                }
            };

            let stderr_thread = match std::thread::Builder::new()
                .name("text-capture-daemon-err".into())
                .spawn(move || {
                    let mut reader = stderr_pipe;
                    let mut chunk = [0_u8; 2048];
                    loop {
                        match reader.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(count) => {
                                let mut buf = stderr_buf
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                buf.extend_from_slice(&chunk[..count]);
                                if buf.len() > MAX_STDERR_TAIL {
                                    let excess = buf.len() - MAX_STDERR_TAIL;
                                    buf.drain(..excess);
                                }
                            }
                        }
                    }
                }) {
                Ok(handle) => handle,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    return Err(format!(
                        "Could not monitor text recognition errors: {error}"
                    ));
                }
            };

            Ok(Self {
                child,
                stdin: Some(stdin),
                responses,
                stderr,
                stdout_thread: Some(stdout_thread),
                stderr_thread: Some(stderr_thread),
                reaped: false,
            })
        }

        fn pid(&self) -> u32 {
            self.child.id()
        }

        fn is_alive(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }

        fn request(
            &mut self,
            request: &DaemonRequest,
            timeout: Duration,
        ) -> Result<Result<Recognized, String>, TransportError> {
            let mut payload = serde_json::to_string(request)
                .map_err(|error| TransportError::Broken(format!("Invalid request: {error}")))?;
            payload.push('\n');
            let Some(stdin) = self.stdin.as_mut() else {
                return Err(TransportError::Broken("Text recognition stopped".into()));
            };
            if let Err(error) = stdin
                .write_all(payload.as_bytes())
                .and_then(|()| stdin.flush())
            {
                return Err(TransportError::Broken(format!(
                    "Could not send text recognition request: {error}"
                )));
            }
            match self.responses.recv_timeout(timeout) {
                Ok(Ok(line)) => {
                    self.stderr
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clear();
                    match serde_json::from_str::<DaemonResponse>(line.trim()) {
                        Ok(DaemonResponse::Ok(found)) => Ok(Ok(found)),
                        Ok(DaemonResponse::Err(message)) => Ok(Err(message)),
                        Err(error) => Err(TransportError::Broken(format!(
                            "Could not read the recognised text: {error}"
                        ))),
                    }
                }
                Ok(Err(error)) => Err(TransportError::Broken(format!(
                    "Could not read text recognition output: {error}"
                ))),
                Err(mpsc::RecvTimeoutError::Timeout) => Err(TransportError::TimedOut),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err(TransportError::Broken("Text recognition stopped".into()))
                }
            }
        }

        fn reap_after_eof(mut self) {
            self.stdin.take();
            let deadline = Instant::now() + IDLE_EXIT_GRACE;
            let exited = loop {
                match self.child.try_wait() {
                    Ok(Some(_)) | Err(_) => break true,
                    Ok(None) if Instant::now() >= deadline => break false,
                    Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            if !exited {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            join_if_other(self.stdout_thread.take());
            join_if_other(self.stderr_thread.take());
            self.reaped = true;
        }

        fn terminate(mut self, force: bool) -> String {
            self.stdin.take();
            if force {
                let _ = self.child.kill();
            }
            let _ = self.child.wait();
            join_if_other(self.stdout_thread.take());
            join_if_other(self.stderr_thread.take());
            self.reaped = true;
            let bytes = self
                .stderr
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            String::from_utf8_lossy(&bytes).trim().to_string()
        }
    }

    impl Drop for WarmChild {
        fn drop(&mut self) {
            if self.reaped {
                return;
            }
            self.stdin.take();
            if matches!(self.child.try_wait(), Ok(None)) {
                let _ = self.child.kill();
            }
            let _ = self.child.wait();
            join_if_other(self.stdout_thread.take());
            join_if_other(self.stderr_thread.take());
            self.reaped = true;
        }
    }

    fn join_if_other(handle: Option<JoinHandle<()>>) {
        if let Some(handle) = handle
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::AtomicUsize;
        use std::time::Instant;

        use super::*;
        use crate::text_capture::format::TextLine;

        fn recognized(text: &str) -> Recognized {
            Recognized {
                lines: vec![TextLine::new(text, 1., 2., 3., 4.)],
                codes: Vec::new(),
                transcript: false,
            }
        }

        /// Starting Python can take over a second on a busy runner.
        const HELPER_START: Duration = Duration::from_secs(30);

        fn python_helper_command(script: String) -> CommandFactory {
            Box::new(move || {
                let mut command = Command::new("/usr/bin/python3");
                command.args(["-u", "-c", &script]);
                Ok(command)
            })
        }

        #[test]
        fn daemon_serves_multiple_requests_and_exits_after_idle_timeout() {
            let (in_read, mut in_write) = io::pipe().unwrap();
            let (out_read, out_write) = io::pipe().unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let seen_calls = Arc::clone(&calls);
            let last_handled = Arc::new(Mutex::new(None::<Instant>));
            let seen_last = Arc::clone(&last_handled);

            let server = std::thread::spawn(move || {
                let code = serve_daemon(
                    BufReader::new(in_read),
                    out_write,
                    Duration::from_millis(150),
                    None,
                    move |path, dir| {
                        let count = seen_calls.fetch_add(1, Ordering::SeqCst) + 1;
                        *seen_last.lock().unwrap() = Some(Instant::now());
                        Ok(recognized(&format!(
                            "{}:{}:{count}",
                            path.display(),
                            dir.display()
                        )))
                    },
                );
                (code, Instant::now())
            });

            let mut out = BufReader::new(out_read);
            for idx in 1..=3 {
                let req = serde_json::to_string(&DaemonRequest {
                    path: PathBuf::from(format!("/img/{idx}.png")),
                    dir: Some(PathBuf::from("/models/a")),
                })
                .unwrap();
                writeln!(in_write, "{req}").unwrap();
                in_write.flush().unwrap();
                let mut line = String::new();
                out.read_line(&mut line).unwrap();
                let resp: DaemonResponse = serde_json::from_str(line.trim()).unwrap();
                match resp {
                    DaemonResponse::Ok(found) => {
                        assert_eq!(
                            found.lines[0].text,
                            format!("/img/{idx}.png:/models/a:{idx}")
                        );
                    }
                    DaemonResponse::Err(err) => panic!("unexpected error: {err}"),
                }
            }

            let (code, exited_at) = server.join().unwrap();
            let idle_elapsed =
                exited_at.saturating_duration_since(last_handled.lock().unwrap().unwrap());
            assert_eq!(code, 0);
            assert!(idle_elapsed >= Duration::from_millis(140));
            assert!(idle_elapsed < Duration::from_secs(3));
            assert_eq!(calls.load(Ordering::SeqCst), 3);
            drop(in_write);
        }

        #[test]
        fn daemon_exits_immediately_when_parent_drops_stdin_while_idle() {
            let (in_read, in_write) = io::pipe().unwrap();
            let (_out_read, out_write) = io::pipe().unwrap();

            let server = std::thread::spawn(move || {
                serve_daemon(
                    BufReader::new(in_read),
                    out_write,
                    Duration::from_secs(60),
                    None,
                    |_, _| Ok(Recognized::default()),
                )
            });

            let started = Instant::now();
            drop(in_write);
            assert_eq!(server.join().unwrap(), 0);
            assert!(started.elapsed() < Duration::from_secs(2));
        }

        #[test]
        fn daemon_notifies_parent_eof_when_dropped_mid_request() {
            static HIT_EOF: AtomicBool = AtomicBool::new(false);
            fn mark_eof() {
                HIT_EOF.store(true, Ordering::SeqCst);
            }

            HIT_EOF.store(false, Ordering::SeqCst);
            let (in_read, mut in_write) = io::pipe().unwrap();
            let (_out_read, out_write) = io::pipe().unwrap();
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();

            let server = std::thread::spawn(move || {
                serve_daemon(
                    BufReader::new(in_read),
                    out_write,
                    Duration::from_secs(60),
                    Some(mark_eof),
                    move |_, _| {
                        entered_tx.send(()).unwrap();
                        let _ = release_rx.recv_timeout(Duration::from_secs(2));
                        Ok(Recognized::default())
                    },
                )
            });

            let req = serde_json::to_string(&DaemonRequest {
                path: PathBuf::from("/img/slow.png"),
                dir: Some(PathBuf::from("/models")),
            })
            .unwrap();
            writeln!(in_write, "{req}").unwrap();
            in_write.flush().unwrap();
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            drop(in_write);

            let deadline = Instant::now() + Duration::from_secs(2);
            while !HIT_EOF.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(HIT_EOF.load(Ordering::SeqCst));
            let _ = release_tx.send(());
            assert_eq!(server.join().unwrap(), 0);
        }

        #[test]
        fn warm_client_reuses_same_pid_and_serializes_concurrent_callers() {
            let script = r#"
import json, os, sys
pid = os.getpid()
for line in sys.stdin:
    req = json.loads(line)
    resp = {"Ok": {"lines": [{"text": f"{pid}:{req['path']}", "x": 0.0, "y": 0.0, "width": 10.0, "height": 10.0}], "codes": [], "transcript": False}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#
            .to_string();
            let client = Arc::new(DownloadedClient::new(
                HELPER_START,
                python_helper_command(script),
            ));

            let first = client.recognize(Path::new("/a.png"), None).unwrap();
            let first_pid = client.pid().unwrap();
            assert_eq!(first.lines[0].text, format!("{first_pid}:/a.png"));

            let mut handles = Vec::new();
            for i in 0..4 {
                let c = Arc::clone(&client);
                handles.push(std::thread::spawn(move || {
                    let path = format!("/img/{i}.png");
                    let found = c.recognize(Path::new(&path), None).unwrap();
                    (path, found.lines[0].text.clone())
                }));
            }
            for handle in handles {
                let (path, text) = handle.join().unwrap();
                assert_eq!(text, format!("{first_pid}:{path}"));
            }
            assert_eq!(client.pid(), Some(first_pid));
        }

        #[test]
        fn warm_client_recovers_from_crash_and_stall_and_reaps_idle_exit() {
            let root = tempfile::tempdir().unwrap();
            let marker = root.path().join("crash-once");
            std::fs::write(&marker, b"1").unwrap();
            let script = format!(
                r#"
import json, os, sys, time
marker = {marker:?}
pid = os.getpid()
count = 0
for line in sys.stdin:
    req = json.loads(line)
    count += 1
    p = req["path"]
    if p == "/stall.png":
        time.sleep(60)
    if p == "/crash.png" and os.path.exists(marker):
        os.remove(marker)
        sys.stderr.write("boom\n")
        sys.stderr.flush()
        sys.exit(1)
    if p == "/invalid-model.png":
        resp = {{"Err": "Invalid model: damaged"}}
    else:
        resp = {{"Ok": {{"lines": [{{"text": f"{{pid}}:{{p}}:{{count}}", "x": 0.0, "y": 0.0, "width": 10.0, "height": 10.0}}], "codes": [], "transcript": False}}}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
                marker = marker.to_string_lossy()
            );
            let mut client = DownloadedClient::new(HELPER_START, python_helper_command(script));

            let first = client.recognize(Path::new("/one.png"), None).unwrap();
            let pid1 = client.pid().unwrap();
            assert_eq!(first.lines[0].text, format!("{pid1}:/one.png:1"));

            let err = client
                .recognize(Path::new("/invalid-model.png"), None)
                .unwrap_err();
            assert!(err.contains("Invalid model: "), "{err}");
            assert_eq!(client.pid(), Some(pid1));

            let recovered = client.recognize(Path::new("/crash.png"), None).unwrap();
            let pid2 = client.pid().unwrap();
            assert_ne!(pid2, pid1);
            assert_eq!(recovered.lines[0].text, format!("{pid2}:/crash.png:1"));

            client.timeout = Duration::from_millis(50);
            let timed_out = client.recognize(Path::new("/stall.png"), None).unwrap_err();
            client.timeout = HELPER_START;
            assert!(
                timed_out.starts_with("Text recognition timed out"),
                "{timed_out}"
            );
            assert_eq!(client.pid(), None);

            let after_stall = client.recognize(Path::new("/two.png"), None).unwrap();
            let pid3 = client.pid().unwrap();
            assert_ne!(pid3, pid2);
            assert_eq!(after_stall.lines[0].text, format!("{pid3}:/two.png:1"));
        }

        #[test]
        fn warm_client_proactively_reaps_idle_exited_helper() {
            let script = r#"
import json, os, select, sys
while True:
    ready, _, _ = select.select([sys.stdin], [], [], 0.5)
    if not ready:
        sys.exit(0)
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    resp = {"Ok": {"lines": [{"text": str(os.getpid()), "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}], "codes": [], "transcript": False}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#
            .to_string();
            let client = DownloadedClient::new(HELPER_START, python_helper_command(script));
            // The helper reports its own PID, because it may already have
            // exited by the time the client could be asked for it.
            let helper_pid = |path: &str| {
                let found = client.recognize(Path::new(path), None).unwrap();
                found.lines[0].text.clone()
            };
            let first = helper_pid("/a.png");
            let deadline = Instant::now() + HELPER_START;
            while client.pid().is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(client.pid(), None);
            assert_ne!(helper_pid("/b.png"), first);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_read_stops_when_its_owner_drops_the_pipe() {
        let (reader, writer) = io::pipe().unwrap();
        let (stop, stopped) = mpsc::channel();
        watch_parent(reader, move || stop.send(()).unwrap()).unwrap();
        assert_eq!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(writer);
        stopped.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn a_recording_can_cancel_layout_before_the_child_has_started() {
        let (reader, writer) = io::pipe().unwrap();
        drop(writer);
        let (stop, stopped) = mpsc::channel();
        watch_parent(reader, move || stop.send(()).unwrap()).unwrap();
        stopped.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn a_stalled_text_recognition_helper_is_reaped() {
        let mut command = Command::new("/bin/sleep");
        command.arg("10");
        let started = Instant::now();
        let error = bounded_output(command, Duration::from_millis(60)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_large_transcript_does_not_fill_the_helper_pipe() {
        let mut command = Command::new("/usr/bin/head");
        command.args(["-c", "262144", "/dev/zero"]);
        let output = bounded_output(command, Duration::from_secs(5)).unwrap();
        assert_eq!(output.stdout.len(), 262144);
    }

    #[test]
    fn recognition_keeps_the_helpers_error_even_when_its_pipe_fills() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "/usr/bin/head -c 262144 /dev/zero >&2; echo 'vision failed' >&2; exit 1",
        ]);
        let error = run(command, CODES_TIMEOUT).unwrap_err();
        assert!(error.ends_with("vision failed"));
        assert!(error.len() > 262144);
    }
}
