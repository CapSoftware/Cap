//! What a recording or a screenshot in the Library does on a click and in its
//! menu: the same actions the main window's library cards had.

use std::path::{Path, PathBuf};

use gpui::{App, Context, Window};

use super::LibraryWindow;
use crate::{
    app_windows,
    i18n::tr,
    library::{self, RecordingItem, RecordingMode, ScreenshotItem},
    meetings_ui::documents::menu::Entry,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Edit,
    OpenLink,
    #[cfg(target_os = "linux")]
    CopyLink,
    RetryUpload,
    SaveAudio,
    OpenFolder,
    Copy,
    SaveAs,
    SaveHdrOriginal,
    Delete,
}

#[derive(Clone, Debug)]
pub enum Target {
    Recording {
        item: RecordingItem,
        /// The recording being captured or finalized owns its folder.
        in_progress: bool,
    },
    Screenshot(ScreenshotItem),
}

impl Target {
    /// A few small file reads: call it off the main thread.
    pub fn read(path: &Path, screenshot: bool) -> Option<Self> {
        if screenshot {
            library::screenshot_at(path).map(Self::Screenshot)
        } else {
            library::recording_at(path).map(|item| Self::Recording {
                in_progress: library::is_recording_in_progress(path),
                item,
            })
        }
    }
}

/// Matches the main window's old library cards: an instant recording opens
/// its link or folder, and the recording being captured stays inert.
pub fn primary(target: &Target, active: Option<&Path>) -> Option<Action> {
    match target {
        Target::Recording { item, .. } => match item.mode {
            RecordingMode::Studio => item.opens_editor(active).then_some(Action::Edit),
            RecordingMode::Instant if item.sharing.is_some() => Some(Action::OpenLink),
            RecordingMode::Instant => Some(Action::OpenFolder),
        },
        Target::Screenshot(_) => Some(Action::Edit),
    }
}

pub fn entries(target: &Target, active: Option<&Path>) -> Vec<Entry<Action>> {
    let mut entries = Vec::new();
    match target {
        Target::Recording { item, in_progress } => {
            if item.opens_editor(active) {
                entries.push(Entry::new(tr::settings::recordings::edit(), Action::Edit));
            }
            if item.sharing.is_some() {
                entries.push(Entry::new(
                    tr::settings::recordings::open_link(),
                    Action::OpenLink,
                ));
            }
            // Linux: the copy when a recording stops can fail where no Cap
            // window can take focus, so the menu offers it too.
            #[cfg(target_os = "linux")]
            if item.sharing.is_some() {
                entries.push(Entry::new(
                    tr::recordings_overlay::copy_link(),
                    Action::CopyLink,
                ));
            }
            if item
                .upload
                .as_ref()
                .is_some_and(crate::upload::queue::UploadState::can_retry)
            {
                entries.push(Entry::new(
                    tr::settings::recordings::retry_upload(),
                    Action::RetryUpload,
                ));
            }
            if item.audio_only {
                entries.push(Entry::new(tr::library::save_audio(), Action::SaveAudio));
            }
            entries.push(Entry::new(
                tr::settings::screenshots::open_folder(),
                Action::OpenFolder,
            ));
            entries.push(Entry::separator());
            entries.push(if *in_progress {
                Entry::disabled(tr::settings::recordings::delete())
            } else {
                Entry::new(tr::settings::recordings::delete(), Action::Delete).danger()
            });
        }
        Target::Screenshot(shot) => {
            entries.push(Entry::new(tr::settings::recordings::edit(), Action::Edit));
            entries.push(Entry::new(tr::settings::screenshots::copy(), Action::Copy));
            entries.push(Entry::new(tr::library::save_as(), Action::SaveAs));
            if shot.hdr_original.is_some() {
                entries.push(Entry::new(
                    tr::settings::screenshots::save_hdr_original(),
                    Action::SaveHdrOriginal,
                ));
            }
            entries.push(Entry::new(
                tr::settings::screenshots::open_folder(),
                Action::OpenFolder,
            ));
            entries.push(Entry::separator());
            entries.push(Entry::new(tr::settings::screenshots::delete(), Action::Delete).danger());
        }
    }
    entries
}

impl LibraryWindow {
    pub(super) fn run_action(
        &mut self,
        action: Action,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (action, target) {
            (Action::RetryUpload, Target::Recording { item, .. }) => {
                retry_upload(item.path, window, cx)
            }
            (Action::SaveAudio, Target::Recording { item, .. }) => {
                crate::audio_project::save_audio_as(item.path, window, cx);
            }
            (Action::Copy, Target::Screenshot(shot)) => copy_screenshot(shot.bundle, cx),
            (Action::SaveAs, Target::Screenshot(shot)) => {
                save_screenshot(shot.bundle, shot.pretty_name, window, cx)
            }
            (Action::SaveHdrOriginal, Target::Screenshot(shot)) => {
                if let Some(original) = shot.hdr_original {
                    crate::screenshot::save_original(original, shot.pretty_name, window, cx);
                }
            }
            (Action::Delete, Target::Recording { item, in_progress }) => {
                if !in_progress {
                    delete_recording(item.path, window, cx);
                }
            }
            (Action::Delete, Target::Screenshot(shot)) => {
                delete_screenshot(shot.bundle, window, cx)
            }
            (action, target) => run_plain(action, target, cx),
        }
    }
}

pub fn run_plain(action: Action, target: Target, cx: &mut App) {
    match (action, target) {
        (Action::Edit, Target::Recording { item, .. }) => {
            cx.defer(move |cx| app_windows::open_editor(item.path, cx));
        }
        (Action::Edit, Target::Screenshot(shot)) => {
            cx.defer(move |cx| app_windows::open_screenshot_editor(shot.path, cx));
        }
        (Action::OpenLink, Target::Recording { item, .. }) => {
            if let Some(url) = item.sharing {
                crate::instant_integrity::open_link(&item.path, &url, cx);
            }
        }
        #[cfg(target_os = "linux")]
        (Action::CopyLink, Target::Recording { item, .. }) => {
            if let Some(url) = item.sharing {
                crate::instant_integrity::with_current_link(item.path, url, cx, |url, cx| {
                    crate::wayland_clipboard::copy_link(url, None, cx);
                });
            }
        }
        (Action::OpenFolder, Target::Recording { item, .. }) => {
            library::open_recording_folder(&item.path, item.mode, cx);
        }
        (Action::OpenFolder, Target::Screenshot(shot)) => {
            library::reveal_path(&shot.bundle, cx);
        }
        _ => {}
    }
}

fn retry_upload(path: PathBuf, window: &mut Window, cx: &mut Context<LibraryWindow>) {
    cx.spawn_in(window, async move |this, cx| {
        let Ok(task) =
            cx.update(|_, cx| gpui_tokio::Tokio::spawn(cx, crate::upload::queue::retry(path)))
        else {
            return;
        };
        if let Err(error) = task.await.unwrap_or_else(|error| Err(error.to_string())) {
            tracing::warn!(%error, "Upload retry deferred");
        }
        this.update(cx, |this, cx| this.reload(cx)).ok();
    })
    .detach();
}

fn copy_screenshot(bundle: PathBuf, cx: &mut Context<LibraryWindow>) {
    let copied = crate::screenshot_output::copy_bundle(bundle, cx);
    cx.spawn(async move |_, _| {
        if let Err(error) = copied.await {
            tracing::warn!("copying screenshot failed: {error}");
            crate::platform::alert_dialog(tr::main::library::copy_screenshot_failed(), &error);
        }
    })
    .detach();
}

fn save_screenshot(
    bundle: PathBuf,
    name: String,
    window: &mut Window,
    cx: &mut Context<LibraryWindow>,
) {
    let extension = crate::screenshot_output::OutputSettings::load()
        .file_format
        .extension();
    cx.spawn_in(window, async move |this, cx| {
        let dest = crate::platform::save_file_panel_async(
            &format!("{name}.{extension}"),
            &[extension],
            cx,
        )
        .await;
        let Some(dest) = dest else {
            return;
        };
        let Ok(saved) = this.update(cx, |_, cx| {
            crate::screenshot_output::save_bundle_to(bundle, dest, cx)
        }) else {
            return;
        };
        if let Err(error) = saved.await {
            tracing::error!("saving screenshot failed: {error}");
            crate::platform::alert_dialog(tr::recordings_overlay::progress::save_failed(), &error);
        }
    })
    .detach();
}

fn delete_recording(path: PathBuf, window: &mut Window, cx: &mut Context<LibraryWindow>) {
    cx.spawn_in(window, async move |_, cx| {
        if !crate::platform::confirm_dialog(
            "Cap",
            tr::main::delete_recording_confirm(),
            tr::common::yes(),
            tr::common::no(),
            false,
        ) {
            return;
        }
        let Ok(editor_closing) =
            cx.update(|_, cx| app_windows::delete_closing_open_editor(&path, cx))
        else {
            return;
        };
        if editor_closing {
            return;
        }
        let Ok(task) = cx.update(|_, cx| {
            gpui_tokio::Tokio::spawn(cx, crate::upload::queue::delete_recording(path.clone()))
        }) else {
            return;
        };
        let deleted = task.await.unwrap_or_else(|error| Err(error.to_string()));
        if let Err(error) = deleted {
            tracing::error!(path = %path.display(), "deleting the recording failed: {error}");
            crate::platform::alert_dialog(tr::dialog::delete_recording::failed_title(), &error);
            return;
        }
        cx.update(|_, cx| cx.defer(app_windows::refresh_library_after_delete))
            .ok();
    })
    .detach();
}

fn delete_screenshot(bundle: PathBuf, window: &mut Window, cx: &mut Context<LibraryWindow>) {
    let key = app_windows::screenshot_editor_key(&bundle);
    cx.spawn_in(window, async move |_, cx| {
        if !crate::platform::confirm_dialog(
            "Cap",
            tr::main::delete_screenshot_confirm(),
            tr::common::yes(),
            tr::common::no(),
            false,
        ) {
            return;
        }
        let deleted = cx
            .background_executor()
            .spawn({
                let bundle = bundle.clone();
                async move { library::delete_screenshot(&bundle) }
            })
            .await;
        if let Err(error) = deleted {
            tracing::error!(path = %bundle.display(), "deleting the screenshot failed: {error}");
            return;
        }
        app_windows::finish_library_screenshot_delete(key, cx);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::RecordingStatus;

    fn recording(mode: RecordingMode, sharing: Option<&str>, audio_only: bool) -> RecordingItem {
        RecordingItem {
            path: PathBuf::from("/r/a.cap"),
            mode,
            status: RecordingStatus::Complete,
            upload: None,
            clip_count: 1,
            pretty_name: "Demo".into(),
            sharing: sharing.map(str::to_string),
            sort_time_millis: 0.,
            thumbnail: None,
            thumbnail_version: None,
            audio_only,
        }
    }

    fn actions(entries: &[Entry<Action>]) -> Vec<Option<Action>> {
        entries
            .iter()
            .filter(|e| !e.separator)
            .map(|e| e.action.clone())
            .collect()
    }

    #[test]
    fn a_click_does_what_the_old_library_cards_did() {
        let studio = Target::Recording {
            item: recording(RecordingMode::Studio, None, false),
            in_progress: false,
        };
        assert_eq!(primary(&studio, None), Some(Action::Edit));
        // The recording being captured stays inert.
        let mut item = recording(RecordingMode::Studio, None, false);
        item.status = RecordingStatus::InProgress;
        let capturing = Target::Recording {
            item,
            in_progress: true,
        };
        assert_eq!(primary(&capturing, Some(Path::new("/r/a.cap"))), None);
        let shared = Target::Recording {
            item: recording(RecordingMode::Instant, Some("https://cap.link/x"), false),
            in_progress: false,
        };
        assert_eq!(primary(&shared, None), Some(Action::OpenLink));
        let local = Target::Recording {
            item: recording(RecordingMode::Instant, None, false),
            in_progress: false,
        };
        assert_eq!(primary(&local, None), Some(Action::OpenFolder));
    }

    #[test]
    fn every_old_card_action_is_in_the_menu() {
        let audio = Target::Recording {
            item: recording(RecordingMode::Studio, Some("https://cap.link/x"), true),
            in_progress: false,
        };
        let mut expected = vec![Some(Action::Edit), Some(Action::OpenLink)];
        #[cfg(target_os = "linux")]
        expected.push(Some(Action::CopyLink));
        expected.extend([
            Some(Action::SaveAudio),
            Some(Action::OpenFolder),
            Some(Action::Delete),
        ]);
        assert_eq!(actions(&entries(&audio, None)), expected);
        let mut shot = Target::Screenshot(ScreenshotItem {
            hdr_original: None,
            path: "/s/a.cap/original.png".into(),
            bundle: "/s/a.cap".into(),
            pretty_name: "Shot".into(),
            sort_time_millis: 0.,
            thumbnail: None,
            thumbnail_version: None,
        });
        assert_eq!(
            actions(&entries(&shot, None)),
            [
                Some(Action::Edit),
                Some(Action::Copy),
                Some(Action::SaveAs),
                Some(Action::OpenFolder),
                Some(Action::Delete),
            ]
        );
        if let Target::Screenshot(item) = &mut shot {
            item.hdr_original = Some(item.path.with_extension("heic"));
        }
        assert_eq!(
            actions(&entries(&shot, None)),
            [
                Some(Action::Edit),
                Some(Action::Copy),
                Some(Action::SaveAs),
                Some(Action::SaveHdrOriginal),
                Some(Action::OpenFolder),
                Some(Action::Delete),
            ]
        );
    }

    #[test]
    fn a_recording_still_being_made_cannot_be_deleted_from_the_menu() {
        let mut item = recording(RecordingMode::Studio, None, false);
        item.status = RecordingStatus::InProgress;
        let live = Target::Recording {
            item,
            in_progress: true,
        };
        let delete = entries(&live, Some(Path::new("/r/a.cap")))
            .into_iter()
            .last()
            .unwrap();
        assert!(delete.action.is_none(), "shown, but disabled");
        assert!(
            !actions(&entries(&live, Some(Path::new("/r/a.cap")))).contains(&Some(Action::Edit))
        );
    }
}
