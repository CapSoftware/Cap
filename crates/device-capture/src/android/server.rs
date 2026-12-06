use std::time::Duration;

use super::{AndroidError, SessionOptions, adb};

pub const SERVER_VERSION: &str = "5.0.1";
pub(crate) const SERVER_SHA256: &str =
    "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536";
pub(crate) static SERVER_JAR: &[u8] = include_bytes!("../../assets/scrcpy-server");

pub(crate) const REMOTE_PATH: &str = "/data/local/tmp/cap-device-server.jar";
const REMOTE_MARKER: &str = "/data/local/tmp/cap-device-server.sha256";
pub(crate) const PID_PREFIX: &str = "cap-server-pid:";
const ANDROID_13: u32 = 33;
// Encoders measured so far turn this interval into a frame count at the server's
// nominal 60 fps, so 0.5 s gives one keyframe every 30 frames: about 1 s at 30 fps.
const KEYFRAME_INTERVAL_S: &str = "0.5";
const PUSH_TIMEOUT: Duration = Duration::from_secs(30);
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn socket_name(scid: u32) -> String {
    format!("scrcpy_{scid:08x}")
}

pub(crate) fn server_args(scid: u32, sdk: Option<u32>, options: &SessionOptions) -> Vec<String> {
    let mut args = vec![
        SERVER_VERSION.to_string(),
        format!("scid={scid:08x}"),
        "log_level=info".into(),
        "video=true".into(),
        "video_codec=h264".into(),
        format!("audio={}", options.audio),
    ];
    if options.audio {
        args.push("audio_codec=raw".into());
        if sdk.is_some_and(|sdk| sdk >= ANDROID_13) {
            args.push("audio_source=playback".into());
            args.push("audio_dup=true".into());
        } else {
            args.push("audio_source=output".into());
        }
    }
    args.push(format!("max_size={}", options.max_size));
    if options.max_fps > 0 {
        args.push(format!("max_fps={}", options.max_fps));
    }
    args.extend([
        format!("video_bit_rate={}", options.video_bit_rate),
        format!("video_codec_options=i-frame-interval:float={KEYFRAME_INTERVAL_S}"),
        "capture_orientation=@".into(),
        "control=true".into(),
        "tunnel_forward=true".into(),
        "send_device_meta=true".into(),
        "send_frame_meta=true".into(),
        "send_dummy_byte=true".into(),
        "send_stream_meta=true".into(),
        "stay_awake=true".into(),
        "cleanup=true".into(),
        "power_off_on_close=false".into(),
        "clipboard_autosync=false".into(),
        "show_touches=false".into(),
    ]);
    args
}

// The server unlinks its own classpath jar at startup when cleanup is on, so each
// session runs from a copy and the pushed jar survives for the next session.
pub(crate) fn server_command(scid: u32, args: &[String]) -> String {
    format!(
        "J=/data/local/tmp/cap-device-server-{scid:08x}.jar; cp {REMOTE_PATH} $J || exit 1; export CLASSPATH=$J; echo {PID_PREFIX}$$; exec app_process / com.genymobile.scrcpy.Server {}",
        args.join(" ")
    )
}

/// Removes the server from the phone once a session is over, so nothing Cap
/// put there stays behind.
pub(crate) fn remove_pushed(serial: &str) {
    if let Err(err) = adb::shell(
        serial,
        &format!("rm -f {REMOTE_PATH} {REMOTE_MARKER}"),
        SHELL_TIMEOUT,
    ) {
        tracing::debug!(%err, "could not remove the capture server from the device");
    }
}

pub(crate) fn ensure_pushed(serial: &str) -> Result<(), AndroidError> {
    let check = adb::shell(
        serial,
        &format!("cat {REMOTE_MARKER} 2>/dev/null; echo; stat -c %s {REMOTE_PATH} 2>/dev/null"),
        SHELL_TIMEOUT,
    )?;
    if is_current(&check) {
        return Ok(());
    }
    adb::push(serial, REMOTE_PATH, SERVER_JAR, PUSH_TIMEOUT)?;
    adb::shell(
        serial,
        &format!("echo {SERVER_SHA256} > {REMOTE_MARKER}"),
        SHELL_TIMEOUT,
    )?;
    Ok(())
}

fn is_current(check_output: &str) -> bool {
    let mut lines = check_output.lines().map(str::trim);
    let marker = lines.next().unwrap_or_default();
    let size = lines
        .find(|line| !line.is_empty())
        .and_then(|line| line.parse::<usize>().ok());
    marker == SERVER_SHA256 && size == Some(SERVER_JAR.len())
}

pub(crate) fn classify_exit(output: &str) -> AndroidError {
    if let Some(line) = output
        .lines()
        .find(|line| line.contains("does not match the client"))
    {
        return AndroidError::ServerVersionMismatch(line.trim().to_string());
    }
    let tail: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(PID_PREFIX))
        .collect();
    let start = tail.len().saturating_sub(6);
    let message = tail[start..].join(" | ");
    AndroidError::ServerStart(if message.is_empty() {
        "the capture server exited before streaming".into()
    } else {
        message
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn options(audio: bool) -> SessionOptions {
        SessionOptions {
            max_size: 1920,
            max_fps: 60,
            video_bit_rate: 12_000_000,
            audio,
        }
    }

    #[test]
    fn embedded_server_matches_the_pinned_hash() {
        let digest = Sha256::digest(SERVER_JAR);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, SERVER_SHA256);
    }

    #[test]
    fn args_for_android_14_keep_audio_on_the_phone() {
        let args = server_args(0x1234_abcd, Some(34), &options(true));
        assert_eq!(args[0], "5.0.1");
        assert_eq!(args[1], "scid=1234abcd");
        for expected in [
            "video_codec=h264",
            "audio=true",
            "audio_codec=raw",
            "audio_source=playback",
            "audio_dup=true",
            "max_size=1920",
            "max_fps=60",
            "video_bit_rate=12000000",
            "video_codec_options=i-frame-interval:float=0.5",
            "capture_orientation=@",
            "control=true",
            "tunnel_forward=true",
            "send_device_meta=true",
            "send_frame_meta=true",
            "send_dummy_byte=true",
            "stay_awake=true",
            "cleanup=true",
            "power_off_on_close=false",
            "clipboard_autosync=false",
            "show_touches=false",
        ] {
            assert!(args.iter().any(|a| a == expected), "missing {expected}");
        }
        assert!(args.iter().all(|a| a.contains('=') || a == SERVER_VERSION));
    }

    #[test]
    fn args_before_android_13_use_the_output_source() {
        let args = server_args(1, Some(30), &options(true));
        assert!(args.iter().any(|a| a == "audio_source=output"));
        assert!(!args.iter().any(|a| a.starts_with("audio_dup")));
        let unknown = server_args(1, None, &options(true));
        assert!(unknown.iter().any(|a| a == "audio_source=output"));
    }

    #[test]
    fn args_without_audio_or_fps_cap() {
        let mut opts = options(false);
        opts.max_fps = 0;
        let args = server_args(7, Some(34), &opts);
        assert!(args.iter().any(|a| a == "audio=false"));
        assert!(!args.iter().any(|a| a.starts_with("audio_codec")));
        assert!(!args.iter().any(|a| a.starts_with("audio_source")));
        assert!(!args.iter().any(|a| a.starts_with("max_fps")));
        assert_eq!(args[1], "scid=00000007");
        assert_eq!(socket_name(7), "scrcpy_00000007");
    }

    #[test]
    fn command_execs_app_process_with_the_jar() {
        let command = server_command(7, &server_args(7, Some(34), &options(false)));
        assert!(command.starts_with(
            "J=/data/local/tmp/cap-device-server-00000007.jar; cp /data/local/tmp/cap-device-server.jar $J || exit 1; export CLASSPATH=$J; echo cap-server-pid:$$; exec app_process / com.genymobile.scrcpy.Server 5.0.1 scid=00000007 "
        ));
    }

    #[test]
    fn push_is_skipped_only_for_the_same_build() {
        let len = SERVER_JAR.len();
        assert!(is_current(&format!("{SERVER_SHA256}\n{len}\n")));
        assert!(is_current(&format!("{SERVER_SHA256}\r\n\r\n{len}\r\n")));
        assert!(!is_current(&format!("{SERVER_SHA256}\n{}\n", len - 1)));
        assert!(!is_current(&format!("deadbeef\n{len}\n")));
        assert!(!is_current("\n"));
    }

    #[test]
    fn classifies_server_exits() {
        let mismatch = "cap-server-pid:123\n[server] ERROR: Exception on thread main\njava.lang.IllegalArgumentException: The server version (5.0.1) does not match the client (5.0)\n";
        assert!(matches!(
            classify_exit(mismatch),
            AndroidError::ServerVersionMismatch(line) if line.contains("(5.0)")
        ));
        assert!(matches!(
            classify_exit("cap-server-pid:1\nAborted\n"),
            AndroidError::ServerStart(message) if message == "Aborted"
        ));
        assert!(matches!(
            classify_exit(""),
            AndroidError::ServerStart(message) if message.contains("exited")
        ));
    }
}
