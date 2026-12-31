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
    let mut command = command(path)?;
    command.arg("--downloaded-reader");
    run(command, Duration::from_secs(3))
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
