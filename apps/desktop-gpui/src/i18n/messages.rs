//! Recording and upload errors stay English where they are made: they are
//! logged, matched to classify failures and saved with the upload state.
//! `localize` translates the ones Cap writes itself where they are shown.
//! Text it does not know, such as an engine error, passes through unchanged.

use super::tr;
use crate::permissions::OSPermission;

#[cfg(test)]
pub(super) const KEY_PREFIX: &str = "message.";

const EXACT: &[(&str, fn() -> &'static str)] = &[
    (
        "Recording task failed.",
        tr::message::recording::task_failed,
    ),
    (
        crate::recording::RECORDING_FOLDER_UNAVAILABLE,
        tr::message::recording::folder_unavailable,
    ),
    (
        crate::recording::MICROPHONE_UNAVAILABLE,
        tr::message::recording::microphone_unavailable,
    ),
    (
        crate::recording::RECORDING_NOT_FINISHED,
        tr::message::recording::not_finished,
    ),
    (
        crate::recording::RECORDING_NOT_OPENED,
        tr::message::recording::not_finished_again,
    ),
    (
        "Recording startup failed",
        tr::message::recording::startup_failed,
    ),
    (
        "Recording ended unexpectedly.",
        tr::message::recording::ended_unexpectedly,
    ),
    (
        "Stop task failed.",
        tr::message::recording::stop_task_failed_plain,
    ),
    (
        "Capture stop was not acknowledged",
        tr::message::recording::stop_not_acknowledged,
    ),
    (
        "Timed out confirming capture state",
        tr::message::recording::capture_state_timed_out,
    ),
    (
        "Capture did not acknowledge the requested pause state",
        tr::message::recording::pause_not_acknowledged,
    ),
    (
        "Capture cleanup is unconfirmed. Local files are preserved; use Ctrl+Shift+F9 to retry Stop.",
        tr::message::recording::cleanup_unconfirmed_files_kept,
    ),
    (
        "Capture cleanup is unconfirmed; retry Stop.",
        tr::message::recording::cleanup_unconfirmed_retry,
    ),
    (
        "Discard stop was not acknowledged; local recording retained",
        tr::message::recording::discard_not_acknowledged,
    ),
    (
        "The window is still being resized. Try starting again.",
        tr::message::recording::window_still_resizing,
    ),
    (
        "Recording startup cancelled; local files preserved",
        tr::message::recording::startup_cancelled,
    ),
    (
        "Instant capture cleanup is unconfirmed; local files preserved",
        tr::message::recording::instant_cleanup_unconfirmed,
    ),
    (
        "Recording finalization ended without a result. Your files were retained.",
        tr::message::recording::finalization_no_result,
    ),
    (
        "Capture stopped, but stopped metadata could not be saved; local files preserved",
        tr::message::recording::stopped_metadata_unsaved,
    ),
    (
        "Studio discard stop is unconfirmed; local files preserved",
        tr::message::recording::discard_stop_unconfirmed,
    ),
    (
        "Studio discard is unconfirmed; local files preserved",
        tr::message::recording::discard_unconfirmed,
    ),
    (
        "Cap closed before this recording captured anything.",
        tr::message::recording::crashed_before_capture,
    ),
    ("offline", tr::message::upload::offline),
    (
        "Authentication expired",
        tr::message::upload::authentication_expired,
    ),
    (
        "This older recording has no saved audio intent; review it before retrying",
        tr::message::upload::no_audio_intent_review,
    ),
    (
        "This older upload has no saved account and audio intent. Its local recording is preserved.",
        tr::message::upload::legacy_no_account,
    ),
    (
        "Cloud verification timed out; the local recording is preserved",
        tr::message::upload::verification_timed_out,
    ),
    (
        "Cloud verification failed; the saved recording will upload again",
        tr::message::upload::verification_failed_retry,
    ),
    (
        "Recording must be saved locally before its upload can resume",
        tr::message::upload::must_save_first,
    ),
    (
        "Sign in to the original recording account and server to retry",
        tr::message::upload::sign_in_original,
    ),
    (
        "Sign in again to upload this recording",
        tr::message::upload::sign_in_again,
    ),
    (
        "Instant recording requires an upgraded plan",
        tr::message::upload::needs_upgrade,
    ),
    (
        "The local recording changed during upload",
        tr::message::upload::changed_during,
    ),
    (
        "The local recording changed after upload; it has been preserved",
        tr::message::upload::changed_after,
    ),
    (
        "This recording is already queued for upload",
        tr::message::upload::already_queued,
    ),
    (
        "Upload paused; the local recording is preserved",
        tr::message::upload::paused,
    ),
    (
        "The upload worker failed; the local recording is preserved",
        tr::message::upload::worker_failed,
    ),
    (
        "This recording was deleted on the web; the local recording is preserved",
        tr::message::upload::deleted_on_web,
    ),
    (
        "Replaced on the web. Your recording is still on this computer.",
        tr::message::upload::replaced_on_web,
    ),
    ("The saved recording is empty", tr::message::upload::empty),
    (
        "Your Google Drive is full. Free up space in Google Drive, then retry the upload.",
        tr::message::upload::drive_full,
    ),
    (
        "This recording has no resumable upload state",
        tr::message::upload::no_resumable_state,
    ),
    // Linux only: the clean capture Stop control, the Wayland area check and
    // the package updater.
    (
        "Select the same display in the screen-sharing dialog as the recording area",
        tr::message::linux::area_display_mismatch,
    ),
    (
        "Linux system audio could not reach the output monitor",
        tr::message::linux::system_audio_unreachable,
    ),
    (
        "Another app is using Ctrl+Shift+F9, so recording has not started. Close that app or change its shortcut, then try again.",
        tr::message::linux::stop_key_taken,
    ),
    (
        "Wait for the selected camera preview before recording",
        tr::message::linux::camera_preview_waiting,
    ),
    (
        "Close the previous recording controls before starting a clean capture.",
        tr::message::linux::controls_still_open,
    ),
    (
        "The recording shortcut was removed. Recording has stopped.",
        tr::message::linux::shortcut_removed,
    ),
    (
        "A recording shortcut is already reserved.",
        tr::message::linux::shortcut_reserved,
    ),
    (
        "Global shortcuts are unavailable. Recording has not started.",
        tr::message::linux::shortcuts_unavailable,
    ),
    (
        "The recording Stop tray is no longer available",
        tr::message::linux::stop_tray_gone,
    ),
    (
        "This copy of Cap isn't running from an AppImage",
        tr::message::linux::update_appimage_only,
    ),
    (
        "Update Cap through your Arch package manager or install the latest Arch package from cap.so/download.",
        tr::message::linux::update_arch,
    ),
    (
        "Launch the original Cap AppImage to use automatic updates. An extracted AppImage cannot update itself.",
        tr::message::linux::update_extracted_appimage,
    ),
    (
        "This package can't be installed on Linux",
        tr::message::linux::update_package_kind,
    ),
    (
        "Update Cap through your RPM package manager or install the latest RPM from cap.so/download.",
        tr::message::linux::update_rpm,
    ),
    (
        "Automatic updates are unavailable for this Cap installation. Update it through your package manager or cap.so/download.",
        tr::message::linux::update_unknown_install,
    ),
];

/// `prefix{inner}suffix`. `nested` translates the inner part too, for an
/// inner part that is itself one of these messages.
struct Wrapped {
    prefix: &'static str,
    suffix: &'static str,
    nested: bool,
    translate: fn(String) -> String,
}

const WRAPPED: &[Wrapped] = &[
    Wrapped {
        prefix: "",
        suffix: ". Capture cleanup is unconfirmed. Use Ctrl+Shift+F9 to retry Stop.",
        nested: true,
        translate: |error| tr::message::recording::then_cleanup_unconfirmed_shortcut(error),
    },
    Wrapped {
        prefix: "",
        suffix: ". Capture cleanup is unconfirmed. Use your recording Stop control to retry.",
        nested: true,
        translate: |error| tr::message::recording::then_cleanup_unconfirmed_control(error),
    },
    Wrapped {
        prefix: "",
        suffix: ". Studio shutdown remains unconfirmed; recording and files retained.",
        nested: true,
        translate: |error| tr::message::recording::then_shutdown_unconfirmed(error),
    },
    Wrapped {
        prefix: "",
        suffix: ". Use Stop if recording cannot continue safely.",
        nested: true,
        translate: |error| tr::message::recording::then_use_stop_if_unsafe(error),
    },
    Wrapped {
        prefix: "",
        suffix: ". Use your recording Stop control to stop recording.",
        nested: true,
        translate: |error| tr::message::recording::then_use_stop_control(error),
    },
    Wrapped {
        prefix: "",
        suffix: "; discard/restart stopped, local recording retained",
        nested: true,
        translate: |error| tr::message::recording::then_discard_stopped(error),
    },
    Wrapped {
        prefix: "",
        suffix: ". Failed recording files were preserved.",
        nested: true,
        translate: |error| tr::message::recording::then_files_preserved(error),
    },
    Wrapped {
        prefix: "Cancel task failed: ",
        suffix: ". Cleanup is unconfirmed; retry Stop.",
        nested: true,
        translate: |error| tr::message::recording::cancel_task_failed(error),
    },
    Wrapped {
        prefix: "",
        suffix: ". Cleanup is unconfirmed; retry Stop.",
        nested: true,
        translate: |error| tr::message::recording::then_cleanup_retry(error),
    },
    Wrapped {
        prefix: "Discard task failed: ",
        suffix: "; cleanup is unconfirmed",
        nested: true,
        translate: |error| tr::message::recording::discard_task_failed(error),
    },
    Wrapped {
        prefix: "Could not confirm capture state: ",
        suffix: "",
        nested: true,
        translate: |error| tr::message::recording::capture_state_failed(error),
    },
    Wrapped {
        prefix: "Recording completion task failed: ",
        suffix: "",
        nested: true,
        translate: |error| tr::message::recording::completion_task_failed(error),
    },
    Wrapped {
        prefix: "Stop task failed: ",
        suffix: "",
        nested: true,
        translate: |error| tr::message::recording::stop_task_failed(error),
    },
    Wrapped {
        prefix: "Capture control task failed: ",
        suffix: "",
        nested: true,
        translate: |error| tr::message::recording::control_task_failed(error),
    },
    Wrapped {
        prefix: "Restart could not hide Cap windows: ",
        suffix: "",
        nested: true,
        translate: |error| tr::message::recording::restart_hide_failed(error),
    },
    Wrapped {
        prefix: "Low storage. Your recording files are preserved at ",
        suffix: ". Free up space, then recover the recording in Cap.",
        nested: false,
        translate: |path| tr::message::recording::low_storage_preserved(path),
    },
    Wrapped {
        prefix: "Bundled CLI binary not found at ",
        suffix: "",
        nested: false,
        translate: |path| tr::message::cli::binary_missing(path),
    },
    Wrapped {
        prefix: "Recording verification failed: ",
        suffix: "",
        nested: false,
        translate: |status| tr::message::upload::verification_failed(status),
    },
    Wrapped {
        prefix: "Ctrl+Shift+F9 is unavailable: ",
        suffix: ". Recording has not started.",
        nested: false,
        translate: |error| tr::message::linux::stop_key_unavailable(error),
    },
    Wrapped {
        prefix: "Linux system audio capture needs `pactl` to discover monitor sources, but it was not found on PATH. Install it with `apt install pulseaudio-utils`, `dnf install pulseaudio-utils`, or `pacman -S libpulse`, then try again. Available input devices: ",
        suffix: ".",
        nested: false,
        translate: |devices| tr::message::linux::pactl_missing(devices),
    },
];

/// Wrappers nest only a few deep; the bound keeps hostile text cheap.
const MAX_DEPTH: u8 = 4;

/// Linux capture errors that reach the person as the last link of an engine
/// error chain (`studio recording actor: ...: <cause>`). Only these causes
/// make the links before them translatable; the rest of a chain passes
/// through as before.
const LINUX_CAUSES: &[&str] = &[
    "Select the same display in the screen-sharing dialog as the recording area",
    "Linux system audio capture needs `pactl` to discover monitor sources, ",
];

/// Linux capture errors whose engine text is written for the CLI (it names
/// `--mic`). In the app the whole chain gives way to a message for a desktop
/// user, in every language; the session log keeps the engine text.
const LINUX_REPLACED: &[(&str, fn() -> &'static str)] = &[(
    "No PulseAudio/PipeWire monitor input was found for Linux system audio. ",
    tr::message::linux::no_system_audio_source,
)];

fn replaced_linux_cause(message: &str) -> Option<String> {
    std::iter::once(message)
        .chain(
            message
                .match_indices(": ")
                .map(|(at, _)| &message[at + 2..]),
        )
        .find_map(|cause| {
            let (cause, cleanup) = split_instant_cleanup(cause);
            LINUX_REPLACED
                .iter()
                .find(|(english, _)| cause.starts_with(english))
                .map(|(_, shown)| format!("{}{cleanup}", shown()))
        })
}

/// Instant startup appends how its capture cleanup ended
/// (`instant_recording.rs`). A cleanup that joined tells the person nothing;
/// any other outcome stays as the engine wrote it.
const INSTANT_CLEANUP: &str = "; capture cleanup: ";

fn split_instant_cleanup(text: &str) -> (&str, &str) {
    match text.rfind(INSTANT_CLEANUP) {
        Some(at) if &text[at + INSTANT_CLEANUP.len()..] == "Joined" => (&text[..at], ""),
        Some(at) => text.split_at(at),
        None => (text, ""),
    }
}

fn localize_linux_chain(message: &str, depth: u8) -> Option<String> {
    let start = std::iter::once(0)
        .chain(message.match_indices(": ").map(|(at, _)| at + 2))
        .find(|&start| {
            LINUX_CAUSES
                .iter()
                .any(|known| message[start..].starts_with(known))
        })?;
    let (cause, cleanup) = split_instant_cleanup(&message[start..]);
    let shown_cause = localize_at(cause, depth + 1);
    if shown_cause == cause {
        return None;
    }
    if start == 0 {
        return Some(format!("{shown_cause}{cleanup}"));
    }
    let links: Vec<String> = message[..start - 2]
        .split(": ")
        .map(|link| localize_at(link, depth + 1))
        .collect();
    Some(format!("{}: {shown_cause}{cleanup}", links.join(": ")))
}

/// A translated cause that already ends its sentence, placed before a wrapper
/// that adds the same full stop ("{error}. Use ..."), keeps only one of the
/// two. Untranslated (English) text passes through exactly as written.
fn without_doubled_stop(inner: &str, shown: String) -> String {
    let Some(stop) = inner
        .chars()
        .last()
        .filter(|c| matches!(c, '.' | '。' | '।'))
    else {
        return shown;
    };
    let Some(end) = shown.find(inner).map(|at| at + inner.len()) else {
        return shown;
    };
    if shown[end..].starts_with(stop) {
        format!("{}{}", &shown[..end], &shown[end + stop.len_utf8()..])
    } else {
        shown
    }
}

pub fn localize(message: &str) -> String {
    localize_at(message, 0)
}

fn localize_at(message: &str, depth: u8) -> String {
    if let Some((_, translate)) = EXACT.iter().find(|(english, _)| *english == message) {
        return translate().to_string();
    }
    if let Some(permission) = OSPermission::ALL
        .iter()
        .find(|permission| permission.unavailable_message() == message)
    {
        return tr::message::permission::unavailable(permission.display_name());
    }
    if depth < MAX_DEPTH {
        for wrapped in WRAPPED {
            let Some(inner) = message
                .strip_prefix(wrapped.prefix)
                .and_then(|rest| rest.strip_suffix(wrapped.suffix))
            else {
                continue;
            };
            if inner.is_empty() {
                continue;
            }
            if !wrapped.nested {
                return (wrapped.translate)(inner.to_string());
            }
            let shown = localize_at(inner, depth + 1);
            if shown == inner {
                return (wrapped.translate)(shown);
            }
            return without_doubled_stop(&shown, (wrapped.translate)(shown.clone()));
        }
        if let Some(shown) = localize_linux_chain(message, depth) {
            return shown;
        }
    }
    // After the wrappers, so a warning Cap adds around the engine error
    // (such as retrying Stop) is kept and translated.
    if let Some(shown) = replaced_linux_cause(message) {
        return shown;
    }
    message.to_string()
}

#[cfg(test)]
mod tests;
