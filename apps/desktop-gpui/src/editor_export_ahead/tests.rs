use super::policy::{
    EditorConditions, IDLE_DELAY, MIN_FREE_DISK_BYTES, PolicyAction, PolicyInputs, PolicyMachine,
    PowerSource, RunCompletion, StartReason, SystemConditions, ThermalState,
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
            "thermal unknown",
            with_system(|s| s.thermal_state = ThermalState::Unknown),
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
        policy.on_run_finished(1, RunCompletion::Stopped);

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
    policy.on_run_finished(10, RunCompletion::Ready);
    assert!(policy.is_ready_for(10));

    for step in 0..10 {
        assert_eq!(
            policy.evaluate(good_inputs(10), t1 + Duration::from_secs(step)),
            PolicyAction::None
        );
    }

    let t_edit = t1 + Duration::from_secs(20);
    policy.note_interaction(InteractionKind::Edit, t_edit);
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

    policy.on_run_finished(20, RunCompletion::Unsupported);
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
    policy.on_run_finished(30, RunCompletion::Failed);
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
fn cache_budget_is_capped_at_five_percent_or_two_gib() {
    assert_eq!(MAX_CACHE_BUDGET_BYTES, 2 * 1024 * 1024 * 1024);
    assert_eq!(cache_budget_bytes(0), 0);
    assert_eq!(
        cache_budget_bytes(20 * 1024 * 1024 * 1024),
        1024 * 1024 * 1024
    );
    assert_eq!(
        cache_budget_bytes(40 * 1024 * 1024 * 1024),
        MAX_CACHE_BUDGET_BYTES
    );
    assert_eq!(
        cache_budget_bytes(100 * 1024 * 1024 * 1024),
        MAX_CACHE_BUDGET_BYTES
    );
    assert_eq!(
        cache_budget_bytes(500 * 1024 * 1024 * 1024),
        MAX_CACHE_BUDGET_BYTES
    );
}

#[test]
fn stale_purge_removes_only_entries_older_than_seven_days() {
    let dir = tempfile::tempdir().unwrap();
    let old_file = dir.path().join("old.vseg");
    let fresh_file = dir.path().join("fresh.vseg");
    std::fs::write(&old_file, b"old").unwrap();
    std::fs::write(&fresh_file, b"fresh").unwrap();

    let now = SystemTime::now();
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

    assert_eq!(purge_stale_entries_in(dir.path(), CACHE_STALE_AGE, now), 1);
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

    let a_vid = cache_a.video_path(&[1; 32]);
    let a_aud = cache_a.audio_path(&[2; 32]);
    let a_shutdown = cache_a.video_path(&[3; 32]);
    let b_vid = cache_b.video_path(&[1; 32]);
    let b_aud = cache_b.audio_path(&[2; 32]);
    std::fs::write(&a_vid, b"a-video").unwrap();
    std::fs::write(&a_aud, b"a-audio").unwrap();
    std::fs::write(&b_vid, b"b-video").unwrap();
    std::fs::write(&b_aud, b"b-audio").unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let yield_reason = Arc::new(Mutex::new(None));
    let guard = try_acquire_global_run(u64::MAX - 1, &rec_a, cancel.clone(), yield_reason.clone())
        .expect("acquire global run");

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
    assert_eq!(
        *yield_reason.lock().unwrap_or_else(PoisonError::into_inner),
        Some(YieldReason::RecordingDeleted)
    );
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

    let removed = purge_stale_entries_in(&cache_dir, CACHE_STALE_AGE, SystemTime::now());
    assert!(removed >= 1);
    assert!(!deleted_seg.exists());
    assert!(kept_seg.exists());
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

#[test]
fn power_supplies_ignore_accessories_and_count_plugged_in_batteries_as_ac() {
    let source = |supplies: &[&[(&str, &str)]]| {
        let root = tempfile::tempdir().unwrap();
        for (index, supply) in supplies.iter().enumerate() {
            let dir = root.path().join(format!("supply{index}"));
            std::fs::create_dir(&dir).unwrap();
            for (name, value) in *supply {
                std::fs::write(dir.join(name), format!("{value}\n")).unwrap();
            }
        }
        platform::power_supply_source(root.path())
    };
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

    assert_eq!(source(&[]), PowerSource::Ac);
    assert_eq!(source(&[&mouse]), PowerSource::Ac);
    assert_eq!(
        source(&[&mouse, &battery("Discharging", "80")]),
        PowerSource::Battery { percent: Some(80) }
    );
    assert_eq!(source(&[&battery("Not charging", "80")]), PowerSource::Ac);
    assert_eq!(
        source(&[
            &battery("Discharging", "30"),
            &[("type", "Mains"), ("online", "1")]
        ]),
        PowerSource::Ac
    );
    assert_eq!(
        source(&[
            &battery("Discharging", "30"),
            &[("type", "Mains"), ("online", "0")]
        ]),
        PowerSource::Battery { percent: Some(30) }
    );
    assert_eq!(
        source(&[&[("type", "Battery"), ("status", "Discharging")]]),
        PowerSource::Battery { percent: None }
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_system_probes_return_valid_values() {
    let dir = tempfile::tempdir().unwrap();
    let conditions = platform::probe_system_conditions(dir.path());
    assert_ne!(conditions.thermal_state, ThermalState::Unknown);
    assert!(conditions.cache_free_bytes.is_some_and(|free| free > 0));
}
