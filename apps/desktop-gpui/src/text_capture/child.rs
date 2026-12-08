//! Vision keeps a loaded text model in the process for the rest of its life
//! (+175 MB footprint measured on an M4), so every recognition, the warm-up
//! included, runs in a short-lived copy of Cap that prints its result and
//! exits. The copy is the same executable in the same bundle, so it shares the
//! app's compiled-model cache.

use std::path::Path;
use std::process::{Command, Stdio};

use super::format::Recognized;

pub const ARG: &str = "--cap-text-recognition";
const LANGUAGE_ARG: &str = "--language";
const BACKGROUND_ARG: &str = "--background";
const CODES_ONLY_ARG: &str = "--codes-only";

/// In the copy: recognise the image named after [`ARG`], print the result as
/// one JSON line and return the exit code. `None` in every other process.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let position = args.iter().position(|arg| arg == ARG)?;
    let Some(path) = args.get(position + 1) else {
        eprintln!("{ARG} needs an image path");
        return Some(2);
    };
    if args.iter().any(|arg| arg == BACKGROUND_ARG) {
        // SAFETY: sets this thread's own QoS class.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
        }
    }
    let language = args
        .iter()
        .position(|arg| arg == LANGUAGE_ARG)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str);
    let path = Path::new(path);
    let found = if args.iter().any(|arg| arg == CODES_ONLY_ARG) {
        super::engine::recognize_codes(path)
    } else {
        super::engine::recognize_file(path, language)
    };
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

pub fn recognize(path: &Path, language: Option<&str>, background: bool) -> Result<Recognized, String> {
    let mut command = command(path)?;
    if let Some(language) = language {
        command.arg(LANGUAGE_ARG).arg(language);
    }
    if background {
        command.arg(BACKGROUND_ARG);
    }
    run(command)
}

pub fn recognize_codes(path: &Path) -> Result<Recognized, String> {
    let mut command = command(path)?;
    command.arg(CODES_ONLY_ARG);
    run(command)
}

fn command(path: &Path) -> Result<Command, String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not find Cap to read the text: {error}"))?;
    let mut command = Command::new(exe);
    command.arg(ARG).arg(path);
    Ok(command)
}

fn run(mut command: Command) -> Result<Recognized, String> {
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("Could not start text recognition: {error}"))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            format!("Text recognition stopped ({})", output.status)
        } else {
            message
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .ok_or_else(|| "Text recognition returned nothing".to_string())?;
    serde_json::from_str(line).map_err(|error| format!("Could not read the recognised text: {error}"))
}
