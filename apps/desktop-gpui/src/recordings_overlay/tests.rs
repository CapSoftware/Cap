use std::sync::atomic::Ordering;

use gpui::{
    AppContext as _, Bounds, Modifiers, TestAppContext, VisualTestContext, point, px, size,
};

use super::*;

#[test]
fn share_uses_the_saved_organization_only_while_it_is_still_yours() {
    let orgs = vec!["first".to_string(), "second".to_string()];
    assert_eq!(
        share_organization(Some("second"), &orgs).as_deref(),
        Some("second")
    );
    assert_eq!(
        share_organization(Some("gone"), &orgs).as_deref(),
        Some("first")
    );
    assert_eq!(share_organization(None, &orgs).as_deref(), Some("first"));
    assert_eq!(share_organization(Some("second"), &[]), None);
}

#[test]
fn the_stack_sits_in_the_bottom_left_corner_of_the_work_area() {
    let area = Bounds {
        origin: point(px(1440.), px(25.)),
        size: size(px(1920.), px(1055.)),
    };
    let one = stack_bounds(area, 1);
    assert_eq!(one.size.width, px(CARD_WIDTH + WINDOW_PADDING * 2.));
    assert_eq!(one.size.height, px(CARD_HEIGHT + WINDOW_PADDING * 2.));
    assert_eq!(one.origin.x, px(1440. + EDGE_OFFSET - WINDOW_PADDING));
    let card_bottom = one.origin.y + one.size.height - px(WINDOW_PADDING);
    assert_eq!(
        card_bottom,
        area.origin.y + area.size.height - px(EDGE_OFFSET)
    );

    let three = stack_bounds(area, 3);
    assert_eq!(
        three.size.height,
        px(3. * CARD_HEIGHT + 2. * CARD_GAP + WINDOW_PADDING * 2.)
    );
    assert_eq!(
        three.origin.y + three.size.height,
        one.origin.y + one.size.height
    );

    let tiny = Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(800.), px(120.)),
    };
    let squeezed = stack_bounds(tiny, 4);
    assert_eq!(squeezed.size.height, px(120.));
    assert_eq!(squeezed.origin.y, px(0.));
}

#[test]
fn the_card_limit_follows_the_display_height() {
    assert_eq!(max_cards(100.), 1);
    assert_eq!(max_cards(1055.), 6);
    assert_eq!(max_cards(675.), 3);
    assert_eq!(stack_height(0), 0.);
}

#[test]
fn overflow_drops_the_oldest_idle_cards_first() {
    assert!(overflow(&[false, false], 2).is_empty());
    assert_eq!(overflow(&[false, false, false], 2), vec![2]);
    assert_eq!(overflow(&[false, false, true], 2), vec![1]);
    assert_eq!(overflow(&[true, true, true], 1), Vec::<usize>::new());
    assert_eq!(overflow(&[false, true, false, false], 1), vec![3, 2, 0]);
}

#[test]
fn progress_matches_the_tauri_overlay() {
    let rendering =
        |rendered, total| ActionState::Busy(ActionKind::Copy, Stage::Rendering { rendered, total });
    assert_eq!(ActionState::Idle.progress(), 0.);
    assert_eq!(rendering(0, 0).progress(), 0.);
    assert_eq!(rendering(30, 120).progress(), 0.25);
    assert_eq!(rendering(500, 120).progress(), 1.);
    assert_eq!(
        ActionState::Busy(ActionKind::Copy, Stage::Copying).progress(),
        0.5
    );
    assert_eq!(
        ActionState::Busy(ActionKind::Save, Stage::ChoosingLocation).progress(),
        0.
    );
    assert_eq!(
        ActionState::Busy(ActionKind::Share, Stage::Uploading(0.4)).progress(),
        0.4
    );
    assert_eq!(ActionState::Done(ActionKind::Share).progress(), 1.);
    assert_eq!(
        ActionState::Failed(ActionKind::Share, "offline".into()).progress(),
        0.
    );
}

#[test]
fn every_state_has_the_title_its_action_shows() {
    let video = MediaKind::Recording;
    let image = MediaKind::Screenshot;
    let title = |state: ActionState, kind| state.title(kind);
    assert_eq!(title(ActionState::Idle, video), None);
    assert_eq!(
        title(
            ActionState::Busy(
                ActionKind::Share,
                Stage::Rendering {
                    rendered: 1,
                    total: 2
                }
            ),
            video
        ),
        Some("Rendering video")
    );
    assert_eq!(
        title(
            ActionState::Busy(ActionKind::Share, Stage::Uploading(0.)),
            video
        ),
        Some("Creating shareable link")
    );
    assert_eq!(
        title(ActionState::Done(ActionKind::Share), video),
        Some("Shareable link copied")
    );
    assert_eq!(
        title(ActionState::Done(ActionKind::Copy), image),
        Some("Copied to clipboard")
    );
    assert_eq!(
        title(
            ActionState::Busy(ActionKind::Save, Stage::ChoosingLocation),
            video
        ),
        Some("Preparing")
    );
    assert_eq!(
        title(ActionState::Busy(ActionKind::Save, Stage::Saving), image),
        Some("Saving image")
    );
    assert_eq!(
        title(ActionState::Done(ActionKind::Save), video),
        Some("Video saved")
    );
    assert_eq!(
        title(ActionState::Failed(ActionKind::Share, "x".into()), video),
        Some("Couldn't create the link")
    );

    assert_eq!(
        ActionState::Busy(ActionKind::Save, Stage::ChoosingLocation)
            .message(image)
            .as_deref(),
        Some("Choose where to save the image")
    );
    assert_eq!(
        ActionState::Busy(ActionKind::Share, Stage::Uploading(0.427))
            .message(video)
            .as_deref(),
        Some("42%")
    );
    assert_eq!(
        ActionState::Failed(ActionKind::Share, "Upload failed".into())
            .message(video)
            .as_deref(),
        Some("Upload failed")
    );
}

#[test]
fn failed_cards_show_a_hint_instead_of_the_raw_error() {
    let raw = "create_or_get_video/error/500 Internal Server Error".to_string();
    assert_eq!(
        failure_message(ActionKind::Share, raw.clone()),
        "Check your connection and try again."
    );
    assert_eq!(
        failure_message(ActionKind::Copy, raw.clone()),
        "Something went wrong. Try again."
    );
    assert_eq!(
        failure_message(ActionKind::Save, raw),
        "Something went wrong. Try again."
    );

    for written in [
        tr::editor::export::sign_in_required().to_string(),
        tr::editor::export::upgrade_message().to_string(),
        "Export stopped to protect your computer: memory pressure stayed critically high."
            .to_string(),
    ] {
        assert_eq!(failure_message(ActionKind::Share, written.clone()), written);
    }
}

#[test]
fn details_read_like_the_tauri_strip() {
    assert_eq!(format_duration(0.4), "0:00");
    assert_eq!(format_duration(65.2), "1:05");
    assert_eq!(format_duration(3725.), "1:02:05");
    assert_eq!(format_size(3 * 1024 * 1024 + 512 * 1024), "3.50 MB");
}

fn bundle(dir: &tempfile::TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(format!("{name}.cap"));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn paths(overlay: &Entity<Overlay>, cx: &mut TestAppContext) -> Vec<PathBuf> {
    overlay.read_with(cx, |overlay, _| {
        overlay
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect()
    })
}

fn bundle_with_thumbnail(dir: &tempfile::TempDir, name: &str) -> (PathBuf, PathBuf) {
    let path = bundle(dir, name);
    let thumbnail = crate::library::bundle_thumbnail_path(&path);
    std::fs::create_dir_all(thumbnail.parent().unwrap()).unwrap();
    image::RgbImage::new(8, 8).save(&thumbnail).unwrap();
    (path, thumbnail)
}

fn decoded(path: &Path, cx: &mut TestAppContext) -> bool {
    let source = gpui::Resource::Path(path.into());
    cx.update(|cx| cx.peek_asset::<gpui::ImgResourceLoader>(&source).is_some())
}

fn decode(path: &Path, cx: &mut TestAppContext) {
    let source = gpui::Resource::Path(path.into());
    cx.update(|cx| {
        cx.fetch_asset::<gpui::ImgResourceLoader>(&source);
    });
    cx.run_until_parked();
    assert!(decoded(path, cx));
}

#[gpui::test]
fn a_closed_or_pushed_out_card_lets_go_of_its_thumbnail(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (first, pushed_out) = bundle_with_thumbnail(&dir, "pushed-out");
    let (second, closed) = bundle_with_thumbnail(&dir, "closed");
    let (third, kept) = bundle_with_thumbnail(&dir, "kept");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        for bundle in [first, second, third] {
            overlay.add(bundle, MediaKind::Recording, cx);
        }
    });
    for path in [&closed, &pushed_out, &kept] {
        decode(path, cx);
    }

    overlay.update(cx, |overlay, cx| {
        let id = overlay.entries[1].id;
        overlay.remove(id, cx);
    });
    cx.run_until_parked();
    assert!(!decoded(&closed, cx));
    assert!(decoded(&pushed_out, cx));

    overlay.update(cx, |overlay, cx| overlay.set_card_limit(1, cx));
    cx.run_until_parked();
    assert!(!decoded(&pushed_out, cx));
    assert!(decoded(&kept, cx), "its card is still up");
}

#[gpui::test]
fn a_thumbnail_kept_for_an_open_editor_goes_when_the_editor_closes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (bundle, thumbnail) = bundle_with_thumbnail(&dir, "editing");
    let overlay = cx.new(|_| Overlay::default());
    cx.update(|cx| cx.set_global(OverlayGlobal(overlay.clone())));
    decode(&thumbnail, cx);
    let key = bundle.canonicalize().unwrap();
    let held = crate::library::ProjectOpenInEditor::begin(&key).unwrap();
    let editor = cx.add_window(move |window, cx| {
        let mut editor = crate::editor_window::EditorWindow::new(key, window, cx);
        editor.hold_project(held);
        editor
    });
    cx.run_until_parked();

    for _ in 0..2 {
        overlay.update(cx, |overlay, cx| {
            overlay.add(bundle.clone(), MediaKind::Recording, cx);
            let id = overlay.entries[0].id;
            overlay.remove(id, cx);
        });
    }
    cx.run_until_parked();
    assert!(decoded(&thumbnail, cx), "the open editor can still draw it");
    overlay.read_with(cx, |overlay, _| {
        assert_eq!(overlay.kept_for_editors.len(), 1)
    });

    editor
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(!decoded(&thumbnail, cx));
}

#[gpui::test]
fn a_card_for_a_deleted_recording_lets_go_of_its_thumbnail(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (deleted, gone) = bundle_with_thumbnail(&dir, "deleted");
    let (kept, shown) = bundle_with_thumbnail(&dir, "kept");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(deleted.clone(), MediaKind::Recording, cx);
        overlay.add(kept.clone(), MediaKind::Recording, cx);
        overlay.set_hidden(Capture::Screenshot, true, cx);
    });
    decode(&gone, cx);
    decode(&shown, cx);
    std::fs::remove_dir_all(&deleted).unwrap();

    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Screenshot, false, cx)
    });
    cx.run_until_parked();
    assert_eq!(paths(&overlay, cx), vec![kept]);
    assert!(!decoded(&gone, cx));
    assert!(decoded(&shown, cx));
}

#[gpui::test]
fn recordings_stack_newest_first_and_never_twice(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let first = bundle(&dir, "first");
    let second = bundle(&dir, "second");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(first.clone(), MediaKind::Recording, cx);
        overlay.add(second.clone(), MediaKind::Recording, cx);
        overlay.add(first.clone(), MediaKind::Recording, cx);
    });
    assert_eq!(paths(&overlay, cx), vec![second, first]);
}

#[gpui::test]
fn a_thumbnail_written_after_the_card_appears_fills_it_in(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let recording = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(recording.clone(), MediaKind::Recording, cx)
    });
    let thumbnail = |cx: &mut TestAppContext| {
        overlay.read_with(cx, |overlay, _| overlay.entries[0].thumbnail.clone())
    };
    assert_eq!(thumbnail(cx), None);

    let written = crate::library::bundle_thumbnail_path(&recording);
    std::fs::create_dir_all(written.parent().unwrap()).unwrap();
    std::fs::write(&written, b"jpeg").unwrap();
    overlay.update(cx, |overlay, cx| overlay.fill_thumbnails(cx));
    assert_eq!(thumbnail(cx), Some(written));
}

#[gpui::test]
fn cards_that_leave_the_stack_release_their_decoded_thumbnails(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let overlay = cx.new(|_| Overlay::default());
    let [closed, pruned, overflowed, kept] =
        ["closed", "pruned", "overflowed", "kept"].map(|name| {
            let (recording, thumbnail) = bundle_with_thumbnail(&dir, name);
            overlay.update(cx, |overlay, cx| {
                overlay.add(recording.clone(), MediaKind::Recording, cx)
            });
            assert!(!decoded(&thumbnail, cx));
            decode(&thumbnail, cx);
            (recording, thumbnail)
        });

    overlay.update(cx, |overlay, cx| {
        let id = overlay
            .entries
            .iter()
            .find(|entry| entry.path == closed.0)
            .unwrap()
            .id;
        overlay.remove(id, cx);
        overlay.set_hidden(Capture::Screenshot, true, cx);
    });
    std::fs::remove_dir_all(&pruned.0).unwrap();
    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Screenshot, false, cx);
        overlay.set_card_limit(1, cx);
    });
    cx.run_until_parked();

    assert_eq!(paths(&overlay, cx), vec![kept.0]);
    assert!(!decoded(&closed.1, cx));
    assert!(!decoded(&pruned.1, cx));
    assert!(!decoded(&overflowed.1, cx));
    assert!(decoded(&kept.1, cx));
}

#[gpui::test]
fn a_screenshot_joins_only_a_stack_that_is_already_up(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let screenshot = dir.path().join("shot.cap").join("shot.png");
    std::fs::create_dir_all(screenshot.parent().unwrap()).unwrap();
    std::fs::write(&screenshot, b"png").unwrap();
    let recording = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());

    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Screenshot, true, cx);
        overlay.screenshot_captured(Some(&screenshot), cx);
    });
    assert!(paths(&overlay, cx).is_empty());
    assert!(overlay.read_with(cx, |overlay, _| !overlay.hidden()));

    overlay.update(cx, |overlay, cx| {
        overlay.add(recording.clone(), MediaKind::Recording, cx);
        overlay.set_hidden(Capture::Screenshot, true, cx);
        overlay.screenshot_captured(Some(&screenshot), cx);
    });
    assert_eq!(paths(&overlay, cx), vec![screenshot.clone(), recording]);
    let kind = overlay.read_with(cx, |overlay, _| overlay.entries[0].kind);
    assert_eq!(kind, MediaKind::Screenshot);

    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Screenshot, true, cx);
        overlay.screenshot_captured(None, cx);
    });
    assert_eq!(paths(&overlay, cx).len(), 2);
    assert!(overlay.read_with(cx, |overlay, _| !overlay.hidden()));
}

#[gpui::test]
fn superseded_screenshot_copies_return_to_idle(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    std::fs::write(
        &store,
        r#"{"screenshot_output":{"clipboardFormat":"image"},"general_settings":{"enableNotifications":false}}"#,
    )
    .unwrap();
    crate::store::set_test_tauri_store_path(Some(store));
    cx.update(|cx| cx.set_global(platform::TestImageWrites::default()));
    let overlay = cx.new(|_| Overlay::default());
    let recording = bundle(&dir, "recording");
    overlay.update(cx, |overlay, cx| {
        overlay.add(recording, MediaKind::Recording, cx)
    });
    let shots = [
        bundle(&dir, "shot").join("original.png"),
        dir.path().join("standalone.png"),
    ];
    let states = shots.map(|path| {
        image::RgbImage::new(4, 4).save(&path).unwrap();
        let id = overlay.update(cx, |overlay, cx| {
            overlay.screenshot_captured(Some(&path), cx);
            let id = overlay.entries[0].id;
            overlay.copy(id, cx);
            assert!(overlay.entry(id).unwrap().state.is_busy());
            id
        });
        crate::screenshot_output::clipboard::begin_copy();
        cx.run_until_parked();
        overlay.read_with(cx, |overlay, cx| {
            let entry = overlay.entry(id).unwrap();
            assert!(entry.task.is_none());
            assert_eq!(cx.global::<platform::TestImageWrites>().0.get(), 0);
            (entry.state.clone(), entry.settle.is_some())
        })
    });
    crate::store::set_test_tauri_store_path(None);
    assert_eq!(
        states,
        [(ActionState::Idle, false), (ActionState::Idle, false)]
    );
}

#[gpui::test]
fn coming_back_from_a_capture_drops_recordings_deleted_meanwhile(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let kept = bundle(&dir, "kept");
    let deleted = bundle(&dir, "deleted");
    let busy = bundle(&dir, "busy");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(kept.clone(), MediaKind::Recording, cx);
        overlay.add(deleted.clone(), MediaKind::Recording, cx);
        overlay.add(busy.clone(), MediaKind::Recording, cx);
        let id = overlay.entries[0].id;
        assert!(overlay.begin(id, ActionKind::Share, Stage::Uploading(0.), cx));
        overlay.set_hidden(Capture::Screenshot, true, cx);
    });
    std::fs::remove_dir_all(&deleted).unwrap();
    std::fs::remove_dir_all(&busy).unwrap();
    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Screenshot, false, cx)
    });
    assert_eq!(paths(&overlay, cx), vec![busy, kept]);
}

#[gpui::test]
fn one_action_at_a_time_and_closing_cancels_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());
    let (id, cancel) = overlay.update(cx, |overlay, cx| {
        overlay.add(path.clone(), MediaKind::Recording, cx);
        let id = overlay.entries[0].id;
        assert!(overlay.begin(
            id,
            ActionKind::Share,
            Stage::Rendering {
                rendered: 0,
                total: 0
            },
            cx
        ));
        assert!(!overlay.begin(id, ActionKind::Copy, Stage::Copying, cx));
        (id, overlay.cancel_flag(id))
    });
    assert!(!cancel.load(Ordering::Acquire));
    overlay.update(cx, |overlay, cx| overlay.remove(id, cx));
    assert!(cancel.load(Ordering::Acquire));
    assert!(paths(&overlay, cx).is_empty());
}

#[gpui::test]
fn an_action_on_a_deleted_recording_closes_its_card(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());
    let id = overlay.update(cx, |overlay, cx| {
        overlay.add(path.clone(), MediaKind::Recording, cx);
        overlay.entries[0].id
    });
    std::fs::remove_dir_all(&path).unwrap();
    let started = overlay.update(cx, |overlay, cx| {
        overlay.begin(id, ActionKind::Copy, Stage::Copying, cx)
    });
    assert!(!started);
    assert!(paths(&overlay, cx).is_empty());
}

#[gpui::test]
fn finished_and_failed_actions_settle_back_to_the_actions(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());
    let id = overlay.update(cx, |overlay, cx| {
        overlay.add(path.clone(), MediaKind::Recording, cx);
        let id = overlay.entries[0].id;
        overlay.set_state(id, ActionState::Done(ActionKind::Copy), cx);
        id
    });
    let state = |cx: &mut TestAppContext| {
        overlay.read_with(cx, |overlay, _| overlay.entry(id).unwrap().state.clone())
    };
    cx.executor().advance_clock(DONE_VISIBLE / 2);
    assert_eq!(state(cx), ActionState::Done(ActionKind::Copy));
    cx.executor().advance_clock(DONE_VISIBLE);
    assert_eq!(state(cx), ActionState::Idle);

    overlay.update(cx, |overlay, cx| {
        overlay.set_state(
            id,
            ActionState::Failed(ActionKind::Share, "Upload failed".into()),
            cx,
        )
    });
    cx.executor().advance_clock(DONE_VISIBLE);
    assert!(matches!(state(cx), ActionState::Failed(..)));
    cx.executor().advance_clock(FAILURE_VISIBLE);
    assert_eq!(state(cx), ActionState::Idle);
}

#[gpui::test]
fn the_card_limit_keeps_a_busy_card_over_an_idle_newer_one(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let oldest = bundle(&dir, "oldest");
    let middle = bundle(&dir, "middle");
    let newest = bundle(&dir, "newest");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(oldest.clone(), MediaKind::Recording, cx);
        let id = overlay.entries[0].id;
        assert!(overlay.begin(id, ActionKind::Share, Stage::Uploading(0.5), cx));
        overlay.add(middle.clone(), MediaKind::Recording, cx);
        overlay.set_card_limit(2, cx);
        overlay.add(newest.clone(), MediaKind::Recording, cx);
    });
    assert_eq!(paths(&overlay, cx), vec![newest, oldest]);
}

#[gpui::test]
fn a_screenshot_during_a_recording_keeps_the_stack_hidden(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let recording = bundle(&dir, "recording");
    let screenshot = dir.path().join("shot.cap").join("shot.png");
    std::fs::create_dir_all(screenshot.parent().unwrap()).unwrap();
    std::fs::write(&screenshot, b"png").unwrap();
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(recording.clone(), MediaKind::Recording, cx);
        overlay.set_hidden(Capture::Recording, true, cx);
        overlay.set_hidden(Capture::Screenshot, true, cx);
        overlay.screenshot_captured(Some(&screenshot), cx);
    });
    assert!(overlay.read_with(cx, |overlay, _| overlay.hidden()));
    assert_eq!(paths(&overlay, cx), vec![screenshot, recording]);
    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Screenshot, true, cx);
        overlay.screenshot_captured(None, cx);
    });
    assert!(overlay.read_with(cx, |overlay, _| overlay.hidden()));
    overlay.update(cx, |overlay, cx| {
        overlay.set_hidden(Capture::Recording, false, cx)
    });
    assert!(overlay.read_with(cx, |overlay, _| !overlay.hidden()));
}

#[gpui::test]
fn a_chosen_export_path_only_starts_the_card_still_waiting_for_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = bundle(&dir, "screenshot");
    let overlay = cx.new(|_| Overlay::default());
    let id = overlay.update(cx, |overlay, cx| {
        overlay.add(path.clone(), MediaKind::Screenshot, cx);
        overlay.entries[0].id
    });
    let state = |cx: &mut TestAppContext| {
        overlay.read_with(cx, |overlay, _| overlay.entry(id).unwrap().state.clone())
    };
    let destination = dir.path().join("out.png");

    overlay.update(cx, |overlay, cx| {
        overlay.save_to(id, destination.clone(), cx)
    });
    assert_eq!(state(cx), ActionState::Idle);

    overlay.update(cx, |overlay, cx| {
        assert!(overlay.begin(id, ActionKind::Save, Stage::ChoosingLocation, cx));
        overlay.save_to(id, destination.clone(), cx);
    });
    assert!(
        matches!(state(cx), ActionState::Busy(ActionKind::Save, stage) if stage != Stage::ChoosingLocation)
    );

    overlay.update(cx, |overlay, cx| overlay.remove(id, cx));
    overlay.update(cx, |overlay, cx| overlay.save_to(id, destination, cx));
    assert!(paths(&overlay, cx).is_empty());
}

#[gpui::test]
fn a_failed_export_dialog_fails_only_the_card_waiting_for_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());
    let id = overlay.update(cx, |overlay, cx| {
        overlay.add(path.clone(), MediaKind::Recording, cx);
        overlay.entries[0].id
    });
    let state = |cx: &mut TestAppContext| {
        overlay.read_with(cx, |overlay, _| overlay.entry(id).unwrap().state.clone())
    };

    overlay.update(cx, |overlay, cx| {
        overlay.dialog_failed(id, "File dialog unavailable".into(), cx)
    });
    assert_eq!(state(cx), ActionState::Idle);

    overlay.update(cx, |overlay, cx| {
        assert!(overlay.begin(id, ActionKind::Save, Stage::ChoosingLocation, cx));
        assert!(overlay.entry(id).unwrap().saving.is_some());
        overlay.dialog_failed(id, "File dialog unavailable".into(), cx);
        assert!(overlay.entry(id).unwrap().saving.is_none());
    });
    assert_eq!(
        state(cx),
        ActionState::Failed(ActionKind::Save, "File dialog unavailable".into())
    );
    assert_eq!(
        state(cx).message(MediaKind::Recording).as_deref(),
        Some("File dialog unavailable")
    );
}

#[gpui::test]
fn a_card_showing_progress_ignores_clicks_on_its_hidden_buttons(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let recording = bundle(&dir, "recording");
    let overlay = cx.new(|_| Overlay::default());
    overlay.update(cx, |overlay, cx| {
        overlay.add(recording.clone(), MediaKind::Recording, cx);
        overlay.entries[0].state = ActionState::Busy(ActionKind::Share, Stage::Uploading(0.5));
    });
    std::fs::remove_dir_all(&recording).unwrap();
    let window = cx.open_window(
        size(
            px(CARD_WIDTH + WINDOW_PADDING * 2.),
            px(CARD_HEIGHT + WINDOW_PADDING * 2.),
        ),
        |window, cx| OverlayView::new(overlay.clone(), window, cx),
    );
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });

    let edit = point(
        px(WINDOW_PADDING + 24.),
        px(WINDOW_PADDING + CARD_HEIGHT - 24.),
    );
    visual.simulate_click(edit, Modifiers::none());

    let left = overlay.read_with(&visual, |overlay, _| {
        overlay
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(left, vec![recording]);
}
