use cap_meetings::settings::{Engine, MeetingSettings};
use gpui::{Entity, TestAppContext, VisualTestContext, size};

use super::{Ask, Perm, SetupWindow, Step, resume_step};
use crate::meetings::Meetings;
use crate::meetings_ui::settings::{shared::Access, tests::install};

fn open(
    cx: &mut TestAppContext,
    initial: MeetingSettings,
    step: Step,
) -> (
    Entity<SetupWindow>,
    Entity<Meetings>,
    VisualTestContext,
    crate::meetings_ui::settings::tests::Fixture,
) {
    let (meetings, fixture) = install(cx, initial);
    let window = cx.open_window(
        size(gpui::px(super::SETUP_WIDTH), gpui::px(super::SETUP_HEIGHT)),
        |window, cx| SetupWindow::new(Some(step), None, window, cx),
    );
    let view = window.root(cx).unwrap();
    let visual = VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    (view, meetings, visual, fixture)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

#[test]
fn a_reopened_setup_resumes_where_it_was_left() {
    let fresh = MeetingSettings::default();
    assert_eq!(resume_step(&fresh, None), Step::Transcription);
    assert_eq!(resume_step(&fresh, Some(Step::Calendar)), Step::Calendar);
    assert_eq!(Step::from_slug("welcome"), Some(Step::Transcription));
    for previous in ["behavior", "ready"] {
        assert_eq!(Step::from_slug(previous), Some(Step::Calendar));
    }
    assert_eq!(Step::from_slug("unknown"), None);
    assert_eq!(
        super::progress_step(r#"{"step":"permissions"}"#),
        Some(Step::Transcription)
    );
    assert_eq!(
        super::progress_step(r#"{"version":2,"step":"permissions"}"#),
        Some(Step::Permissions)
    );
    assert_eq!(
        super::progress_step(r#"{"step":"ready"}"#),
        Some(Step::Calendar)
    );
    assert_eq!(super::progress_step("invalid"), None);
    let done = MeetingSettings {
        setup_completed: true,
        ..MeetingSettings::default()
    };
    assert_eq!(
        resume_step(&done, Some(Step::Calendar)),
        Step::Transcription
    );
    for step in Step::ALL {
        assert_eq!(Step::from_slug(step.slug()), Some(step));
    }
}

#[gpui::test]
fn setup_is_one_choice_audio_and_an_optional_calendar(cx: &mut TestAppContext) {
    let (view, meetings, mut cx, _fixture) =
        open(cx, MeetingSettings::default(), Step::Transcription);
    let next = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |v, cx| v.next(window, cx)));
    };
    view.update(&mut cx, |v, _| {
        v.mic = Access::Denied;
        v.audio = Access::NotDetermined;
        assert_eq!(
            v.steps(),
            [Step::Transcription, Step::Permissions, Step::Calendar]
        );
    });
    next(&mut cx);
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Permissions);
    view.update(&mut cx, |v, _| v.mic = Access::Denied);
    next(&mut cx);
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Permissions);
    view.update(&mut cx, |v, _| v.mic = Access::Granted);
    next(&mut cx);
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Calendar);
    cx.update(|window, cx| view.update(cx, |v, cx| v.back(window, cx)));
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Permissions);
    assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
}

#[gpui::test]
fn audio_already_allowed_requires_no_repeat_confirmation_in_general_setup(cx: &mut TestAppContext) {
    let (view, _, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Transcription);
    for audio in [Access::Granted, Access::NotNeeded, Access::Unsupported] {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.mic = Access::Granted;
                v.audio = audio;
                assert_eq!(v.steps(), [Step::Transcription, Step::Calendar]);
                v.next(window, cx);
                assert_eq!(v.step, Step::Calendar);
                v.back(window, cx);
                assert_eq!(v.step, Step::Transcription);
            })
        });
    }
}

#[gpui::test]
fn permission_revoked_while_connecting_a_calendar_returns_to_audio(cx: &mut TestAppContext) {
    let (view, meetings, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.skip_audio = true;
            v.mic = Access::Denied;
            v.next(window, cx);
            assert_eq!(v.step, Step::Permissions);
            assert_eq!(v.steps(), Step::ALL);
        })
    });
    assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
}

#[gpui::test]
fn pending_recording_skips_calendar_and_needs_a_deliberate_start(cx: &mut TestAppContext) {
    use crate::meetings::StartSource;
    let (view, meetings, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_request(None, Some(StartSource::Manual), window, cx);
            v.mic = Access::Granted;
            v.audio = Access::Granted;
            assert_eq!(v.step, Step::Permissions);
            assert_eq!(v.steps(), [Step::Transcription, Step::Permissions]);
            assert!(v.confirming_recording());
            assert!(v.can_continue());
        })
    });
    draw(&mut cx);
    for key in ["enter", "right"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(
            view.read_with(&mut cx, |v, _| v.recording.clone()),
            Some(StartSource::Manual)
        );
        assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
    }
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_request(None, None, window, cx);
            assert!(v.recording.is_none());
            assert_eq!(v.step, Step::Permissions);
            assert_eq!(v.steps(), Step::ALL);
            v.set_request(None, Some(StartSource::Manual), window, cx);
            v.set_request(Some(Step::Calendar), None, window, cx);
            assert!(v.recording.is_none());
            assert_eq!(v.step, Step::Calendar);
        })
    });
}

fn confirmation_settings() -> MeetingSettings {
    MeetingSettings {
        notifications: cap_meetings::settings::NotificationSettings {
            detected: false,
            scheduled: false,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn confirmation_sink(
    view: &Entity<SetupWindow>,
    cx: &mut VisualTestContext,
) -> flume::Receiver<crate::meetings::StartSource> {
    let (sender, receiver) = flume::unbounded();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.confirmed = Some(sender);
            v.active = false;
            v.set_request(None, Some(crate::meetings::StartSource::Manual), window, cx);
            v.mic = Access::Granted;
            v.audio = Access::Denied;
            v.cloud = crate::meetings_ui::settings::shared::CloudState::Available;
            v.local_setup = false;
            v.focus_root(window, cx);
        })
    });
    draw(cx);
    receiver
}

fn replace_recording(view: &Entity<SetupWindow>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_request(
                None,
                Some(crate::meetings::StartSource::Resume("unopened-note".into())),
                window,
                cx,
            );
        })
    });
    draw(cx);
}

#[gpui::test]
fn switching_the_note_while_the_start_button_is_pressed_cancels_that_click(
    cx: &mut TestAppContext,
) {
    use crate::meetings::StartSource;
    let (view, meetings, mut cx, _fixture) = open(cx, confirmation_settings(), Step::Permissions);
    let confirmed = confirmation_sink(&view, &mut cx);
    let position = cx.debug_bounds("meeting-setup-continue").unwrap().center();
    cx.simulate_mouse_down(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    replace_recording(&view, &mut cx);
    let current = cx.debug_bounds("meeting-setup-continue").unwrap();
    assert!(current.contains(&position));
    cx.simulate_mouse_up(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(confirmed.is_empty());
    assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
    assert!(view.read_with(&mut cx, |v, _| v.confirming_recording() && !v.finishing));
    cx.simulate_click(current.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        confirmed.try_iter().collect::<Vec<_>>(),
        [StartSource::Resume("unopened-note".into())]
    );
}

#[gpui::test]
fn double_clicking_next_needs_a_fresh_click_to_start_notes(cx: &mut TestAppContext) {
    use crate::meetings::StartSource;
    let mut initial = confirmation_settings();
    initial.transcription.engine = Engine::Cloud;
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Transcription);
    let confirmed = confirmation_sink(&view, &mut cx);
    assert!(!view.read_with(&mut cx, |v, _| v.skipping_transcription(None)));
    let next = cx.debug_bounds("meeting-setup-continue").unwrap();
    let position = gpui::point(next.right() - gpui::px(26.), next.center().y);
    cx.simulate_click(position, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(v.step, Step::Permissions);
            v.mic = Access::Granted;
            v.audio = Access::Denied;
            cx.notify();
        })
    });
    draw(&mut cx);
    assert!(view.read_with(&mut cx, |v, _| v.confirming_recording() && v.can_continue()));
    let start = cx.debug_bounds("meeting-setup-continue").unwrap();
    assert!(start.contains(&position));
    cx.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: gpui::Modifiers::none(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers: gpui::Modifiers::none(),
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    cx.run_until_parked();
    assert!(confirmed.is_empty());
    assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
    cx.simulate_click(start.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        confirmed.try_iter().collect::<Vec<_>>(),
        [StartSource::Manual]
    );
}

#[gpui::test]
fn a_held_cloud_choice_cannot_advance_a_replacement_request(cx: &mut TestAppContext) {
    let mut initial = MeetingSettings::default();
    initial.transcription.engine = Engine::Local;
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Transcription);
    let confirmed = confirmation_sink(&view, &mut cx);
    let position = cx
        .debug_bounds("meeting-setup-cloud-action")
        .unwrap()
        .center();
    cx.simulate_mouse_down(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    replace_recording(&view, &mut cx);
    let current = cx.debug_bounds("meeting-setup-cloud-action").unwrap();
    assert!(current.contains(&position));
    cx.simulate_mouse_up(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(confirmed.is_empty());
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Transcription);
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Local
    );
    cx.simulate_click(current.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Cloud
    );
    assert!(view.read_with(&mut cx, |v, _| v.confirming_recording()));
    assert!(confirmed.is_empty());
}

#[gpui::test]
fn a_new_note_needs_its_own_focused_key_press(cx: &mut TestAppContext) {
    use crate::meetings::StartSource;
    let (view, _, mut cx, _fixture) = open(cx, confirmation_settings(), Step::Permissions);
    let confirmed = confirmation_sink(&view, &mut cx);
    let focus_last = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("shift-tab");
        for _ in 0..2 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            draw(cx);
        }
        cx.update(|window, cx| {
            assert!(window.focused(cx).is_some());
            assert!(!view.read(cx).focus.is_focused(window));
        });
    };
    let up = |cx: &mut VisualTestContext, key: &str| {
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    };
    focus_last(&mut cx);
    cx.simulate_keystrokes("enter");
    replace_recording(&view, &mut cx);
    up(&mut cx, "enter");
    assert!(confirmed.is_empty());
    focus_last(&mut cx);
    cx.simulate_keystrokes("space");
    assert!(confirmed.is_empty());
    up(&mut cx, "space");
    assert_eq!(
        confirmed.try_iter().collect::<Vec<_>>(),
        [StartSource::Resume("unopened-note".into())]
    );
}

#[gpui::test]
fn a_signed_out_local_choice_requires_a_fresh_click_for_the_new_note(cx: &mut TestAppContext) {
    use crate::meetings_ui::settings::shared::CloudState;
    let mut initial = MeetingSettings::default();
    initial.transcription.engine = Engine::Cloud;
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Transcription);
    let confirmed = confirmation_sink(&view, &mut cx);
    view.update(&mut cx, |v, _| v.cloud = CloudState::SignedOut);
    draw(&mut cx);
    let position = cx
        .debug_bounds("meeting-setup-switch-engine")
        .unwrap()
        .center();
    cx.simulate_mouse_down(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    replace_recording(&view, &mut cx);
    let current = cx.debug_bounds("meeting-setup-switch-engine").unwrap();
    assert!(current.contains(&position));
    cx.simulate_mouse_up(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Cloud
    );
    assert!(!view.read_with(&mut cx, |v, _| v.local_setup));
    cx.simulate_click(current.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Local
    );
    assert!(view.read_with(&mut cx, |v, _| v.local_setup
        && v.step == Step::Transcription));
    assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
    assert!(confirmed.is_empty());
}

#[gpui::test]
fn a_held_sign_in_button_cannot_choose_cloud_when_the_account_becomes_available(
    cx: &mut TestAppContext,
) {
    use crate::meetings_ui::settings::shared::CloudState;
    let (view, meetings, mut cx, _fixture) =
        open(cx, MeetingSettings::default(), Step::Transcription);
    let confirmed = confirmation_sink(&view, &mut cx);
    view.update(&mut cx, |v, _| v.cloud = CloudState::SignedOut);
    draw(&mut cx);
    let position = cx
        .debug_bounds("meeting-setup-cloud-action")
        .unwrap()
        .center();
    cx.simulate_mouse_down(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    view.update(&mut cx, |v, _| v.cloud = CloudState::Available);
    draw(&mut cx);
    let current = cx.debug_bounds("meeting-setup-cloud-action").unwrap();
    assert!(current.contains(&position));
    cx.simulate_mouse_up(position, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Local
    );
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Transcription);
    assert!(confirmed.is_empty());
}

#[gpui::test]
fn revisiting_setup_preserves_disabled_call_detection(cx: &mut TestAppContext) {
    let initial = MeetingSettings {
        enabled: false,
        setup_completed: true,
        ..Default::default()
    };
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Calendar);
    view.update(&mut cx, |v, cx| v.finish(cx));
    cx.run_until_parked();
    assert!(!meetings.read_with(&mut cx, |m, _| m.settings().enabled));
}

#[gpui::test]
fn done_completes_setup_and_turns_notes_on(cx: &mut TestAppContext) {
    let initial = MeetingSettings {
        notifications: cap_meetings::settings::NotificationSettings {
            detected: false,
            scheduled: false,
            ..Default::default()
        },
        ..MeetingSettings::default()
    };
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Calendar);
    draw(&mut cx);
    view.update(&mut cx, |v, cx| v.finish(cx));
    cx.run_until_parked();
    let settings = meetings.read_with(&mut cx, |m, _| m.settings().clone());
    assert!(settings.setup_completed);
    assert!(settings.enabled);
    assert!(cx.update(|_, cx| {
        crate::meetings_ui::MeetingWindows::get(cx)
            .documents
            .is_some()
    }));
}

#[gpui::test]
fn the_permission_poll_runs_only_on_its_step(cx: &mut TestAppContext) {
    let (view, _meetings, mut cx, _fixture) =
        open(cx, MeetingSettings::default(), Step::Transcription);
    view.update(&mut cx, |v, _| v.visible_override = Some(true));
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Permissions, window, cx)));
    assert!(view.read_with(&mut cx, |v, _| v.poll.is_some()));
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Transcription, window, cx)));
    assert!(view.read_with(&mut cx, |v, _| v.poll.is_none()));

    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Permissions, window, cx)));
    view.update(&mut cx, |v, _| v.visible_override = Some(false));
    cx.executor()
        .advance_clock(crate::meetings_ui::settings::shared::PERMISSION_POLL * 2);
    cx.run_until_parked();
    assert!(
        view.read_with(&mut cx, |v, _| v.poll.is_none()),
        "a hidden window stops polling"
    );
}

#[gpui::test]
fn setup_leads_with_cap_and_changes_the_engine_only_on_request(cx: &mut TestAppContext) {
    use crate::meetings_ui::settings::shared::{CloudAction, CloudState};
    let (view, meetings, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Transcription, window, cx)));
    let engine = |cx: &mut VisualTestContext| {
        meetings.read_with(cx, |m, _| m.settings().transcription.engine)
    };
    view.update(&mut cx, |v, _| {
        v.active = false;
        v.cloud = CloudState::SignedOut;
    });
    draw(&mut cx);
    let primary = cx
        .debug_bounds("meeting-setup-cloud-action")
        .expect("sign in");
    let local = cx
        .debug_bounds("meeting-setup-switch-engine")
        .expect("local option");
    assert!(primary.bottom() < local.top());
    assert!(primary.size.height > local.size.height);
    assert_eq!(engine(&mut cx), Engine::Local);
    cx.update(|_, cx| {
        use crate::sign_in::{SignIn, SignInEvent, SignInOrigin, SignInOutcome};
        SignIn::global(cx).update(cx, |_, cx| {
            cx.emit(SignInEvent::Finished {
                origin: SignInOrigin::Settings,
                outcome: SignInOutcome::SignedIn,
            });
        });
    });
    cx.run_until_parked();
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-setup-cloud-action").is_none());
    assert_eq!(
        view.read_with(&mut cx, |v, _| v.cloud),
        CloudState::Checking
    );
    view.update(&mut cx, |v, cx| {
        v.run_cloud_action(CloudAction::UseCloud, cx);
        v.cloud = CloudState::Available;
    });
    draw(&mut cx);
    assert_eq!(engine(&mut cx), Engine::Local);
    let use_cloud = cx
        .debug_bounds("meeting-setup-cloud-action")
        .expect("use cloud");
    cx.simulate_click(use_cloud.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(engine(&mut cx), Engine::Cloud);
    assert_ne!(view.read_with(&mut cx, |v, _| v.step), Step::Transcription);
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Calendar, window, cx)));
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Transcription, window, cx)));
    assert_eq!(
        engine(&mut cx),
        Engine::Cloud,
        "coming back keeps the choice"
    );
    draw(&mut cx);
    let local = cx.debug_bounds("meeting-setup-switch-engine").unwrap();
    cx.simulate_click(local.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(engine(&mut cx), Engine::Local);
    assert!(view.read_with(&mut cx, |v, _| v.local_setup));
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-setup-cloud-action").is_none());
    for engine in [Engine::Cloud, Engine::Local] {
        meetings.update(&mut cx, |m, cx| {
            m.update_settings(|s| s.transcription.engine = engine, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(&mut cx, |v, _| v.local_setup),
            engine == Engine::Local
        );
    }
}

#[gpui::test]
fn skipping_transcription_requires_the_explicit_link(cx: &mut TestAppContext) {
    let (view, _, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Transcription);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.cloud = crate::meetings_ui::settings::shared::CloudState::SignedOut;
            v.mic = Access::Denied;
            v.focus_root(window, cx);
        })
    });
    draw(&mut cx);
    for key in ["enter", "right"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Transcription);
    }
    let later = cx.debug_bounds("meeting-setup-continue").unwrap();
    cx.simulate_click(later.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_ne!(view.read_with(&mut cx, |v, _| v.step), Step::Transcription);
}

#[gpui::test]
fn learning_about_local_transcription_never_changes_the_engine_or_advances_setup(
    cx: &mut TestAppContext,
) {
    let mut initial = MeetingSettings::default();
    initial.transcription.engine = Engine::Cloud;
    let (view, meetings, mut cx, _fixture) = open(cx, initial.clone(), Step::Transcription);
    view.update(&mut cx, |v, _| {
        v.active = false;
        v.cloud = crate::meetings_ui::settings::shared::CloudState::SignedOut;
    });
    let toggle = |cx: &mut VisualTestContext| {
        let button = cx.debug_bounds("meeting-local-info").expect("Learn more");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    };
    for dark in [false, true] {
        view.update(&mut cx, |v, _| {
            v.theme = if dark {
                crate::theme::Theme::dark()
            } else {
                crate::theme::Theme::light()
            };
        });
        draw(&mut cx);
        let choice = cx.debug_bounds("meeting-setup-switch-engine").unwrap();
        let learn = cx.debug_bounds("meeting-local-info").unwrap();
        assert!(learn.left() >= choice.right() || learn.top() >= choice.bottom());
        toggle(&mut cx);
        assert!(cx.debug_bounds("meeting-local-explanation").is_some());
        assert!(cx.debug_bounds("meeting-setup-cloud-action").is_none());
        assert!(!view.read_with(&mut cx, |v, _| v.local_setup));
        cx.simulate_keystrokes("right");
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert!(cx.debug_bounds("meeting-local-explanation").is_none());
        assert!(cx.debug_bounds("meeting-setup-cloud-action").is_some());
        assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Transcription);
        assert_eq!(
            meetings.read_with(&mut cx, |m, _| m.settings().clone()),
            initial
        );
    }
    view.update(&mut cx, |v, _| {
        v.cloud = crate::meetings_ui::settings::shared::CloudState::Available
    });
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-setup-continue").is_some());
    toggle(&mut cx);
    assert!(cx.debug_bounds("meeting-setup-continue").is_none());
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(!v.can_continue());
            v.next(window, cx);
            assert_eq!(v.step, Step::Transcription);
            assert_eq!(v.settings.transcription.engine, Engine::Cloud);
        })
    });
    toggle(&mut cx);
    assert!(cx.debug_bounds("meeting-setup-continue").is_some());
    view.update(&mut cx, |v, cx| v.choose_local(cx));
    draw(&mut cx);
    toggle(&mut cx);
    assert!(cx.debug_bounds("meeting-local-explanation").is_some());
    toggle(&mut cx);
    assert!(cx.debug_bounds("meeting-local-explanation").is_none());
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Local
    );
}

#[gpui::test]
fn setup_shows_both_calendar_providers_and_keeps_link_entry_private(cx: &mut TestAppContext) {
    use crate::meetings_ui::settings::accounts::{self, LinkForm, Phase};
    let (view, meetings, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    view.update(&mut cx, |v, _| v.active = false);
    draw(&mut cx);
    let rows = cx.update(|_, cx| accounts::rows(cx));
    assert_eq!(rows.len(), 2);
    for row in rows {
        let target = match row.provider {
            crate::meetings::accounts::Provider::Google => "meeting-setup-account-google",
            crate::meetings::accounts::Provider::Microsoft => "meeting-setup-account-microsoft",
        };
        let bounds = cx.debug_bounds(target).expect("provider action");
        assert!(bounds.size.width > gpui::px(0.));
        if row.phase == Phase::Unavailable {
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(
                view.read_with(&mut cx, |v, _| v.link_form),
                LinkForm::Closed
            );
        }
    }
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.toggle_link(LinkForm::Other, window, cx);
            v.url_draft = "invalid".into();
            v.add_link(window, cx);
            assert!(v.add_error.is_some());
            v.toggle_link(LinkForm::Other, window, cx);
            assert!(
                v.link_form == LinkForm::Closed && v.url_draft.is_empty() && v.add_error.is_none()
            );
        })
    });
    assert!(meetings.read_with(&mut cx, |m, _| m.calendar_sources().is_empty()));
}

#[gpui::test]
fn escape_forgets_the_link_even_if_the_field_was_emptied_by_hand(cx: &mut TestAppContext) {
    use crate::meetings_ui::settings::accounts::LinkForm;
    cx.update(crate::ui::bind_text_input_keys);
    let (view, _, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    let show = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |v, cx| v.toggle_link(LinkForm::Other, window, cx)));
        draw(cx);
    };
    let input = view.read_with(&mut cx, |v, _| v.url_input.clone());
    input.update(&mut cx, |input, cx| {
        input.set_text("https://example.invalid/private.ics", cx)
    });
    show(&mut cx);
    cx.simulate_keystrokes("backspace");
    assert!(input.read_with(&mut cx, |input, _| input.is_empty()));
    cx.simulate_keystrokes("escape");
    assert_eq!(
        view.read_with(&mut cx, |v, _| v.link_form),
        LinkForm::Closed
    );
    show(&mut cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    assert!(input.read_with(&mut cx, |input, _| input.is_empty()));
}

#[gpui::test]
fn the_link_button_adds_the_calendar_and_clears_the_field(cx: &mut TestAppContext) {
    use crate::meetings_ui::settings::accounts::LinkForm;
    let (view, meetings, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    let url = "webcal://example.invalid/other.ics";
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.toggle_link(LinkForm::Other, window, cx);
            v.url_input.update(cx, |input, cx| {
                input.set_text(url, cx);
                cx.emit(crate::ui::TextInputEvent::Changed);
            });
        });
    });
    cx.run_until_parked();
    draw(&mut cx);
    let add = cx
        .debug_bounds("meeting-setup-link-connect")
        .expect("add calendar");
    cx.simulate_click(add.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(view.read_with(&mut cx, |v, cx| {
        v.link_form == LinkForm::Closed
            && v.url_draft.is_empty()
            && v.url_input.read(cx).text().is_empty()
    }));
    let expected = "https://example.invalid/other.ics";
    let added = meetings.read_with(&mut cx, |m, _| {
            m.calendar_sources().iter().any(|source| {
                matches!(&source.config, crate::meetings::SourceConfig::Ics { url } if url == expected)
            })
        });
    assert!(added);
}

fn add_google_calendars(meetings: &Entity<Meetings>, cx: &mut VisualTestContext) {
    use crate::meetings::accounts::Provider;

    meetings.update(cx, |m, cx| {
        let id = m.add_calendar_account_for_tests(Provider::Google, "work@example.invalid");
        m.set_account_list_for_tests(
            &id,
            &[
                ("work", "Work", true),
                ("private", "Personal", false),
                ("shared", "Project", true),
                ("holidays", "Holidays", false),
                ("team", "Team", false),
                ("elsewhere", "Another team's calendar", false),
            ],
        );
        cx.emit(crate::meetings::MeetingEvent::CalendarChanged);
    });
}

#[gpui::test]
fn google_calendar_choices_survive_paging_and_require_confirmation(cx: &mut TestAppContext) {
    let (view, meetings, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    view.update(&mut cx, |v, _| v.active = false);
    add_google_calendars(&meetings, &mut cx);
    let click = |cx: &mut VisualTestContext, target: &'static str| {
        draw(cx);
        let bounds = cx.debug_bounds(target).expect(target);
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| crate::ui::keyboard_nav::active(window, cx)));
    };
    click(&mut cx, "calendar-picker-item-0");
    click(&mut cx, "calendar-picker-next");
    click(&mut cx, "calendar-picker-item-5");
    click(&mut cx, "calendar-picker-prev");
    meetings.read_with(&mut cx, |m, _| {
        let account = &m.calendar_sources()[0];
        assert!(account.needs_calendar_selection());
        assert!(account.status.calendars[0].subscribed);
        assert!(!account.status.calendars[5].subscribed);
    });
    click(&mut cx, "calendar-picker-save");
    meetings.read_with(&mut cx, |m, _| {
        let account = &m.calendar_sources()[0];
        assert!(!account.needs_calendar_selection());
        assert_eq!(
            account
                .status
                .calendars
                .iter()
                .filter(|cal| cal.subscribed)
                .map(|cal| cal.id.as_str())
                .collect::<Vec<_>>(),
            ["shared", "elsewhere"]
        );
    });
    draw(&mut cx);
    assert!(cx.debug_bounds("calendar-picker-save").is_none());
    assert!(cx.debug_bounds("meeting-setup-account-microsoft").is_some());
}

#[gpui::test]
fn keyboard_calendar_paging_focuses_the_first_choice_and_enter_saves(cx: &mut TestAppContext) {
    let initial = MeetingSettings {
        notifications: cap_meetings::settings::NotificationSettings {
            detected: false,
            scheduled: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Calendar);
    view.update(&mut cx, |v, _| {
        v.active = false;
        v.mic = Access::Granted;
    });
    add_google_calendars(&meetings, &mut cx);
    let root = view.read_with(&mut cx, |v, _| v.focus_handle().clone());
    cx.update(|window, cx| window.focus(&root, cx));
    draw(&mut cx);
    let press = |cx: &mut VisualTestContext, key: &str| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        draw(cx);
    };
    for key in ["right", "enter"] {
        press(&mut cx, key);
        assert!(!meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
        assert!(cx.debug_bounds("calendar-picker-save").is_some());
    }
    cx.simulate_keystrokes("shift-tab");
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        draw(&mut cx);
    }
    for _ in 0..3 {
        press(&mut cx, "shift-tab");
    }
    press(&mut cx, "enter");
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Calendar);
    assert!(cx.debug_bounds("calendar-picker-item-5").is_some());
    assert!(cx.debug_bounds("calendar-picker-next").is_none());
    press(&mut cx, "enter");
    press(&mut cx, "tab");
    press(&mut cx, "enter");
    assert!(cx.debug_bounds("calendar-picker-item-0").is_some());
    press(&mut cx, "space");
    for _ in 0..6 {
        press(&mut cx, "tab");
    }
    press(&mut cx, "enter");
    assert!(cx.update(|window, _| root.is_focused(window)));
    assert_eq!(view.read_with(&mut cx, |v, _| v.step), Step::Calendar);
    meetings.read_with(&mut cx, |m, _| {
        let account = &m.calendar_sources()[0];
        assert!(!account.needs_calendar_selection());
        assert_eq!(
            account
                .status
                .calendars
                .iter()
                .filter(|cal| cal.subscribed)
                .map(|cal| cal.id.as_str())
                .collect::<Vec<_>>(),
            ["shared", "elsewhere"]
        );
    });
    press(&mut cx, "enter");
    assert!(meetings.read_with(&mut cx, |m, _| m.settings().setup_completed));
}

#[gpui::test]
fn opening_or_refocusing_setup_does_not_replay_the_step_transition(cx: &mut TestAppContext) {
    use std::time::Duration;

    let (view, _, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Calendar);
    view.update(&mut cx, |v, cx| {
        v.active = true;
        assert_eq!(v.step_offset(Duration::ZERO, cx), 0.);
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.back(window, cx)));
    view.update(&mut cx, |v, cx| {
        v.active = true;
        if !cx.reduce_motion() {
            assert!(v.step_offset(Duration::ZERO, cx) < 0.);
        }
        v.active = false;
        assert_eq!(v.step_offset(Duration::ZERO, cx), 0.);
        v.active = true;
        assert_eq!(v.step_offset(Duration::from_millis(250), cx), 0.);
    });
}

#[gpui::test]
fn setup_shows_both_audio_permissions_together_without_accessibility(cx: &mut TestAppContext) {
    let (view, _, mut cx, _fixture) = open(cx, MeetingSettings::default(), Step::Permissions);
    view.update(&mut cx, |v, _| {
        v.mic = Access::NotDetermined;
        v.audio = Access::NotDetermined;
    });
    draw(&mut cx);
    for (row, description) in [
        ("meeting-perm-row-mic", "meeting-perm-description-mic"),
        ("meeting-perm-row-audio", "meeting-perm-description-audio"),
    ] {
        let row = cx.debug_bounds(row).unwrap();
        let description = cx.debug_bounds(description).unwrap();
        assert!(description.bottom() + gpui::px(12.) <= row.bottom());
    }
    let mic = cx.debug_bounds("meeting-perm-action-mic").unwrap();
    let audio = cx.debug_bounds("meeting-perm-action-audio").unwrap();
    assert!(mic.bottom() < audio.top());
    assert_eq!(mic.right(), audio.right());
    assert!(cx.debug_bounds("meeting-perm-row-ax").is_none());
    assert!(!view.read_with(&mut cx, |v, _| v.can_continue()));
    view.update(&mut cx, |v, _| {
        v.mic = Access::Granted;
        v.audio = Access::Unsupported;
    });
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-perm-status-mic").is_some());
    assert!(cx.debug_bounds("meeting-perm-status-audio").is_some());
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_none());
    assert!(view.read_with(&mut cx, |v, _| v.can_continue()));
    view.update(&mut cx, |v, _| {
        v.mic = Access::Denied;
        v.audio = Access::NotNeeded;
    });
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-perm-action-mic").is_some());
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_none());
    assert!(!view.read_with(&mut cx, |v, _| v.can_continue()));
}

#[gpui::test]
fn computer_audio_shows_where_the_request_stands(cx: &mut TestAppContext) {
    let (view, _meetings, mut cx, _fixture) =
        open(cx, MeetingSettings::default(), Step::Permissions);
    let audio = Perm::Audio.index();
    view.update(&mut cx, |v, _| {
        v.mic = Access::Granted;
        v.audio = Access::NotDetermined;
        v.asks[audio] = Ask::Waiting;
    });
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-perm-status-audio").is_some());
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_none());
    view.update(&mut cx, |v, cx| v.audio_answered(Access::NotDetermined, cx));
    assert_eq!(
        view.read_with(&mut cx, |v, _| v.asks[audio]),
        Ask::NoAnswer,
        "a request that comes back unanswered says so instead of resetting"
    );
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_some());
    assert!(cx.debug_bounds("meeting-perm-settings-audio").is_some());
    view.update(&mut cx, |v, cx| {
        v.apply_sweep((Access::Denied, v.calendar), cx)
    });
    assert_eq!(view.read_with(&mut cx, |v, _| v.asks[audio]), Ask::Idle);
    assert_eq!(view.read_with(&mut cx, |v, _| v.audio), Access::Denied);
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-perm-settings-audio").is_none());
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_some());
    view.update(&mut cx, |v, _| v.asks[audio] = Ask::InSettings);
    draw(&mut cx);
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_some());
    view.update(&mut cx, |v, cx| v.audio_answered(Access::Granted, cx));
    draw(&mut cx);
    assert!(view.read_with(&mut cx, |v, _| v.audio.ready()));
    assert!(cx.debug_bounds("meeting-perm-status-audio").is_some());
    assert!(cx.debug_bounds("meeting-perm-action-audio").is_none());
    assert!(cx.debug_bounds("meeting-perm-settings-audio").is_none());
}

#[gpui::test]
fn leaving_the_step_drops_a_pending_prompt_wait(cx: &mut TestAppContext) {
    let (view, _meetings, mut cx, _fixture) =
        open(cx, MeetingSettings::default(), Step::Permissions);
    let audio = Perm::Audio.index();
    view.update(&mut cx, |v, _| v.asks[audio] = Ask::Waiting);
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Transcription, window, cx)));
    assert_eq!(view.read_with(&mut cx, |v, _| v.asks[audio]), Ask::Idle);
    view.update(&mut cx, |v, _| v.mic = Access::Granted);
    cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Permissions, window, cx)));
    let revision = view.read_with(&mut cx, |v, _| v.step_revision);
    assert_eq!(revision, 2, "every step change replays the entrance");
}

#[gpui::test]
fn every_step_renders_in_both_appearances(cx: &mut TestAppContext) {
    let (view, _meetings, mut cx, _fixture) =
        open(cx, MeetingSettings::default(), Step::Transcription);
    for dark in [false, true] {
        view.update(&mut cx, |v, _| {
            v.theme = if dark {
                crate::theme::Theme::dark()
            } else {
                crate::theme::Theme::light()
            };
            v.mic = Access::Granted;
            v.link_form = super::LinkForm::Other;
        });
        for step in Step::ALL {
            cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(step, window, cx)));
            draw(&mut cx);
        }
        cx.update(|window, cx| view.update(cx, |v, cx| v.go_to(Step::Transcription, window, cx)));
    }
}

#[gpui::test]
fn use_cap_cloud_in_setup_on_a_slow_computer_switches_the_engine(cx: &mut TestAppContext) {
    crate::meetings::device::TEST_CLASS.with(|c| c.set(crate::meetings::device::Class::IntelMac));
    let initial = MeetingSettings {
        setup_completed: true,
        ..MeetingSettings::default()
    };
    let (view, meetings, mut cx, _fixture) = open(cx, initial, Step::Transcription);
    view.update(&mut cx, |v, _| {
        v.cloud = crate::meetings_ui::settings::shared::CloudState::Available
    });
    draw(&mut cx);
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Local
    );
    view.update(&mut cx, |v, cx| {
        v.run_cloud_action(
            crate::meetings_ui::settings::shared::CloudAction::UseCloud,
            cx,
        )
    });
    assert_eq!(
        meetings.read_with(&mut cx, |m, _| m.settings().transcription.engine),
        Engine::Cloud
    );
    draw(&mut cx);
    crate::meetings::device::TEST_CLASS.with(|c| c.set(crate::meetings::device::Class::Capable));
}
