use super::*;
use crate::i18n::{KEYS, LOCALE_ENV, Locale, init};

#[test]
fn english_messages_read_exactly_as_before() {
    for (english, translate) in EXACT {
        assert_eq!(translate(), *english);
        assert_eq!(localize(english), *english);
    }
    for wrapped in WRAPPED {
        let message = format!("{}disk full{}", wrapped.prefix, wrapped.suffix);
        assert_eq!((wrapped.translate)("disk full".into()), message);
        assert_eq!(localize(&message), message);
    }
    for permission in OSPermission::ALL {
        let message = permission.unavailable_message();
        assert_eq!(localize(&message), message);
    }
    // The engine's CLI wording never reaches the app; English gets the
    // desktop message too.
    assert_eq!(
        localize(SYSTEM_AUDIO_CHAIN),
        "Cap couldn't find a sound output to record system audio from. Turn off system audio, or check your sound settings, then try again."
    );
    for (english, shown) in LINUX_REPLACED {
        assert!(!shown().contains("--mic"), "{english}");
    }
}

/// What the main window showed for a Studio start with system audio and no
/// monitor source, on X11 at fa64e1392a.
const SYSTEM_AUDIO_CHAIN: &str = "studio recording actor: Linux system audio could not reach the output monitor: No PulseAudio/PipeWire monitor input was found for Linux system audio. Available input devices: [\"default\"]. Select a monitor source with --mic, or enable a monitor source in your audio server.";

#[test]
fn every_message_is_still_written_by_the_app() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let i18n = src.join("i18n");
    let mut sources = String::new();
    let mut pending = vec![src];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path != i18n {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                sources.push_str(&std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    for crate_source in [
        "../../crates/cli-install/src/lib.rs",
        "../../crates/recording/src/sources/screen_capture/linux.rs",
        "../../crates/utils/src/linux_package.rs",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(crate_source);
        sources.push_str(&std::fs::read_to_string(path).unwrap());
    }
    // A string literal split with a trailing backslash reads as one line, with
    // either line ending (Windows checkouts use CRLF).
    let sources = joined_string_continuations(&sources.replace("\r\n", "\n"));
    let texts = EXACT
        .iter()
        .chain(LINUX_REPLACED)
        .map(|(english, _)| *english)
        .chain(
            WRAPPED
                .iter()
                .flat_map(|wrapped| [wrapped.prefix, wrapped.suffix])
                .filter(|text| !text.is_empty()),
        );
    for text in texts {
        assert!(
            sources.contains(text),
            "no code writes {text:?} any more; update i18n::messages"
        );
    }
}

fn joined_string_continuations(source: &str) -> String {
    let mut joined = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find("\\\n") {
        joined.push_str(&rest[..at]);
        rest = rest[at + 2..].trim_start();
    }
    joined.push_str(rest);
    joined
}

#[test]
fn unknown_and_hostile_text_passes_through() {
    for message in [
        "",
        "encoder died",
        "DeviceNotFound",
        "camera init: DeviceNotFound",
        "Stop task failed: ",
        ". Cleanup is unconfirmed; retry Stop.",
    ] {
        assert_eq!(localize(message), message);
    }
    let deep = format!(
        "{}x{}",
        "Stop task failed: ".repeat(64),
        ". Use Stop if recording cannot continue safely.".repeat(64)
    );
    assert_eq!(localize(&deep), deep);
    let chained = format!(
        "{}Select the same display in the screen-sharing dialog as the recording area",
        "a: ".repeat(4096)
    );
    assert_eq!(localize(&chained), chained);
    let replaced = format!(
        "{}No PulseAudio/PipeWire monitor input was found for Linux system audio. x",
        "a: ".repeat(4096)
    );
    assert_eq!(
        localize(&replaced),
        tr::message::linux::no_system_audio_source()
    );
}

#[test]
fn messages_follow_the_language() {
    const CHILD: &str = "CAP_GPUI_TEST_MESSAGES_LANGUAGE";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "i18n::messages::tests::messages_follow_the_language",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    init(Some(Locale::Ja.code()));
    assert_eq!(
        localize(crate::recording::MICROPHONE_UNAVAILABLE),
        "選択したマイクを使用できませんでした。サウンド設定を確認するか、別のマイクを選んでください。"
    );
    assert_eq!(
        localize("Recording task failed."),
        "録画タスクが失敗しました。"
    );
    assert_eq!(
        localize(
            "Stop task failed: Recording startup cancelled; local files preserved. Capture cleanup is unconfirmed. Use Ctrl+Shift+F9 to retry Stop."
        ),
        "停止タスクが失敗しました：録画の開始がキャンセルされました。ローカルファイルは保持されています。キャプチャの後処理を確認できません。Ctrl+Shift+F9で停止をやり直してください。"
    );
    assert_eq!(
        localize("Stop task failed: encoder died"),
        "停止タスクが失敗しました：encoder died"
    );
    assert_eq!(
        localize(&OSPermission::Camera.unavailable_message()),
        "カメラへのアクセスを利用できません。「システム設定」>「プライバシーとセキュリティ」>「カメラ」でCapを許可してから、デバイスをもう一度選択してください。"
    );
    assert_eq!(
        localize(
            "Low storage. Your recording files are preserved at /Users/me/Cap/Stop task failed: x. Free up space, then recover the recording in Cap."
        ),
        "ストレージの空き容量が不足しています。録画ファイルは/Users/me/Cap/Stop task failed: xに保持されています。空き容量を確保してから、Capで録画を復元してください。"
    );

    init(Some(Locale::De.code()));
    // A replaced cause inside Cap's own "Use ... Stop" wrapper keeps one full
    // stop between the two sentences.
    let wrapped = localize(&format!(
        "{SYSTEM_AUDIO_CHAIN}. Use your recording Stop control to stop recording."
    ));
    assert!(!wrapped.contains(".."), "{wrapped}");
    assert_eq!(
        wrapped,
        tr::message::recording::then_use_stop_control(
            tr::message::linux::no_system_audio_source().trim_end_matches('.')
        )
    );
    // The main window's recording overlay shows the session error in the
    // app's language on Linux.
    #[cfg(target_os = "linux")]
    {
        let error = "Timed out confirming capture state";
        let shown = crate::main_window::recording_overlay_error(error.into());
        assert_ne!(shown, error);
        assert_eq!(shown, localize(error));
    }
    assert_eq!(
        localize(SYSTEM_AUDIO_CHAIN),
        "Cap hat keine Tonausgabe gefunden, von der Systemaudio aufgenommen werden kann. Schalten Sie Systemaudio aus oder prüfen Sie Ihre Toneinstellungen und versuchen Sie es dann erneut."
    );
    assert_eq!(
        localize(
            "studio recording actor: Select the same display in the screen-sharing dialog as the recording area"
        ),
        "studio recording actor: Wählen Sie im Dialog zur Bildschirmfreigabe denselben Bildschirm wie den Aufnahmebereich"
    );
    assert_eq!(
        localize(
            "Another app is using Ctrl+Shift+F9, so recording has not started. Close that app or change its shortcut, then try again."
        ),
        "Eine andere App verwendet Ctrl+Shift+F9, daher hat die Aufnahme nicht begonnen. Schließen Sie diese App oder ändern Sie ihr Tastenkürzel und versuchen Sie es dann erneut."
    );
    assert_eq!(
        localize(
            "studio recording actor: Linux system audio could not reach the output monitor: Linux system audio capture needs `pactl` to discover monitor sources, but it was not found on PATH. Install it with `apt install pulseaudio-utils`, `dnf install pulseaudio-utils`, or `pacman -S libpulse`, then try again. Available input devices: []."
        ),
        "studio recording actor: Systemaudio unter Linux hat den Ausgabemonitor nicht erreicht: Für Systemaudio unter Linux braucht Cap `pactl`, um Monitorquellen zu finden, aber es wurde nicht im PATH gefunden. Installieren Sie es mit `apt install pulseaudio-utils`, `dnf install pulseaudio-utils` oder `pacman -S libpulse` und versuchen Sie es erneut. Verfügbare Eingabegeräte: []."
    );
    assert_eq!(
        localize(
            "Ctrl+Shift+F9 is unavailable: HotKey already registered. Recording has not started."
        ),
        "Ctrl+Shift+F9 ist nicht verfügbar: HotKey already registered. Die Aufnahme hat nicht begonnen."
    );
    assert_eq!(
        localize(
            "Automatic updates are unavailable for this Cap installation. Update it through your package manager or cap.so/download."
        ),
        "Für diese Cap-Installation sind keine automatischen Updates verfügbar. Aktualisieren Sie sie über Ihren Paketmanager oder cap.so/download."
    );
    // Instant startup appends how its cleanup ended; that detail stays.
    assert_eq!(
        localize(
            "instant recording actor: Select the same display in the screen-sharing dialog as the recording area; capture cleanup: Joined"
        ),
        "instant recording actor: Wählen Sie im Dialog zur Bildschirmfreigabe denselben Bildschirm wie den Aufnahmebereich"
    );
    assert_eq!(
        localize(
            "instant recording actor: Select the same display in the screen-sharing dialog as the recording area; capture cleanup: Unconfirmed"
        ),
        "instant recording actor: Wählen Sie im Dialog zur Bildschirmfreigabe denselben Bildschirm wie den Aufnahmebereich; capture cleanup: Unconfirmed"
    );
    assert_eq!(
        localize(
            "Linux system audio capture needs `pactl` to discover monitor sources, but it was not found on PATH. Install it with `apt install pulseaudio-utils`, `dnf install pulseaudio-utils`, or `pacman -S libpulse`, then try again. Available input devices: [].; capture cleanup: Joined"
        ),
        "Für Systemaudio unter Linux braucht Cap `pactl`, um Monitorquellen zu finden, aber es wurde nicht im PATH gefunden. Installieren Sie es mit `apt install pulseaudio-utils`, `dnf install pulseaudio-utils` oder `pacman -S libpulse` und versuchen Sie es erneut. Verfügbare Eingabegeräte: []."
    );
    assert_eq!(
        localize(
            "instant recording actor: Linux system audio could not reach the output monitor: No PulseAudio/PipeWire monitor input was found for Linux system audio. Available input devices: []. Select a monitor source with --mic, or enable a monitor source in your audio server.; capture cleanup: Joined"
        ),
        tr::message::linux::no_system_audio_source()
    );
    // A warning Cap adds around the engine error survives the replacement.
    assert_eq!(
        localize(&format!(
            "{SYSTEM_AUDIO_CHAIN}; capture cleanup: Unconfirmed. Capture cleanup is unconfirmed. Use Ctrl+Shift+F9 to retry Stop."
        )),
        tr::message::recording::then_cleanup_unconfirmed_shortcut(format!(
            "{}; capture cleanup: Unconfirmed",
            tr::message::linux::no_system_audio_source()
        ))
    );
    // Only a Linux capture cause opens a chain; any other chain stays as the
    // engine wrote it.
    let other_chain = "studio recording actor: Recording startup cancelled; local files preserved";
    assert_eq!(localize(other_chain), other_chain);

    for (locale, shown) in [
        (Locale::En, "1.5"),
        (Locale::ZhCn, "1.5"),
        (Locale::Ja, "1.5"),
        (Locale::Fr, "1,5"),
        (Locale::Es, "1,5"),
        (Locale::De, "1,5"),
        (Locale::Hi, "1.5"),
    ] {
        init(Some(locale.code()));
        assert_eq!(crate::i18n::decimal(1.5), shown, "{}", locale.code());
        assert_eq!(crate::i18n::decimal(12.0), "12", "{}", locale.code());
    }

    for locale in Locale::ALL {
        init(Some(locale.code()));
        for (english, _) in EXACT {
            let shown = localize(english);
            assert!(!shown.is_empty(), "{} {english}", locale.code());
            if locale != Locale::En {
                assert_ne!(shown, *english, "{} {english}", locale.code());
            }
        }
    }
    // A wrapper only loses the one full stop it doubles; every other
    // translation stays byte for byte as the catalogue writes it.
    let inner_en = "Recording startup cancelled; local files preserved";
    for locale in Locale::ALL {
        init(Some(locale.code()));
        let inner = localize(inner_en);
        let stop = inner
            .chars()
            .last()
            .filter(|c| matches!(c, '.' | '\u{3002}' | '\u{0964}'));
        for wrapped in WRAPPED.iter().filter(|wrapped| wrapped.nested) {
            let raw = (wrapped.translate)(inner.clone());
            let shown = localize(&format!("{}{inner_en}{}", wrapped.prefix, wrapped.suffix));
            let doubled = stop.is_some_and(|stop| {
                raw.find(&inner)
                    .is_some_and(|at| raw[at + inner.len()..].starts_with(stop))
            });
            if doubled {
                assert_eq!(
                    shown.chars().count() + 1,
                    raw.chars().count(),
                    "{}",
                    locale.code()
                );
                assert!(raw.starts_with(&shown[..shown.find(&inner).unwrap() + inner.len()]));
            } else {
                assert_eq!(shown, raw, "{}", locale.code());
            }
        }
    }
    init(Some(Locale::En.code()));
}

#[test]
fn only_a_doubled_stop_after_the_cause_is_removed() {
    assert_eq!(without_doubled_stop("a.", "a.. b".into()), "a. b");
    assert_eq!(without_doubled_stop("a.", "a.... b".into()), "a... b");
    assert_eq!(
        without_doubled_stop("a\u{3002}", "a\u{3002}\u{3002}b".into()),
        "a\u{3002}b"
    );
    assert_eq!(without_doubled_stop("a.", "a. b".into()), "a. b");
    assert_eq!(without_doubled_stop("a", "a. b".into()), "a. b");
    assert_eq!(
        without_doubled_stop("a.", "a\u{3002} b".into()),
        "a\u{3002} b"
    );
    assert_eq!(without_doubled_stop("a.", "x.. b".into()), "x.. b");
}

#[test]
fn every_message_key_has_one_english_source() {
    let keys = KEYS
        .iter()
        .filter(|key| key.starts_with(KEY_PREFIX))
        .count();
    assert_eq!(keys, EXACT.len() + WRAPPED.len() + LINUX_REPLACED.len() + 1);
}
