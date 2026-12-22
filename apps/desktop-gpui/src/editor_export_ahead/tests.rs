use super::policy::{
    EditorConditions, FIRST_RETRY_DELAY, IDLE_DELAY, MIN_FREE_DISK_BYTES, PolicyAction,
    PolicyInputs, PolicyMachine, PowerSource, RunCompletion, StartReason, SystemConditions,
    ThermalState,
};
use super::*;

fn good_system() -> SystemConditions {
    SystemConditions {
        low_power_mode: false,
        power_source: PowerSource::Ac,
        thermal_state: ThermalState::Nominal,
        cache_free_bytes: Some(MIN_FREE_DISK_BYTES),
    }
}

fn good_editor(spec: u64) -> EditorConditions {
    EditorConditions {
        setting_enabled: true,
        media_ready: true,
        playing: false,
        dragging: false,
        recording_active: false,
        export_running: false,
        upload_running: false,
        import_running: false,
        eligible_spec: Some(spec),
    }
}

fn good_inputs(spec: u64) -> PolicyInputs {
    PolicyInputs {
        editor: good_editor(spec),
        system: good_system(),
    }
}

fn with_editor(mut f: impl FnMut(&mut EditorConditions)) -> PolicyInputs {
    let mut editor = good_editor(1);
    f(&mut editor);
    PolicyInputs {
        editor,
        system: good_system(),
    }
}

fn with_system(mut f: impl FnMut(&mut SystemConditions)) -> PolicyInputs {
    let mut system = good_system();
    f(&mut system);
    PolicyInputs {
        editor: good_editor(1),
        system,
    }
}

#[test]
fn waits_full_idle_delay_before_starting() {
    let t0 = Instant::now();
    let mut policy = PolicyMachine::new(t0);
    let inputs = good_inputs(1);

    assert_eq!(
        policy.evaluate(inputs, t0),
        PolicyAction::WaitUntil(t0 + IDLE_DELAY)
    );
    assert_eq!(
        policy.evaluate(inputs, t0 + Duration::from_millis(2999)),
        PolicyAction::WaitUntil(t0 + IDLE_DELAY)
    );
    assert_eq!(
        policy.evaluate(inputs, t0 + IDLE_DELAY),
        PolicyAction::Start {
            fingerprint: 1,
            reason: StartReason::Idle,
        }
    );
}

#[test]
fn every_start_condition_is_required() {
    let t0 = Instant::now();
    let t_idle = t0 + IDLE_DELAY;

    let blocked_cases: Vec<(&str, PolicyInputs)> = vec![
        (
            "setting disabled",
            with_editor(|e| e.setting_enabled = false),
        ),
        ("media not ready", with_editor(|e| e.media_ready = false)),
        ("playing", with_editor(|e| e.playing = true)),
        ("dragging", with_editor(|e| e.dragging = true)),
        (
            "recording active",
            with_editor(|e| e.recording_active = true),
        ),
        ("export running", with_editor(|e| e.export_running = true)),
        ("upload running", with_editor(|e| e.upload_running = true)),
        ("import running", with_editor(|e| e.import_running = true)),
        ("ineligible spec", with_editor(|e| e.eligible_spec = None)),
        ("low power mode", with_system(|s| s.low_power_mode = true)),
        (
            "battery at 50 percent",
            with_system(|s| s.power_source = PowerSource::Battery { percent: Some(50) }),
        ),
        (
            "battery unknown percent",
            with_system(|s| s.power_source = PowerSource::Battery { percent: None }),
        ),
        (
            "power source unknown",
            with_system(|s| s.power_source = PowerSource::Unknown),
        ),
        (
            "thermal serious",
            with_system(|s| s.thermal_state = ThermalState::Serious),
        ),
        (
            "thermal critical",
            with_system(|s| s.thermal_state = ThermalState::Critical),
        ),
        (
            "free space below 10 GiB",
            with_system(|s| s.cache_free_bytes = Some(MIN_FREE_DISK_BYTES - 1)),
        ),
        (
            "free space unknown",
            with_system(|s| s.cache_free_bytes = None),
        ),
    ];

    for (label, inputs) in blocked_cases {
        let mut policy = PolicyMachine::new(t0);
        assert_eq!(
            policy.evaluate(inputs, t_idle),
            PolicyAction::None,
            "{label}"
        );
    }

    let mut battery_51 = PolicyMachine::new(t0);
    assert_eq!(
        battery_51.evaluate(
            with_system(|s| {
                s.power_source = PowerSource::Battery { percent: Some(51) };
                s.thermal_state = ThermalState::Fair;
            }),
            t_idle,
        ),
        PolicyAction::Start {
            fingerprint: 1,
            reason: StartReason::Idle,
        }
    );
}

#[test]
fn every_yield_reason_stops_an_active_run_once() {
    let t0 = Instant::now();
    let t_start = t0 + IDLE_DELAY;
    let t_yield = t_start + Duration::from_millis(50);

    let yield_cases: Vec<(PolicyInputs, YieldReason)> = vec![
        (
            with_editor(|e| e.setting_enabled = false),
            YieldReason::Disabled,
        ),
        (
            with_editor(|e| e.media_ready = false),
            YieldReason::MediaNotReady,
        ),
        (with_editor(|e| e.playing = true), YieldReason::Playing),
        (with_editor(|e| e.dragging = true), YieldReason::Dragging),
        (
            with_editor(|e| e.recording_active = true),
            YieldReason::RecordingActive,
        ),
        (
            with_editor(|e| e.export_running = true),
            YieldReason::ExportRunning,
        ),
        (
            with_editor(|e| e.upload_running = true),
            YieldReason::UploadRunning,
        ),
        (
            with_editor(|e| e.import_running = true),
            YieldReason::ImportRunning,
        ),
        (
            with_system(|s| s.low_power_mode = true),
            YieldReason::LowPowerMode,
        ),
        (
            with_system(|s| s.power_source = PowerSource::Battery { percent: Some(40) }),
            YieldReason::BatteryPower,
        ),
        (
            with_system(|s| s.thermal_state = ThermalState::Serious),
            YieldReason::ThermalState,
        ),
        (
            with_system(|s| s.cache_free_bytes = Some(MIN_FREE_DISK_BYTES - 1)),
            YieldReason::LowDiskSpace,
        ),
        (
            with_editor(|e| e.eligible_spec = None),
            YieldReason::IneligibleSpec,
        ),
        (good_inputs(2), YieldReason::SpecChanged),
    ];

    for (next_inputs, expected) in yield_cases {
        let mut policy = PolicyMachine::new(t0);
        assert_eq!(
            policy.evaluate(good_inputs(1), t_start),
            PolicyAction::Start {
                fingerprint: 1,
                reason: StartReason::Idle,
            }
        );
        assert_eq!(
            policy.evaluate(next_inputs, t_yield),
            PolicyAction::Yield(expected)
        );
        assert_eq!(
            policy.evaluate(next_inputs, t_yield + Duration::from_millis(10)),
            PolicyAction::None
        );
    }
}

#[test]
fn every_interaction_yields_immediately_and_resumes_after_three_idle_seconds() {
    let kinds = [
        InteractionKind::Edit,
        InteractionKind::Seek,
        InteractionKind::Scrub,
        InteractionKind::Drag,
        InteractionKind::Playback,
        InteractionKind::KeyPress,
        InteractionKind::Pointer,
        InteractionKind::SettingsChanged,
    ];
    for kind in kinds {
        let t0 = Instant::now();
        let t_start = t0 + IDLE_DELAY;
        let mut policy = PolicyMachine::new(t0);
        assert_eq!(
            policy.evaluate(good_inputs(1), t_start),
            PolicyAction::Start {
                fingerprint: 1,
                reason: StartReason::Idle,
            }
        );

        let t_interact = t_start + Duration::from_millis(200);
        assert_eq!(
            policy.note_interaction(kind, t_interact),
            Some(YieldReason::Interaction(kind))
        );
        assert_eq!(
            policy.note_interaction(kind, t_interact + Duration::from_millis(5)),
            None
        );
        policy.on_run_finished(1, RunCompletion::Stopped, t_interact);

        assert_eq!(
            policy.evaluate(good_inputs(1), t_interact + Duration::from_secs(2)),
            PolicyAction::WaitUntil(t_interact + Duration::from_millis(5) + IDLE_DELAY)
        );
        assert_eq!(
            policy.evaluate(
                good_inputs(1),
                t_interact + Duration::from_millis(5) + IDLE_DELAY
            ),
            PolicyAction::Start {
                fingerprint: 1,
                reason: StartReason::ResumedAfterYield,
            }
        );
    }
}

#[test]
fn restarts_when_settings_or_project_change_and_never_busy_loops() {
    let t0 = Instant::now();
    let t1 = t0 + IDLE_DELAY;
    let mut policy = PolicyMachine::new(t0);

    assert_eq!(
        policy.evaluate(good_inputs(10), t1),
        PolicyAction::Start {
            fingerprint: 10,
            reason: StartReason::Idle,
        }
    );
    policy.on_run_finished(10, RunCompletion::Ready, t1);
    assert!(policy.is_ready_for(10));

    for step in 0..10 {
        assert_eq!(
            policy.evaluate(good_inputs(10), t1 + Duration::from_secs(step)),
            PolicyAction::None
        );
    }

    let t_edit = t1 + Duration::from_secs(20);
    assert_eq!(policy.note_interaction(InteractionKind::Edit, t_edit), None);
    assert_eq!(
        policy.evaluate(good_inputs(20), t_edit + Duration::from_secs(1)),
        PolicyAction::WaitUntil(t_edit + IDLE_DELAY)
    );
    assert_eq!(
        policy.evaluate(good_inputs(20), t_edit + IDLE_DELAY),
        PolicyAction::Start {
            fingerprint: 20,
            reason: StartReason::SettingsOrProjectChanged,
        }
    );

    policy.on_run_finished(20, RunCompletion::Unsupported, t_edit + IDLE_DELAY);
    assert_eq!(
        policy.evaluate(good_inputs(20), t_edit + Duration::from_secs(10)),
        PolicyAction::None
    );

    let t_fail = t_edit + Duration::from_secs(20);
    assert_eq!(
        policy.evaluate(good_inputs(30), t_fail),
        PolicyAction::Start {
            fingerprint: 30,
            reason: StartReason::SettingsOrProjectChanged,
        }
    );
    policy.on_run_finished(30, RunCompletion::Failed, t_fail);
    for step in 1..=5 {
        assert_eq!(
            policy.evaluate(good_inputs(30), t_fail + Duration::from_secs(step)),
            PolicyAction::None
        );
    }

    policy.invalidate_cache();
    assert_eq!(
        policy.evaluate(good_inputs(30), t_fail + Duration::from_secs(6)),
        PolicyAction::Start {
            fingerprint: 30,
            reason: StartReason::Idle,
        }
    );
}

#[test]
fn failed_runs_are_retried_with_growing_delays() {
    let start = PolicyAction::Start {
        fingerprint: 7,
        reason: StartReason::Idle,
    };
    let t0 = Instant::now();
    let mut now = t0 + IDLE_DELAY;
    let mut policy = PolicyMachine::new(t0);
    assert_eq!(policy.evaluate(good_inputs(7), now), start);

    for doublings in [0, 1, 2, 3, 4, 4] {
        policy.on_run_finished(7, RunCompletion::Failed, now);
        let retry_at = now + FIRST_RETRY_DELAY * (1 << doublings);
        assert_eq!(policy.retry_at(), Some(retry_at));
        let too_early = retry_at.checked_sub(Duration::from_secs(1)).unwrap();
        assert_eq!(
            policy.evaluate(good_inputs(7), too_early),
            PolicyAction::None
        );
        now = retry_at;
        assert_eq!(policy.evaluate(good_inputs(7), now), start);
    }

    assert!(!policy.is_unsupported_for(7));
    policy.on_run_finished(7, RunCompletion::Unsupported, now);
    assert!(policy.is_unsupported_for(7));
    assert!(!policy.is_unsupported_for(8));
    assert_eq!(policy.retry_at(), None);
    assert_eq!(
        policy.evaluate(good_inputs(7), now + Duration::from_secs(24 * 60 * 60)),
        PolicyAction::None
    );
}

#[test]
fn evicted_exports_are_prepared_again_but_unsupported_ones_are_not() {
    let t0 = Instant::now();
    let now = t0 + IDLE_DELAY;
    for (outcome, starts_again) in [
        (RunCompletion::Ready, true),
        (RunCompletion::Unsupported, false),
    ] {
        let mut policy = PolicyMachine::new(t0);
        policy.evaluate(good_inputs(7), now);
        policy.on_run_finished(7, outcome, now);
        policy.forget_ready();
        assert!(!policy.is_ready_for(7));
        assert_eq!(
            matches!(
                policy.evaluate(good_inputs(7), now),
                PolicyAction::Start { .. }
            ),
            starts_again
        );
    }
}

#[test]
fn an_export_evicted_as_its_preparation_ends_is_not_ready() {
    let dir = tempfile::tempdir().unwrap();
    let mut ahead = EditorExportAhead::new();
    let cache = SegmentCache::open(dir.path().to_path_buf(), u64::MAX).unwrap();
    std::fs::write(cache.video_path(&[1; 32]), b"segment").unwrap();
    SegmentCache::open(dir.path().to_path_buf(), 0).unwrap();
    assert!(!cache.video_path(&[1; 32]).exists());

    ahead.finish_run(7, RunCompletion::Ready);
    assert!(!ahead.policy.is_ready_for(7));
}

#[tokio::test]
async fn exports_wait_only_briefly_for_the_preparation_to_stop() {
    let (finished_tx, finished_rx) = tokio::sync::watch::channel(false);
    let mut export = ForegroundExport::after(Some(finished_rx.clone()));
    assert!(export_in_progress());
    let acquired = try_acquire_global_run(
        u64::MAX - 2,
        "/recordings/a.cap".into(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Mutex::new(None)),
    );
    assert!(acquired.is_none());
    assert_eq!(
        export.wait_for_preparation(&AtomicBool::new(true)).await,
        Err("Export cancelled".to_string())
    );

    let mut export = ForegroundExport::after(Some(finished_rx.clone()));
    assert_eq!(
        export
            .wait_for_preparation_within(&AtomicBool::new(false), Duration::ZERO)
            .await,
        Ok(())
    );

    let mut export = ForegroundExport::after(Some(finished_rx));
    finished_tx.send(true).unwrap();
    assert_eq!(
        export.wait_for_preparation(&AtomicBool::new(false)).await,
        Ok(())
    );
}

#[test]
fn playback_in_any_editor_restarts_the_countdown() {
    let mut ahead = EditorExportAhead::new();
    let before = ahead.policy.idle_deadline();
    std::thread::sleep(Duration::from_millis(2));
    note_activity(InteractionKind::Playback);
    ahead.sync_activity();
    assert!(ahead.policy.idle_deadline() > before);
}

gpui::actions!(export_ahead_tests, [SelectEverything]);

struct EditorHost {
    editor: gpui::Entity<EditorWindow>,
    _project: tempfile::TempDir,
}

impl gpui::Render for EditorHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        let editor = self.editor.downgrade();
        gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| install_window_input_listeners(editor.clone(), window),
        )
    }
}

fn open_editor(
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<EditorWindow>, &mut gpui::VisualTestContext) {
    cx.update(crate::session::RecordingSession::init);
    let project = tempfile::tempdir().unwrap();
    let (host, cx) = cx.add_window_view(move |window, cx| EditorHost {
        editor: gpui::AppContext::new(cx, |cx| {
            EditorWindow::new(project.path().into(), window, cx)
        }),
        _project: project,
    });
    (host.read_with(cx, |host, _| host.editor.clone()), cx)
}

#[gpui::test]
fn closing_an_editor_that_plays_restarts_the_countdown(cx: &mut gpui::TestAppContext) {
    let mut ahead = EditorExportAhead::new();
    let (editor, cx) = open_editor(cx);
    let before = Instant::now();
    editor.update(cx, |editor, _| {
        editor.playing = true;
        editor.stop_export_ahead(YieldReason::EditorClosed);
    });
    ahead.sync_activity();
    assert!(ahead.policy.idle_deadline() >= before + IDLE_DELAY);
}

#[gpui::test]
fn a_shortcut_that_runs_an_action_restarts_the_countdown(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.on_action(|_: &SelectEverything, _| {});
        cx.bind_keys([gpui::KeyBinding::new("ctrl-a", SelectEverything, None)]);
    });
    let (editor, cx) = open_editor(cx);
    let before = editor.update_in(cx, |editor, window, cx| {
        editor.arm_export_ahead(window, cx);
        unregister_waker(editor.export_ahead.editor_id);
        editor.export_ahead.policy.idle_deadline()
    });
    let mut other = EditorExportAhead::new();
    let other_before = other.policy.idle_deadline();
    std::thread::sleep(Duration::from_millis(2));
    cx.simulate_keystrokes("ctrl-a");
    let after = editor.read_with(cx, |editor, _| editor.export_ahead.policy.idle_deadline());
    assert!(after > before);
    other.sync_activity();
    assert!(other.policy.idle_deadline() > other_before);
}

#[gpui::test]
fn a_release_before_the_next_paint_ends_the_drag(cx: &mut gpui::TestAppContext) {
    use crate::editor_crop::{CropBounds, CropDrag, CropState, Vec2};

    let (editor, cx) = open_editor(cx);
    editor.update(cx, |editor, _| {
        editor.panel.resize = Some((0., editor.panel.width));
        let bounds = CropBounds::new(100., 50., 100., 50.);
        let mut crop = CropState::new((1920, 1080), (401., 226.), bounds);
        crop.drag = Some(CropDrag::Region {
            start_offset: Vec2::new(0., 0.),
            bounds,
        });
        editor.crop = Some(crop);
        assert!(editor.is_export_ahead_dragging());
    });
    let position = gpui::point(gpui::px(1.), gpui::px(1.));
    let modifiers = gpui::Modifiers::default();
    cx.simulate_mouse_up(position, gpui::MouseButton::Right, modifiers);
    assert!(editor.read_with(cx, |editor, _| editor.is_export_ahead_dragging()));
    cx.simulate_mouse_up(position, gpui::MouseButton::Left, modifiers);
    editor.read_with(cx, |editor, _| {
        assert!(!editor.is_export_ahead_dragging());
        assert!(editor.crop.is_some());
    });
}

#[test]
fn waits_three_seconds_after_playback_or_drag_stops() {
    let t0 = Instant::now();
    let mut policy = PolicyMachine::new(t0);

    let t_playing = t0 + Duration::from_secs(10);
    assert_eq!(
        policy.evaluate(with_editor(|e| e.playing = true), t_playing),
        PolicyAction::None
    );
    assert_eq!(
        policy.evaluate(good_inputs(1), t_playing + Duration::from_secs(2)),
        PolicyAction::WaitUntil(t_playing + IDLE_DELAY)
    );
    assert_eq!(
        policy.evaluate(good_inputs(1), t_playing + IDLE_DELAY),
        PolicyAction::Start {
            fingerprint: 1,
            reason: StartReason::Idle,
        }
    );
}

#[test]
fn cache_budget_is_capped_and_does_not_shrink_as_the_cache_fills() {
    const GIB: u64 = 1024 * 1024 * 1024;
    assert_eq!(MAX_CACHE_BUDGET_BYTES, 2 * GIB);
    assert_eq!(cache_budget_bytes(0, 0), 0);
    assert_eq!(cache_budget_bytes(20 * GIB, 0), GIB);
    assert_eq!(cache_budget_bytes(19 * GIB, GIB), GIB);
    assert_eq!(cache_budget_bytes(40 * GIB, 0), MAX_CACHE_BUDGET_BYTES);
    assert_eq!(cache_budget_bytes(500 * GIB, 0), MAX_CACHE_BUDGET_BYTES);
    assert_eq!(cache_budget_bytes(MIN_FREE_DISK_BYTES - 1, 0), 0);
    assert_eq!(cache_budget_bytes(9 * GIB, 1000), 1000);
    assert_eq!(cache_budget_bytes(9 * GIB, GIB), GIB / 2);
}

#[test]
fn stale_purge_removes_only_entries_older_than_seven_days() {
    let dir = tempfile::tempdir().unwrap();
    let old_file = dir.path().join(format!("{}.vseg", "a".repeat(64)));
    let fresh_file = dir.path().join(format!("{}.vseg", "b".repeat(64)));
    std::fs::write(&old_file, b"old").unwrap();
    std::fs::write(&fresh_file, b"fresh").unwrap();

    let now = std::time::SystemTime::now();
    let set_age = |path: &Path, days: u64| {
        let ts = now
            .checked_sub(Duration::from_secs(days * 24 * 60 * 60))
            .unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_accessed(ts).set_modified(ts))
            .unwrap();
    };
    set_age(&old_file, 8);
    set_age(&fresh_file, 2);

    assert_eq!(purge_stale_entries_in(dir.path(), CACHE_STALE_AGE), 1);
    assert!(!old_file.exists());
    assert!(fresh_file.exists());
}

#[test]
fn clear_cache_removes_existing_segment_files() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("export-segment-cache");
    let _cache = SegmentCache::open(cache_dir.clone(), 16 * 1024 * 1024).unwrap();
    let seg = cache_dir.join(format!("{}.vseg", "a".repeat(64)));
    let aud = cache_dir.join(format!("{}.aseg", "b".repeat(64)));
    std::fs::write(&seg, b"video").unwrap();
    std::fs::write(&aud, b"audio").unwrap();
    record_cache_owner(&cache_dir, &dir.path().join("rec.cap"));

    clear_cache_at(&cache_dir);

    assert!(!seg.exists());
    assert!(!aud.exists());
    assert!(!cache_dir.join(OWNERS_INDEX_FILE).exists());
}

type AcquiredRun = (
    GlobalRunGuard,
    Arc<AtomicBool>,
    Arc<Mutex<Option<YieldReason>>>,
);

fn acquire_global_run(editor_id: u64, project_path: &Path) -> AcquiredRun {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let cancel = Arc::new(AtomicBool::new(false));
        let yield_reason = Arc::new(Mutex::new(None));
        let acquired = try_acquire_global_run(
            editor_id,
            normalize_recording_path(project_path),
            cancel.clone(),
            yield_reason.clone(),
        );
        if let Some(guard) = acquired {
            return (guard, cancel, yield_reason);
        }
        assert!(Instant::now() < deadline, "acquire global run");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn assert_stops_preparation<T>(begin: impl FnOnce() -> T) {
    let project = Path::new("/recordings/a.cap");
    let (guard, cancel, yield_reason) = acquire_global_run(u64::MAX - 3, project);
    let activity = begin();
    assert!(cancel.load(Ordering::Acquire));
    assert!(yield_reason.lock().unwrap().is_some());
    drop(guard);
    let next = try_acquire_global_run(u64::MAX - 3, project.into(), cancel, yield_reason);
    assert!(next.is_none());
    drop(activity);
}

#[test]
fn even_a_short_upload_or_import_stops_the_preparation() {
    let _imports = crate::import::IMPORT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_stops_preparation(crate::upload::ActiveUploadGuard::begin);
    assert_stops_preparation(crate::import::InFlightImport::begin);
}

#[test]
fn saving_a_screenshot_stops_the_preparation() {
    use crate::screenshot_canvas::output::{SaveFormat, write_edit, write_image};
    use cap_gpui_kernels::image_meta::ImageMeta;

    let bundle = tempfile::tempdir().unwrap();
    let image = image::RgbaImage::new(4, 4);
    let saves: [&dyn Fn(); 2] = [
        &|| drop(write_edit(&image, bundle.path()).unwrap()),
        &|| {
            let path = bundle.path().join("copy.jpg");
            write_image(&image, SaveFormat::Jpeg, &path, &ImageMeta::default()).unwrap();
        },
    ];
    for save in saves {
        let (_guard, cancel, _) = acquire_global_run(u64::MAX - 4, bundle.path());
        save();
        assert!(cancel.load(Ordering::Acquire));
    }
}

#[test]
fn deleting_recording_stops_active_prepare_and_preserves_other_recordings() {
    let root = tempfile::tempdir().unwrap();
    let recordings_dir = root.path().join("recordings");
    let rec_a = recordings_dir.join("rec-a.cap");
    let rec_b = recordings_dir.join("rec-b.cap");
    std::fs::create_dir_all(&rec_a).unwrap();
    std::fs::create_dir_all(&rec_b).unwrap();

    let cache_dir = export_cache_dir();
    let cache = SegmentCache::open(cache_dir.clone(), 16 * 1024 * 1024).unwrap();
    let cache_a = cache.for_recording(&rec_a);
    let cache_b = cache.for_recording(&rec_b);

    record_cache_owner(&cache_dir, &rec_a);
    record_cache_owner(&cache_dir, &rec_b);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let index = std::fs::metadata(cache_dir.join(OWNERS_INDEX_FILE)).unwrap();
        assert_eq!(index.permissions().mode() & 0o777, 0o600);
    }

    let a_vid = cache_a.video_path(&[1; 32]);
    let a_aud = cache_a.audio_path(&[2; 32]);
    let a_shutdown = cache_a.video_path(&[3; 32]);
    let b_vid = cache_b.video_path(&[1; 32]);
    let b_aud = cache_b.audio_path(&[2; 32]);
    std::fs::write(&a_vid, b"a-video").unwrap();
    std::fs::write(&a_aud, b"a-audio").unwrap();
    std::fs::write(&b_vid, b"b-video").unwrap();
    std::fs::write(&b_aud, b"b-audio").unwrap();

    let (guard, cancel, yield_reason) = acquire_global_run(u64::MAX - 1, &rec_a);

    assert!(open_cache_for_export(&rec_a).is_none());
    let stuck = stop_active_for_recording_within(&rec_a, Duration::from_millis(20)).unwrap_err();
    assert_eq!(stuck.kind(), std::io::ErrorKind::TimedOut);
    cancel.store(false, Ordering::Release);
    *yield_reason.lock().unwrap() = None;

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let worker_finished = Arc::new(AtomicBool::new(false));
    let worker_finished_clone = Arc::clone(&worker_finished);
    let worker_cancel = cancel.clone();
    let worker_shutdown_seg = a_shutdown.clone();
    let worker = std::thread::spawn(move || {
        let _guard = guard;
        let _ = started_tx.send(());
        while !worker_cancel.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        std::fs::write(&worker_shutdown_seg, b"flushed-before-stop").unwrap();
        worker_finished_clone.store(true, Ordering::Release);
    });
    started_rx.recv().unwrap();

    crate::library::delete_recording_directory_in(&[recordings_dir], &rec_a).unwrap();
    worker.join().unwrap();

    assert!(!rec_a.exists());
    assert!(cancel.load(Ordering::Acquire));
    assert!(worker_finished.load(Ordering::Acquire));
    assert!(yield_reason.lock().unwrap().is_some());
    assert!(!a_vid.exists());
    assert!(!a_aud.exists());
    assert!(!a_shutdown.exists());
    assert!(b_vid.exists());
    assert!(b_aud.exists());

    remove_recording_cache_at(&cache_dir, &rec_b);
    assert!(!b_vid.exists());
    assert!(!b_aud.exists());
}

#[test]
fn a_cleanup_that_fails_is_tried_again_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let recording = dir.path().join("deleted.cap");
    let cache = SegmentCache::open(cache_dir.clone(), 16 * 1024 * 1024).unwrap();
    record_cache_owner(&cache_dir, &recording);
    let blocked = cache.for_recording(&recording).video_path(&[1; 32]);
    std::fs::create_dir(&blocked).unwrap();

    remove_recording_cache_at(&cache_dir, &recording);
    assert_eq!(read_owners_index(&cache_dir).len(), 1);

    std::fs::remove_dir(&blocked).unwrap();
    std::fs::write(&blocked, b"video").unwrap();
    purge_stale_entries_in(&cache_dir, CACHE_STALE_AGE);
    assert!(!blocked.exists());
    assert!(read_owners_index(&cache_dir).is_empty());
}

#[test]
fn startup_purge_drops_entries_for_deleted_recording_folders() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rec_deleted = dir.path().join("deleted.cap");
    let rec_kept = dir.path().join("kept.cap");
    std::fs::create_dir_all(&rec_deleted).unwrap();
    std::fs::create_dir_all(&rec_kept).unwrap();

    let cache = SegmentCache::open(cache_dir.clone(), 16 * 1024 * 1024).unwrap();
    record_cache_owner(&cache_dir, &rec_deleted);
    record_cache_owner(&cache_dir, &rec_kept);

    let deleted_seg = cache.for_recording(&rec_deleted).video_path(&[1; 32]);
    let kept_seg = cache.for_recording(&rec_kept).video_path(&[1; 32]);
    std::fs::write(&deleted_seg, b"deleted").unwrap();
    std::fs::write(&kept_seg, b"kept").unwrap();

    std::fs::remove_dir_all(&rec_deleted).unwrap();

    let removed = purge_stale_entries_in(&cache_dir, CACHE_STALE_AGE);
    assert!(removed >= 1);
    assert!(!deleted_seg.exists());
    assert!(kept_seg.exists());
}

#[cfg(unix)]
#[test]
fn startup_purge_keeps_recordings_it_cannot_look_up() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let locked = dir.path().join("locked");
    let recording = locked.join("kept.cap");
    std::fs::create_dir_all(&recording).unwrap();
    let cache = SegmentCache::open(cache_dir.clone(), 16 * 1024 * 1024).unwrap();
    record_cache_owner(&cache_dir, &recording);
    let segment = cache.for_recording(&recording).video_path(&[1; 32]);
    std::fs::write(&segment, b"kept").unwrap();

    let allow = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o600);
    let removed = purge_stale_entries_in(&cache_dir, CACHE_STALE_AGE);
    allow(0o700);

    assert_eq!(removed, 0);
    assert!(segment.exists());
    assert_eq!(read_owners_index(&cache_dir).len(), 1);
}

#[test]
fn spec_fingerprint_changes_for_every_project_and_export_setting() {
    use cap_export::mp4::ExportCompression;
    use cap_project::XY;

    let base_settings = Mp4ExportSettings {
        fps: 60,
        resolution_base: XY::new(1920, 1080),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    let base_project = ProjectConfiguration::default();
    let base_path = PathBuf::from("/tmp/project-a.cap");
    let fp = |path: PathBuf,
              project: ProjectConfiguration,
              settings: Mp4ExportSettings,
              turbo: bool,
              enhance: bool| {
        PreparedMp4Spec::new(path, project, settings, turbo, enhance).fingerprint
    };
    let base = fp(
        base_path.clone(),
        base_project.clone(),
        base_settings,
        false,
        false,
    );
    assert_eq!(
        base,
        fp(
            base_path.clone(),
            base_project.clone(),
            base_settings,
            false,
            false
        )
    );

    let mut edited_project = base_project.clone();
    edited_project.background.padding = 12.0;

    let variants = [
        (
            "project_path",
            fp(
                PathBuf::from("/tmp/project-b.cap"),
                base_project.clone(),
                base_settings,
                false,
                false,
            ),
        ),
        (
            "project_config",
            fp(
                base_path.clone(),
                edited_project,
                base_settings,
                false,
                false,
            ),
        ),
        (
            "fps",
            fp(
                base_path.clone(),
                base_project.clone(),
                Mp4ExportSettings {
                    fps: 30,
                    ..base_settings
                },
                false,
                false,
            ),
        ),
        (
            "resolution",
            fp(
                base_path.clone(),
                base_project.clone(),
                Mp4ExportSettings {
                    resolution_base: XY::new(3840, 2160),
                    ..base_settings
                },
                false,
                false,
            ),
        ),
        (
            "compression",
            fp(
                base_path.clone(),
                base_project.clone(),
                Mp4ExportSettings {
                    compression: ExportCompression::Social,
                    ..base_settings
                },
                false,
                false,
            ),
        ),
        (
            "custom_bpp",
            fp(
                base_path.clone(),
                base_project.clone(),
                Mp4ExportSettings {
                    custom_bpp: Some(0.22),
                    ..base_settings
                },
                false,
                false,
            ),
        ),
        (
            "force_ffmpeg",
            fp(
                base_path.clone(),
                base_project.clone(),
                Mp4ExportSettings {
                    force_ffmpeg_decoder: true,
                    ..base_settings
                },
                false,
                false,
            ),
        ),
        (
            "optimize_filesize",
            fp(
                base_path.clone(),
                base_project.clone(),
                Mp4ExportSettings {
                    optimize_filesize: true,
                    ..base_settings
                },
                false,
                false,
            ),
        ),
        (
            "turbo",
            fp(
                base_path.clone(),
                base_project.clone(),
                base_settings,
                true,
                false,
            ),
        ),
        (
            "enhance_quality",
            fp(base_path, base_project, base_settings, false, true),
        ),
    ];

    for (label, variant) in variants {
        assert_ne!(variant, base, "changing {label} must change fingerprint");
    }
}

#[test]
fn an_account_upgrade_wakes_open_editors() {
    let dir = tempfile::tempdir().unwrap();
    store::set_test_tauri_store_path(Some(dir.path().join("store")));
    assert!(store::set_auth(Some(serde_json::json!({
        "user_id": "user",
        "secret": { "api_key": "stub" },
        "plan": { "upgraded": false }
    }))));
    let editor_id = u64::MAX;
    let (wake_tx, wake_rx) = flume::bounded(1);
    register_waker(editor_id, wake_tx);
    assert!(store::update_store_section("auth", |auth| {
        let _previous = auth.insert("plan".into(), serde_json::json!({ "upgraded": true }));
        true
    }));
    let woken = wake_rx.try_recv();
    unregister_waker(editor_id);
    let upgraded = store::auth_snapshot().is_upgraded();
    store::set_test_tauri_store_path(None);
    assert_eq!(woken, Ok(()));
    assert!(upgraded);
}

#[test]
fn cache_dir_respects_app_data_override() {
    let override_dir = PathBuf::from("/tmp/cap-isolated-profile");
    assert_eq!(
        export_cache_dir_for(Some(override_dir.clone()), false),
        override_dir.join("export-segment-cache")
    );
    assert_eq!(
        export_cache_dir_for(Some(override_dir.clone()), true),
        override_dir.join("export-segment-cache")
    );
}

fn sysfs(devices: &[&[(&str, &str)]]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (index, device) in devices.iter().enumerate() {
        let dir = root.path().join(format!("device{index}"));
        std::fs::create_dir(&dir).unwrap();
        for (name, value) in *device {
            std::fs::write(dir.join(name), format!("{value}\n")).unwrap();
        }
    }
    root
}

#[test]
fn power_supplies_ignore_accessories_and_need_an_online_supply_for_ac() {
    let source =
        |supplies: &[&[(&str, &str)]]| platform::power_supply_source(sysfs(supplies).path());
    let battery = |status, capacity| {
        [
            ("type", "Battery"),
            ("status", status),
            ("capacity", capacity),
        ]
    };
    let mouse = [
        ("type", "Battery"),
        ("scope", "Device"),
        ("status", "Discharging"),
        ("capacity", "20"),
    ];
    let unplugged = [("type", "Mains"), ("online", "0")];
    let on_battery = |percent| PowerSource::Battery {
        percent: Some(percent),
    };

    assert_eq!(source(&[]), PowerSource::Ac);
    assert_eq!(source(&[&mouse]), PowerSource::Ac);
    assert_eq!(
        source(&[&mouse, &battery("Discharging", "80")]),
        on_battery(80)
    );
    assert_eq!(source(&[&battery("Charging", "20")]), PowerSource::Ac);
    assert_eq!(
        source(&[&unplugged, &battery("Not charging", "20")]),
        on_battery(20)
    );
    for supply in ["Mains", "USB"] {
        assert_eq!(
            source(&[
                &battery("Not charging", "30"),
                &[("type", supply), ("online", "1")]
            ]),
            PowerSource::Ac
        );
    }
    assert_eq!(
        source(&[&[("type", "Battery"), ("status", "Discharging")]]),
        PowerSource::Battery { percent: None }
    );

    let ups = |status| [("type", "UPS"), ("status", status), ("capacity", "20")];
    assert_eq!(source(&[&unplugged, &ups("Discharging")]), on_battery(20));
    let plugged_in = [("type", "Mains"), ("online", "1")];
    for supplies in [
        [&plugged_in[..], &ups("Discharging")],
        [&ups("Discharging"), &plugged_in],
    ] {
        assert_eq!(source(&supplies), on_battery(20));
    }
    for status in ["Full", "Discharging"] {
        let laptop = [("type", "Battery"), ("status", status), ("capacity", "100")];
        assert_eq!(source(&[&laptop, &ups("Discharging")]), on_battery(20));
    }
    assert_eq!(source(&[&ups("Full")]), PowerSource::Ac);
    assert_eq!(source(&[&ups("Unknown")]), PowerSource::Unknown);
    assert_eq!(source(&[&[("type", "UPS")]]), PowerSource::Unknown);
    assert_eq!(
        source(&[&ups(""), &[("type", "Mains"), ("online", "1")]]),
        PowerSource::Ac
    );
}

#[test]
fn two_batteries_report_their_combined_charge() {
    let source = |size_name, sizes: [&str; 2]| {
        let battery = |percent, size| {
            [
                ("type", "Battery"),
                ("status", "Discharging"),
                ("capacity", percent),
                (size_name, size),
            ]
        };
        let supplies = [battery("80", sizes[0]), battery("20", sizes[1])];
        platform::power_supply_source(sysfs(&[&supplies[0], &supplies[1]]).path())
    };
    let on_battery = |percent| PowerSource::Battery {
        percent: Some(percent),
    };

    assert_eq!(
        source("energy_full", ["10000000", "50000000"]),
        on_battery(30)
    );
    assert_eq!(
        source("charge_full", ["3000000", "1000000"]),
        on_battery(20)
    );
    assert_eq!(source("energy_full", ["10000000", "0"]), on_battery(20));
    assert_eq!(source("energy_full", ["10000000", ""]), on_battery(20));
}

#[test]
fn every_battery_counts_towards_the_charge() {
    let battery = |values: &[(&'static str, &'static str)]| {
        [&[("type", "Battery"), ("status", "Discharging")], values].concat()
    };
    let small = battery(&[
        ("capacity", "80"),
        ("energy_now", "8000000"),
        ("energy_full", "10000000"),
    ]);
    let source = |other: &[(&'static str, &'static str)]| {
        platform::power_supply_source(sysfs(&[&small, &battery(other)]).path())
    };

    let large = [("energy_now", "4000000"), ("energy_full", "50000000")];
    assert_eq!(source(&large), PowerSource::Battery { percent: Some(20) });
    assert_eq!(source(&[]), PowerSource::Battery { percent: None });
    assert_eq!(
        source(&[("present", "0")]),
        PowerSource::Battery { percent: Some(80) }
    );

    let pack = |now, full, voltage| {
        battery(&[
            ("charge_now", now),
            ("charge_full", full),
            ("voltage_min_design", voltage),
        ])
    };
    let packs = [
        pack("4000000", "4000000", "5000000"),
        pack("0", "3000000", "15000000"),
    ];
    assert_eq!(
        platform::power_supply_source(sysfs(&[&packs[0], &packs[1]]).path()),
        PowerSource::Battery { percent: Some(30) }
    );
}

#[test]
fn power_saver_is_found_with_and_without_a_platform_profile() {
    let dir = tempfile::tempdir().unwrap();
    let set = |name: &str, value: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("{value}\n")).unwrap();
    };
    let preference = "devices/system/cpu/cpufreq/policy0/energy_performance_preference";
    assert!(!platform::power_saver_active(dir.path()));
    set(preference, "balance_performance");
    assert!(!platform::power_saver_active(dir.path()));
    set(preference, "power");
    assert!(platform::power_saver_active(dir.path()));
    set(preference, "balance_power");
    set("firmware/acpi/platform_profile", "low-power");
    assert!(platform::power_saver_active(dir.path()));
}

#[test]
fn thermal_zones_near_their_limit_stop_background_work() {
    let zone = |temperature| {
        [
            ("temp", temperature),
            ("trip_point_0_type", "passive"),
            ("trip_point_0_temp", "40000"),
            ("trip_point_1_type", "critical"),
            ("trip_point_1_temp", "100000"),
        ]
    };
    let state = |zones: &[&[(&str, &str)]]| platform::thermal_zone_state(sysfs(zones).path());

    assert_eq!(state(&[&zone("60000")]), ThermalState::Nominal);
    assert_eq!(
        state(&[&zone("60000"), &zone("95000")]),
        ThermalState::Serious
    );
    let without_limit = [("temp", "99000")];
    assert_eq!(state(&[&without_limit]), ThermalState::Unknown);
    assert!(state(&[]).allows_background_work());
    assert!(!ThermalState::Serious.allows_background_work());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_system_probes_return_valid_values() {
    let dir = tempfile::tempdir().unwrap();
    let conditions = platform::probe_system_conditions(dir.path());
    assert_ne!(conditions.thermal_state, ThermalState::Unknown);
    assert!(conditions.cache_free_bytes.is_some_and(|free| free > 0));
}
