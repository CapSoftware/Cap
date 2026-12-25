//! Quit and relaunch through the upload queue's persisted state, against the
//! mock Cap API from `upload::verify_tests` on a virtual clock.

use super::*;
use crate::upload::verify_tests::{
    Fault, MockCap, OWNER, Route, SAMPLE_MP4, Scratch, assert_segments_stored, budget,
    check_budget, instant_tracks, rule, virtual_time, write_thumbnail,
};

const VIDEO_ID: &str = "resumeverify01";
const PAIRS: u32 = 6;

fn saved_instant_project(
    root: &Path,
    server: &str,
) -> (
    PathBuf,
    Vec<SegmentCompletedEvent>,
    Vec<SegmentCompletedEvent>,
) {
    let project = root.join("instant.cap");
    std::fs::create_dir_all(project.join("content")).unwrap();
    std::fs::write(project.join("content/output.mp4"), SAMPLE_MP4).unwrap();
    let (video, audio) = instant_tracks(&project, PAIRS);
    write_thumbnail(&project.join("screenshots/display.jpg"));
    let video_info = VideoUploadInfo {
        id: VIDEO_ID.into(),
        link: format!("{server}/s/{VIDEO_ID}"),
        config: S3UploadMeta {
            id: VIDEO_ID.into(),
        },
    };
    RecordingMeta {
        platform: None,
        project_path: project.clone(),
        pretty_name: "Resume verify".into(),
        sharing: Some(SharingMeta {
            id: VIDEO_ID.into(),
            link: video_info.link.clone(),
            content_hash: None,
        }),
        inner: RecordingMetaInner::Instant(InstantRecordingMeta::Complete {
            fps: 30,
            sample_rate: Some(48_000),
        }),
        upload: Some(UploadMeta::SegmentUpload {
            video_id: VIDEO_ID.into(),
            pre_created_video: video_info,
            recording_dir: project.clone(),
        }),
    }
    .save_for_project()
    .unwrap();
    write_state(
        &project,
        &UploadState {
            version: 1,
            video_id: VIDEO_ID.into(),
            server_url: server.into(),
            owner_id: Some(OWNER.into()),
            kind: UploadKind::Segments,
            requested_audio: Some(true),
            preserve_local: false,
            phase: UploadPhase::Pending,
            attempt_count: 0,
            last_error: None,
            next_retry_at: None,
            verification: None,
            receipt: None,
        },
    )
    .unwrap();
    (project, video, audio)
}

/// What the queue does for a pending recording at launch.
async fn launch(manager: &Arc<Manager<LiveBackend>>, project: &Path) {
    let ownership = UploadLock::acquire(project).unwrap();
    let project = ownership.project_path().to_path_buf();
    let state = read_state(&project).unwrap().unwrap();
    assert!(state.pending(now(), false), "not resumable: {state:?}");
    manager.resume(project, state, ownership).await.unwrap();
}

async fn settle(manager: &Manager<LiveBackend>) {
    loop {
        if manager
            .jobs
            .lock()
            .await
            .values()
            .all(|job| job.task.is_finished())
        {
            manager.reap().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn assert_verified(
    mock: &MockCap,
    project: &Path,
    video: &[SegmentCompletedEvent],
    audio: &[SegmentCompletedEvent],
) {
    let state = read_state(project).unwrap().unwrap();
    assert_eq!(state.phase, UploadPhase::Verified, "{state:?}");
    assert!(state.receipt.is_some() && state.last_error.is_none());
    assert!(matches!(
        RecordingMeta::load_for_project(project).unwrap().upload,
        Some(UploadMeta::Complete)
    ));
    assert_segments_stored(mock, VIDEO_ID, video, audio);
    assert!(
        mock.object(&format!("{VIDEO_ID}/screenshot/screen-capture.jpg"))
            .is_some()
    );
    assert!(project.join("content/output.mp4").exists());
    mock.assert_clean();
}

/// The app quits while a saved Instant recording is half uploaded by the
/// queue, then relaunches. The relaunch resumes from `instant-upload.json`
/// with the same video id and verifies; it sends each object at most once.
#[test]
fn saved_instant_upload_resumes_after_quit_mid_transfer() {
    let case = "queue_resume_after_quit_mid_transfer";
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new(case);
    virtual_time(async {
        let mock = MockCap::start(vec![rule(
            Route::Object("segments/video/segment_002"),
            Fault::Trip(0.5),
        )])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);

        let first = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&first, &project).await;
        mock.tripped().await;
        first.shutdown().await;
        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Uploading, "{state:?}");
        assert!(mock.confirmations().is_empty());
        assert_eq!(mock.deletes(), 0);

        mock.drain().await;
        mock.new_session();
        crate::auth::reset_shared_api_client();
        let relaunched = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&relaunched, &project).await;
        settle(&relaunched).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.confirmations().len(), 1);

        let stats = mock.stats();
        let media: u64 = video
            .iter()
            .chain(&audio)
            .map(|event| event.file_size)
            .sum();
        let thumbnail = mock
            .object(&format!("{VIDEO_ID}/screenshot/screen-capture.jpg"))
            .unwrap()
            .len() as u64;
        assert!(
            stats.media_bytes <= media + thumbnail,
            "relaunch sent {} media bytes for {} bytes of recording",
            stats.media_bytes,
            media + thumbnail
        );
        check_budget(case, &mock, budget::QUEUE_RESUME_AFTER_QUIT_MID_TRANSFER);
    });
}

/// Leaves a saved project the way a crash mid-recording does: both manifests
/// unfinished with a partial next segment on disk, the metadata still in
/// progress, and the upload state still `Recording`.
fn crash_mid_recording(project: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut partials = Vec::new();
    for track in ["display", "audio"] {
        let directory = project.join("content").join(track);
        let path = directory.join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let next = manifest["segments"].as_array().unwrap().len() + 1;
        manifest["is_complete"] = serde_json::json!(false);
        manifest["segments"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "path": format!("segment_{next:03}.m4s"),
                "index": next,
                "duration": 0.0,
                "is_complete": false,
                "file_size": null,
            }));
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let partial = directory.join(format!("segment_{next:03}.m4s.tmp"));
        let bytes = format!("partial {track}").into_bytes();
        std::fs::write(&partial, &bytes).unwrap();
        partials.push((partial, bytes));
    }
    let mut meta = RecordingMeta::load_for_project(project).unwrap();
    meta.inner = RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording: true });
    meta.sharing = None;
    meta.save_for_project().unwrap();
    let mut state = read_state(project).unwrap().unwrap();
    state.phase = UploadPhase::Recording;
    write_state(project, &state).unwrap();
    partials
}

/// What Recover leaves for the queue, without the local remux this mock
/// project cannot decode: sealed tracks and saved metadata.
fn recover(project: &Path) {
    crate::recording::seal_recovered_instant_tracks(project);
    let mut meta = RecordingMeta::load_for_project(project).unwrap();
    meta.inner = RecordingMetaInner::Instant(InstantRecordingMeta::Complete {
        fps: 30,
        sample_rate: Some(48_000),
    });
    meta.save_for_project().unwrap();
}

/// The app crashes mid-recording and the user recovers the recording on the
/// next launch. The queue then uploads every segment the crash saved under
/// the same video id and verifies it. The unfinished tail is kept on disk, and
/// so is the whole recording, even with delete-after-upload on, because the
/// upload leaves that tail out.
#[test]
fn recovered_instant_recording_uploads_what_the_crash_saved() {
    let case = "queue_recovered_instant_upload";
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new(case);
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let store = scratch.0.join("store");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap();
        settings["general_settings"]["deleteInstantRecordingsAfterUpload"] =
            serde_json::json!(true);
        std::fs::write(&store, serde_json::to_vec(&settings).unwrap()).unwrap();
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let partials = crash_mid_recording(&project);
        recover(&project);

        assert!(
            read_state(&project).unwrap().unwrap().preserve_local,
            "a recording whose sealed tracks leave media out must stay local"
        );

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.confirmations().len(), 1);
        assert_eq!(mock.deletes(), 0);
        for (partial, bytes) in partials {
            let aside = partial.with_file_name(format!(
                "{}.unsealed",
                partial.file_name().unwrap().to_string_lossy()
            ));
            assert_eq!(std::fs::read(aside).unwrap(), bytes);
        }
    });
}

/// Without sealing, the same recovered recording can never upload: the
/// resume refuses its unfinished manifests and the cloud copy stays empty.
#[test]
fn unsealed_recovered_instant_recording_never_uploads() {
    let case = "queue_unsealed_recovered_instant_upload";
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new(case);
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        crash_mid_recording(&project);
        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
        meta.inner = RecordingMetaInner::Instant(InstantRecordingMeta::Complete {
            fps: 30,
            sample_rate: Some(48_000),
        });
        meta.save_for_project().unwrap();

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let ownership = UploadLock::acquire(&project).unwrap();
        let state = read_state(&project).unwrap().unwrap();
        let error = manager
            .resume(project.clone(), state, ownership)
            .await
            .unwrap_err();
        assert!(error.contains("not complete"), "{error}");
        assert!(mock.confirmations().is_empty());
        assert_eq!(mock.stats().media_bytes, 0);
    });
}

/// The app quits while the queue waits for cloud verification. The relaunch
/// confirms the already uploaded recording without sending it again.
#[test]
fn saved_instant_upload_quit_during_verification_confirms_without_reupload() {
    let case = "queue_resume_after_quit_during_verification";
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new(case);
    virtual_time(async {
        let mock = MockCap::start(vec![rule(Route::Api("recording-complete"), Fault::Hang)]).await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);

        let first = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&first, &project).await;
        while mock.count("POST", "recording-complete") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        first.shutdown().await;
        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Processing, "{state:?}");
        assert!(state.verification.is_some());

        mock.drain().await;
        mock.new_session();
        crate::auth::reset_shared_api_client();
        let relaunched = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&relaunched, &project).await;
        settle(&relaunched).await;
        assert_verified(&mock, &project, &video, &audio);
        check_budget(
            case,
            &mock,
            budget::QUEUE_RESUME_AFTER_QUIT_DURING_VERIFICATION,
        );
    });
}

fn last_success(mock: &MockCap, method: &str, fragment: &str) -> Duration {
    mock.responses(method, fragment)
        .into_iter()
        .filter(|(status, _)| *status == 200)
        .map(|(_, at)| at)
        .max()
        .unwrap_or_else(|| panic!("no successful {method} {fragment}:\n{}", mock.timeline()))
}

#[test]
fn quit_after_saving_the_video_before_the_thumbnail_resumes_once() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_quit_before_thumbnail");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        std::fs::remove_dir_all(project.join("screenshots")).unwrap();
        let mut state = read_state(&project).unwrap().unwrap();
        state.phase = UploadPhase::Recording;
        write_state(&project, &state).unwrap();

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        image::open(crate::library::bundle_thumbnail_path(&project)).unwrap();
        assert_eq!(mock.count("PUT", "screenshot/"), 1);
        assert_eq!(mock.confirmations().len(), 1);
        for event in video.iter().chain(&audio) {
            assert_eq!(mock.count("PUT", &segment_subpath(event)), 1);
        }
    });
}

#[test]
fn failed_thumbnail_repair_stays_local_without_replaying_segments() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_thumbnail_repair_failure");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        std::fs::remove_file(crate::library::bundle_thumbnail_path(&project)).unwrap();
        std::fs::write(project.join("content/output.mp4"), b"unreadable video").unwrap();
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let ownership = UploadLock::acquire(&project).unwrap();
        let state = read_state(&project).unwrap().unwrap();
        let error = manager
            .resume(project.clone(), state, ownership)
            .await
            .unwrap_err();
        assert!(error.contains("restore the recording thumbnail"), "{error}");
        assert_eq!(mock.stats().media_bytes, 0);
        assert!(mock.confirmations().is_empty());
        assert!(project.join("content/output.mp4").is_file());
    });
}

#[cfg(unix)]
#[test]
fn thumbnail_repair_refuses_a_linked_screenshot_directory() {
    let scratch = Scratch::new("queue_thumbnail_link");
    let (project, _, _) = saved_instant_project(&scratch.0, "https://example.invalid");
    let original = project.join("screenshots");
    let external = scratch.0.join("outside");
    std::fs::remove_dir_all(&original).unwrap();
    std::fs::create_dir(&external).unwrap();
    std::os::unix::fs::symlink(&external, &original).unwrap();
    assert!(ensure_resume_thumbnail(&project).is_err());
    assert!(!external.join("display.jpg").exists());
}

/// A slow thumbnail no longer holds back the final manifest that makes the
/// recording playable in full; the completion signal still waits for both.
#[test]
fn saved_instant_upload_publishes_its_manifest_while_the_thumbnail_uploads() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_thumbnail_alongside_manifest");
    virtual_time(async {
        let mock = MockCap::start(vec![rule(
            Route::Object("screenshot/"),
            Fault::Delay(Duration::from_secs(20)),
        )])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.confirmations().len(), 1);
        let manifest = last_success(&mock, "PUT", "segments/manifest.json");
        let thumbnail = last_success(&mock, "PUT", "screenshot/screen-capture.jpg");
        let confirmed = last_success(&mock, "POST", "/api/upload/recording-complete");
        assert!(
            manifest + Duration::from_secs(10) < thumbnail,
            "final manifest waited for the thumbnail:\n{}",
            mock.timeline()
        );
        assert!(confirmed >= thumbnail, "{}", mock.timeline());
    });
}

#[test]
fn slow_thumbnail_keeps_the_first_put_and_confirms_without_resending_media() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_thumbnail_slow");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(
                Route::Object("screenshot/"),
                Fault::Delay(Duration::from_secs(220)),
            )
            .times(3),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.count("PUT", "screenshot/"), 1);
        assert_eq!(mock.confirmations().len(), 1);
        for event in video.iter().chain(&audio) {
            assert_eq!(mock.count("PUT", &segment_subpath(event)), 1);
        }
    });
}

#[test]
fn transient_thumbnail_failure_retries_only_the_thumbnail() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_thumbnail_transient");
    virtual_time(async {
        let mock =
            MockCap::start(vec![rule(Route::Object("screenshot/"), Fault::Status(503))]).await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.count("PUT", "screenshot/"), 2);
        assert_eq!(mock.confirmations().len(), 1);
        for event in video.iter().chain(&audio) {
            assert_eq!(
                mock.count("PUT", &segment_subpath(event)),
                1,
                "{}",
                mock.timeline()
            );
        }
        assert!(
            last_success(&mock, "POST", "recording-complete")
                >= last_success(&mock, "PUT", "screenshot/")
        );
    });
}

#[test]
fn failed_thumbnail_fails_the_attempt_and_the_retry_verifies() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_thumbnail_failure");
    virtual_time(async {
        let mock =
            MockCap::start(vec![rule(Route::Object("screenshot/"), Fault::Status(403))]).await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let first = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&first, &project).await;
        settle(&first).await;
        let mut state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Retrying, "{state:?}");
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|error| error.contains("thumbnail")),
            "{state:?}"
        );
        assert_eq!(state.video_id, VIDEO_ID);
        assert!(mock.confirmations().is_empty());

        state.next_retry_at = Some(0);
        write_state(&project, &state).unwrap();
        mock.new_session();
        crate::auth::reset_shared_api_client();
        let retried = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&retried, &project).await;
        settle(&retried).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.confirmations().len(), 1);
    });
}

#[test]
fn live_authentication_failure_survives_stop_and_retries_the_same_video() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_live_authentication_failure");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(Route::Api("/api/upload/signed"), Fault::Status(401)).times(2),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let mut state = read_state(&project).unwrap().unwrap();
        state.phase = UploadPhase::Recording;
        write_state(&project, &state).unwrap();
        let meta = RecordingMeta::load_for_project(&project).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let upload = start_instant_upload(
            pending_video(&meta).unwrap(),
            project.clone(),
            Some(receiver),
            Arc::new(Mutex::new(())),
            Some(CompletionAuthorization::new()),
        )
        .unwrap();
        sender.send(video[0].clone()).unwrap();
        while !upload.segment_upload.as_ref().unwrap().is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            read_state(&project).unwrap().unwrap().phase,
            UploadPhase::NeedsAuthentication
        );
        drop(sender);

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        manager.admit(project.clone(), upload, false).await.unwrap();
        settle(&manager).await;
        let mut state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::NeedsAuthentication, "{state:?}");
        assert!(
            state
                .last_error
                .as_deref()
                .unwrap()
                .contains("Authentication expired"),
            "{state:?}"
        );
        assert!(state.next_retry_at.is_none());
        assert!(state.can_retry());
        assert!(mock.confirmations().is_empty());
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );

        state.phase = UploadPhase::Pending;
        state.attempt_count = 0;
        write_state(&project, &state).unwrap();
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.count("GET", "/api/desktop/video/create"), 0);
        assert_eq!(mock.deletes(), 0);
    });
}

/// A full Google Drive refuses every upload URL. The live upload stops at the
/// first refusal, and the queue keeps the recording on this computer without
/// asking again on its own; once Drive has room, the user's retry verifies.
#[test]
fn full_google_drive_stops_the_upload_until_the_user_retries() {
    const DRIVE_FULL: &str = r#"{"error":"Your Google Drive is full. Free up space in Google Drive, then try the upload again.","code":"google_drive_storage_full"}"#;
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_full_google_drive");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(
                Route::Api("/api/upload/signed"),
                Fault::Json(403, DRIVE_FULL),
            )
            .times(u32::MAX),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let mut state = read_state(&project).unwrap().unwrap();
        state.phase = UploadPhase::Recording;
        write_state(&project, &state).unwrap();
        let meta = RecordingMeta::load_for_project(&project).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let started = tokio::time::Instant::now();
        let upload = start_instant_upload(
            pending_video(&meta).unwrap(),
            project.clone(),
            Some(receiver),
            Arc::new(Mutex::new(())),
            Some(CompletionAuthorization::new()),
        )
        .unwrap();
        for event in &video {
            sender.send(event.clone()).unwrap();
        }
        while !upload.segment_upload.as_ref().unwrap().is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let live = started.elapsed();
        let live_requests = mock.count("POST", "/api/upload/signed");
        drop(sender);

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        manager.admit(project.clone(), upload, false).await.unwrap();
        settle(&manager).await;
        let after_stop = mock.count("POST", "/api/upload/signed");
        run_queue(&manager, &project, Duration::from_secs(2 * 60 * 60)).await;
        let after_two_hours = mock.count("POST", "/api/upload/signed");
        eprintln!(
            "live upload stopped after {live:?} and {live_requests} upload URL requests; \
             {after_stop} after Stop; {after_two_hours} two hours later\n{}",
            mock.timeline()
        );

        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Failed, "{state:?}");
        assert_eq!(state.last_error.as_deref(), Some(GOOGLE_DRIVE_FULL));
        assert!(state.next_retry_at.is_none());
        assert!(state.can_retry());
        assert!(live < Duration::from_secs(1), "{live:?}");
        assert!(live_requests <= 2, "{}", mock.timeline());
        assert_eq!(after_two_hours, after_stop, "{}", mock.timeline());
        assert!(mock.confirmations().is_empty());
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );

        mock.clear_faults();
        mock.new_session();
        crate::auth::reset_shared_api_client();
        let mut state = state;
        state.phase = UploadPhase::Pending;
        state.attempt_count = 0;
        state.last_error = None;
        write_state(&project, &state).unwrap();
        launch(&manager, &project).await;
        settle(&manager).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.confirmations().len(), 1);
        assert_eq!(mock.count("GET", "/api/desktop/video/create"), 0);
    });
}

/// What `Manager::run` does for one recording over `window` of virtual time:
/// a reconcile pass on every wake and at least every `RECONCILE_INTERVAL`,
/// resuming the recording whenever its saved state is due. The real loop
/// scans the recordings folders, which a test must not touch.
async fn run_queue(manager: &Arc<Manager<LiveBackend>>, project: &Path, window: Duration) {
    let started = tokio::time::Instant::now();
    while started.elapsed() < window {
        manager.reap().await;
        if manager.jobs.lock().await.is_empty()
            && upload_candidate(&RecordingMeta::load_for_project(project).unwrap())
            && read_state(project).unwrap().unwrap().pending(now(), false)
        {
            launch(manager, project).await;
        }
        tokio::select! {
            _ = tokio::time::sleep(RECONCILE_INTERVAL) => {}
            _ = manager.wake.notified() => {}
        }
    }
    settle(manager).await;
}

/// Uploads the recording and quits while cloud verification is outstanding,
/// leaving it in Processing with its verification saved.
async fn upload_then_quit_before_verification(mock: &MockCap, project: &Path) {
    let first = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
    launch(&first, project).await;
    while mock.count("POST", "recording-complete") == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    first.shutdown().await;
    let state = read_state(project).unwrap().unwrap();
    assert_eq!(state.phase, UploadPhase::Processing, "{state:?}");
    assert!(state.verification.is_some());
    mock.drain().await;
    mock.new_session();
    crate::auth::reset_shared_api_client();
}

fn assert_deleted_on_web(mock: &MockCap, project: &Path, window: Duration) {
    let calls = mock.count("POST", "recording-complete");
    eprintln!(
        "recording-complete calls in {window:?}: {calls}\n{}",
        mock.timeline()
    );
    assert_eq!(calls, 1, "{}", mock.timeline());
    let state = read_state(project).unwrap().unwrap();
    assert_eq!(state.phase, UploadPhase::Failed, "{state:?}");
    assert_eq!(
        state.last_error.as_deref(),
        Some(RECORDING_DELETED_ON_WEB),
        "{state:?}"
    );
    assert!(state.next_retry_at.is_none() && !state.is_pending());
    assert_eq!(
        std::fs::read(project.join("content/output.mp4")).unwrap(),
        SAMPLE_MP4
    );
    assert!(mock.confirmations().is_empty());
    assert_eq!(mock.deletes(), 0);
}

/// The owner deletes the cap on the web while the uploaded recording waits
/// for cloud verification. The server then answers every completion call
/// with 404 "Video not found", so the queue stops asking after the first and
/// keeps the local recording.
#[test]
fn cap_deleted_on_the_web_during_verification_stops_confirming() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_deleted_on_web_during_verification");
    virtual_time(async {
        let mock = MockCap::start(vec![rule(Route::Api("recording-complete"), Fault::Hang)]).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        upload_then_quit_before_verification(&mock, &project).await;

        mock.delete_on_web(VIDEO_ID);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let window = Duration::from_secs(30 * 60);
        run_queue(&manager, &project, window).await;
        assert_deleted_on_web(&mock, &project, window);
    });
}

/// The same when the cap is deleted on the web after its upload URLs were
/// issued and the media uploaded: the first completion call learns it and the
/// queue stops there.
#[test]
fn cap_deleted_on_the_web_after_upload_stops_confirming() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_deleted_on_web_after_upload");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        mock.delete_on_web_before_completion(VIDEO_ID);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let window = Duration::from_secs(30 * 60);
        run_queue(&manager, &project, window).await;
        assert!(mock.count("POST", "/api/upload/signed") > 0);
        assert_deleted_on_web(&mock, &project, window);
    });
}

/// The owner deletes the cap on the web while its upload waits for cloud
/// verification, and the delete is still in progress: the server answers the
/// completion call with 409 code "video-deleting". The queue stops there, as
/// for a finished delete, instead of uploading the recording again.
#[test]
fn cap_being_deleted_on_the_web_is_not_uploaded_again() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_deleting_on_web_during_verification");
    virtual_time(async {
        let mock = MockCap::start(vec![rule(Route::Api("recording-complete"), Fault::Hang)]).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        upload_then_quit_before_verification(&mock, &project).await;
        let initiated = mock.count("POST", "multipart/initiate");

        mock.start_deleting_on_web(VIDEO_ID);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let window = Duration::from_secs(30 * 60);
        run_queue(&manager, &project, window).await;
        assert_eq!(mock.count("POST", "multipart/initiate"), initiated);
        assert_deleted_on_web(&mock, &project, window);
    });
}

/// The owner edits the cap on the web while its upload waits for cloud
/// verification, which replaces its video: the server answers the completion
/// call with 409 code "output-replaced". The queue stops there instead of
/// uploading the recording again, and keeps the local recording.
#[test]
fn cap_replaced_on_the_web_is_not_uploaded_again() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_replaced_on_web_during_verification");
    virtual_time(async {
        let mock = MockCap::start(vec![rule(Route::Api("recording-complete"), Fault::Hang)]).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        upload_then_quit_before_verification(&mock, &project).await;
        let initiated = mock.count("POST", "multipart/initiate");

        mock.replace_on_web(VIDEO_ID);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(30 * 60)).await;
        eprintln!("{}", mock.timeline());
        assert_eq!(mock.count("POST", "multipart/initiate"), initiated);
        assert_eq!(mock.count("POST", "recording-complete"), 1);
        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Failed, "{state:?}");
        assert_eq!(
            state.last_error.as_deref(),
            Some(RECORDING_REPLACED_ON_WEB),
            "{state:?}"
        );
        assert!(state.next_retry_at.is_none() && !state.is_pending());
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );
        assert_eq!(mock.deletes(), 0);
    });
}

/// A cap deleted on the web before its upload starts gets 404 from the upload
/// URL routes, so the queue never reaches cloud verification and retries the
/// transfer with the usual bounded backoff.
#[test]
fn cap_deleted_on_the_web_before_upload_never_confirms() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_deleted_on_web_before_upload");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        mock.delete_on_web(VIDEO_ID);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(60 * 60)).await;
        let state = read_state(&project).unwrap().unwrap();
        eprintln!("{state:?}\n{}", mock.timeline());
        assert_eq!(mock.count("POST", "recording-complete"), 0);
        assert_eq!(state.phase, UploadPhase::Failed, "{state:?}");
        assert_eq!(state.attempt_count(), MAX_AUTOMATIC_ATTEMPTS, "{state:?}");
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );
        assert_eq!(mock.deletes(), 0);
    });
}

/// A server error on cloud verification is still retried with backoff and
/// verifies once the server recovers.
#[test]
fn verification_server_errors_retry_with_backoff_then_verify() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_verification_500");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(Route::Api("recording-complete"), Fault::Status(500)).times(2),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(10 * 60)).await;
        assert_verified(&mock, &project, &video, &audio);
        let calls = mock.responses("POST", "recording-complete");
        assert_eq!(
            calls.iter().map(|(status, _)| *status).collect::<Vec<_>>(),
            [500, 500, 200],
            "{}",
            mock.timeline()
        );
        assert!(
            calls[1].1.saturating_sub(calls[0].1) >= Duration::from_secs(60),
            "{}",
            mock.timeline()
        );
        assert!(
            calls[2].1.saturating_sub(calls[1].1) >= Duration::from_secs(120),
            "{}",
            mock.timeline()
        );
    });
}

/// Verification the server keeps pending is rechecked every 5 s for the
/// first minute and every 30 s until ten minutes, as before, then backs off
/// instead of polling every 30 s for as long as the app runs.
#[test]
fn verification_pending_for_hours_backs_off() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_verification_pending_hours");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(Route::Api("recording-complete"), Fault::Status(202)).times(u32::MAX),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let window = Duration::from_secs(2 * 60 * 60);
        run_queue(&manager, &project, window).await;
        let calls = mock.responses("POST", "recording-complete");
        eprintln!(
            "pending recording-complete calls in {window:?}: {}",
            calls.len()
        );
        let first = calls[0].1;
        let first_ten_minutes = calls
            .iter()
            .filter(|(_, at)| at.saturating_sub(first) < Duration::from_secs(10 * 60))
            .count();
        assert!(
            (30..=32).contains(&first_ten_minutes),
            "{first_ten_minutes}\n{}",
            mock.timeline()
        );
        assert!(calls.len() <= 45, "{}\n{}", calls.len(), mock.timeline());
        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Processing, "{state:?}");
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );
    });
}

/// Verification that stays pending past the fast rechecks still completes
/// when the server finishes.
#[test]
fn verification_pending_past_the_fast_rechecks_still_verifies() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_verification_pending_then_verified");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(Route::Api("recording-complete"), Fault::Status(202)).times(35),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, audio) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(60 * 60)).await;
        assert_verified(&mock, &project, &video, &audio);
        assert_eq!(mock.count("POST", "recording-complete"), 36);
    });
}

/// The owner deletes a camera-only Instant cap on the web before its upload
/// finishes. The queue's next try must not bring the cap back under the same
/// link: it stops as deleted on the web and keeps the local recording.
#[test]
fn camera_only_instant_upload_does_not_recreate_a_cap_deleted_on_the_web() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_camera_only_deleted_on_web");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
        let Some(UploadMeta::SegmentUpload {
            pre_created_video, ..
        }) = meta.upload.take()
        else {
            panic!("fixture is not a saved Instant upload");
        };
        meta.upload = Some(UploadMeta::MultipartUpload {
            video_id: VIDEO_ID.into(),
            file_path: project.join("content/output.mp4"),
            pre_created_video,
            recording_dir: project.clone(),
        });
        meta.save_for_project().unwrap();
        let mut state = read_state(&project).unwrap().unwrap();
        state.kind = UploadKind::Mp4;
        write_state(&project, &state).unwrap();
        mock.delete_on_web(VIDEO_ID);

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(20 * 60)).await;

        let state = read_state(&project).unwrap().unwrap();
        assert!(mock.recreated().is_empty(), "{}", mock.timeline());
        assert_eq!(mock.count("POST", "multipart/initiate"), 0);
        assert_eq!(mock.count("POST", "recording-complete"), 0);
        assert_eq!(state.phase, UploadPhase::Failed, "{state:?}");
        assert_eq!(
            state.last_error.as_deref(),
            Some(RECORDING_DELETED_ON_WEB),
            "{state:?}"
        );
        assert!(state.next_retry_at.is_none() && !state.is_pending());
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );
    });
}

/// A recovered camera-only Instant recording has no saved share link yet,
/// only the id of the cap created when it started. A delete on the web before
/// the recovered upload must still not bring the cap back.
#[test]
fn recovered_camera_only_upload_does_not_recreate_a_cap_deleted_on_the_web() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_recovered_camera_only_deleted_on_web");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
        let Some(UploadMeta::SegmentUpload {
            pre_created_video, ..
        }) = meta.upload.take()
        else {
            panic!("fixture is not a saved Instant upload");
        };
        meta.sharing = None;
        meta.upload = Some(UploadMeta::MultipartUpload {
            video_id: VIDEO_ID.into(),
            file_path: project.join("content/output.mp4"),
            pre_created_video,
            recording_dir: project.clone(),
        });
        meta.save_for_project().unwrap();
        let mut state = read_state(&project).unwrap().unwrap();
        state.kind = UploadKind::Mp4;
        write_state(&project, &state).unwrap();
        mock.delete_on_web(VIDEO_ID);

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(20 * 60)).await;

        let state = read_state(&project).unwrap().unwrap();
        assert!(mock.recreated().is_empty(), "{}", mock.timeline());
        assert_eq!(mock.count("POST", "recording-complete"), 0);
        assert_eq!(
            state.last_error.as_deref(),
            Some(RECORDING_DELETED_ON_WEB),
            "{state:?}"
        );
    });
}

/// A camera-only Instant recording saves its share link when it stops and
/// uploads one MP4 through the queue. That upload is the recording itself,
/// not a replacement of a published video, so it verifies once and is never
/// sent again.
#[test]
fn camera_only_instant_upload_verifies_without_replacing_its_own_link() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_camera_only_instant_upload");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
        let Some(UploadMeta::SegmentUpload {
            pre_created_video, ..
        }) = meta.upload.take()
        else {
            panic!("fixture is not a saved Instant upload");
        };
        meta.upload = Some(UploadMeta::MultipartUpload {
            video_id: VIDEO_ID.into(),
            file_path: project.join("content/output.mp4"),
            pre_created_video,
            recording_dir: project.clone(),
        });
        meta.save_for_project().unwrap();
        let mut state = read_state(&project).unwrap().unwrap();
        state.kind = UploadKind::Mp4;
        write_state(&project, &state).unwrap();

        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        run_queue(&manager, &project, Duration::from_secs(20 * 60)).await;

        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(
            state.phase,
            UploadPhase::Verified,
            "{state:?}\n{}",
            mock.timeline()
        );
        assert!(mock.replaced().is_empty(), "{}", mock.timeline());
        assert_eq!(
            mock.count("POST", "multipart/initiate"),
            1,
            "{}",
            mock.timeline()
        );
        assert_eq!(mock.count("POST", "recording-complete"), 1);
        assert_eq!(
            mock.object(&format!("{VIDEO_ID}/result.mp4")).as_deref(),
            Some(SAMPLE_MP4)
        );
        assert!(matches!(
            RecordingMeta::load_for_project(&project).unwrap().upload,
            Some(UploadMeta::Complete)
        ));
        mock.assert_clean();
    });
}

struct SavedWarning {
    path: PathBuf,
    original: same_file::Handle,
}

impl SavedWarning {
    const DATA: &[u8] = b"retained failure evidence";

    fn create(project: &Path, marker: &str) -> Self {
        let path = project.join("content").join(marker);
        std::fs::write(&path, Self::DATA).unwrap();
        let original = same_file::Handle::from_path(&path).unwrap();
        Self { path, original }
    }

    fn assert_retained(&self, project: &Path, mock: &MockCap, confirmations: usize) {
        let current = self.path.symlink_metadata().unwrap();
        assert!(current.is_file());
        assert_eq!(
            self.original,
            same_file::Handle::from_path(&self.path).unwrap()
        );
        assert_eq!(std::fs::read(&self.path).unwrap(), Self::DATA);
        let state = read_state(project).unwrap().unwrap();
        assert!(state.receipt.is_none());
        assert_ne!(state.phase, UploadPhase::Verified);
        assert!(!matches!(
            RecordingMeta::load_for_project(project).unwrap().upload,
            Some(UploadMeta::Complete)
        ));
        assert_eq!(
            mock.count("POST", "recording-complete"),
            confirmations,
            "{}",
            mock.timeline()
        );
        assert_eq!(mock.deletes(), 0);
        assert_eq!(
            std::fs::read(project.join("content/output.mp4")).unwrap(),
            SAMPLE_MP4
        );
    }
}

#[test]
fn recovered_video_loss_blocks_both_automatic_resume_and_direct_upload() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("recovered_video_loss");
    virtual_time(async {
        let mock = MockCap::start(Vec::new()).await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        let partials = crash_mid_recording(&project);
        recover(&project);
        let warning = SavedWarning::create(&project, ".instant-video-incomplete");
        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Recording);
        assert!(state.pending(now(), false));
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        let ownership = UploadLock::acquire(&project).unwrap();
        let error = manager
            .resume(project.clone(), state, ownership)
            .await
            .unwrap_err();
        assert_eq!(error, cap_recording::instant_video::INCOMPLETE_MESSAGE);
        assert_eq!(
            upload_exported_video(
                project.clone(),
                None,
                |_| {},
                Arc::new(AtomicBool::new(false))
            )
            .await
            .unwrap_err(),
            cap_recording::instant_video::INCOMPLETE_MESSAGE
        );
        let state = read_state(&project).unwrap().unwrap();
        assert_eq!(state.phase, UploadPhase::Failed);
        assert!(state.receipt.is_none() && !state.can_retry());
        assert_eq!(mock.count("POST", ""), 0);
        assert_eq!(mock.count("PUT", ""), 0);
        warning.assert_retained(&project, &mock, 0);
        for (path, bytes) in partials {
            let aside = path.with_file_name(format!(
                "{}.unsealed",
                path.file_name().unwrap().to_string_lossy()
            ));
            assert_eq!(std::fs::read(aside).unwrap(), bytes);
        }
    });
}

#[test]
fn live_video_loss_blocks_the_next_put_after_signing() {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("live_video_loss");
    virtual_time(async {
        let mock = MockCap::start(vec![
            rule(
                Route::Api("/api/upload/signed"),
                Fault::Delay(Duration::from_secs(5)),
            )
            .times(u32::MAX),
        ])
        .await;
        scratch.sign_in(&mock.url);
        let (project, video, _) = saved_instant_project(&scratch.0, &mock.url);
        let meta = RecordingMeta::load_for_project(&project).unwrap();
        let mut state = read_state(&project).unwrap().unwrap();
        state.phase = UploadPhase::Recording;
        write_state(&project, &state).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut upload = start_instant_upload(
            pending_video(&meta).unwrap(),
            project.clone(),
            Some(receiver),
            Arc::new(Mutex::new(())),
            Some(CompletionAuthorization::new()),
        )
        .unwrap();
        sender.send(video[0].clone()).unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while !mock.fault_injected() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("live signing did not start");
        let warning = SavedWarning::create(&project, ".instant-video-incomplete");
        drop(sender);
        tokio::time::timeout(Duration::from_secs(30), async {
            while !upload.segment_upload.as_ref().unwrap().is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("marked live upload did not halt");
        upload.abort_segments().await;
        mock.drain().await;
        assert_eq!(mock.count("PUT", ""), 0);
        assert!(mock.confirmations().is_empty());
        warning.assert_retained(&project, &mock, 0);
    });
}

#[test]
fn resumed_audio_warning_stops_new_uploads_after_signing_or_retry() {
    warning_after_signing_or_retry(
        ".instant-audio-incomplete",
        cap_recording::instant_audio::INCOMPLETE_MESSAGE,
    );
}

#[test]
fn resumed_video_warning_stops_new_uploads_after_signing_or_retry() {
    warning_after_signing_or_retry(
        ".instant-video-incomplete",
        cap_recording::instant_video::INCOMPLETE_MESSAGE,
    );
}

fn warning_after_signing_or_retry(marker: &str, expected: &str) {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    for retry in [
        None,
        Some("segments/video/segment_002"),
        Some("screenshot/"),
    ] {
        let scratch = Scratch::new("queue_late_resume_warning");
        virtual_time(async {
            let blocked = match retry {
                Some(path) => rule(Route::Object(path), Fault::Status(503)),
                None => rule(
                    Route::Api("/api/upload/signed"),
                    Fault::Delay(Duration::from_secs(5)),
                )
                .times(u32::MAX),
            };
            let mock = MockCap::start(vec![blocked]).await;
            scratch.sign_in(&mock.url);
            let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
            let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
            launch(&manager, &project).await;
            tokio::time::timeout(Duration::from_secs(15), async {
                while !mock.fault_injected() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("upload did not reach the chosen step");
            if retry.is_none() {
                assert_eq!(mock.count("PUT", ""), 0);
            }
            let warning = SavedWarning::create(&project, marker);
            settle(&manager).await;
            mock.drain().await;
            match retry {
                Some(path) => {
                    assert_eq!(mock.count("PUT", path), 1, "{}", mock.timeline());
                    assert_eq!(mock.responses("PUT", path)[0].0, 503);
                }
                None => assert_eq!(mock.count("PUT", ""), 0, "{}", mock.timeline()),
            }
            let state = read_state(&project).unwrap().unwrap();
            assert!(
                state
                    .last_error
                    .as_deref()
                    .is_some_and(|error| error.contains(expected)),
                "{state:?}"
            );
            warning.assert_retained(&project, &mock, 0);
        });
    }
}

#[test]
fn incomplete_audio_blocks_the_remaining_publish_steps() {
    warning_blocks_remaining_publish_steps(
        ".instant-audio-incomplete",
        cap_recording::instant_audio::INCOMPLETE_MESSAGE,
    );
}

#[test]
fn incomplete_video_blocks_the_remaining_publish_steps() {
    warning_blocks_remaining_publish_steps(
        ".instant-video-incomplete",
        cap_recording::instant_video::INCOMPLETE_MESSAGE,
    );
}

fn warning_blocks_remaining_publish_steps(marker: &str, expected: &str) {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    for after_manifest in [false, true] {
        let scratch = Scratch::new("queue_incomplete_audio");
        virtual_time(async {
            let delayed = if after_manifest {
                "screenshot/"
            } else {
                "segments/video/segment_002"
            };
            let mock = MockCap::start(vec![rule(
                Route::Object(delayed),
                Fault::Delay(Duration::from_secs(20)),
            )])
            .await;
            scratch.sign_in(&mock.url);
            let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
            let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
            let published = || {
                mock.object(&format!("{VIDEO_ID}/segments/manifest.json"))
                    .is_some_and(|bytes| {
                        serde_json::from_slice::<SegmentUploadManifest>(&bytes)
                            .unwrap()
                            .is_complete
                    })
            };
            launch(&manager, &project).await;
            tokio::time::timeout(Duration::from_secs(15), async {
                while if after_manifest {
                    !published()
                } else {
                    mock.count("PUT", "segments/video/") == 0
                        || mock.count("PUT", "screenshot/") == 0
                } {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("expected upload step before injecting the warning");
            assert_eq!(published(), after_manifest);
            let warning = SavedWarning::create(&project, marker);
            settle(&manager).await;
            let state = read_state(&project).unwrap().unwrap();
            assert_eq!(published(), after_manifest, "{}", mock.timeline());
            assert!(
                state
                    .last_error
                    .as_deref()
                    .is_some_and(|error| error.contains(expected)),
                "{state:?}"
            );
            mock.drain().await;
            warning.assert_retained(&project, &mock, 0);
        });
    }
}

#[test]
fn audio_warning_during_confirmation_keeps_the_local_copy_and_discards_the_receipt() {
    warning_during_confirmation(
        ".instant-audio-incomplete",
        cap_recording::instant_audio::INCOMPLETE_MESSAGE,
    );
}

#[test]
fn video_warning_during_confirmation_keeps_the_local_copy_and_discards_the_receipt() {
    warning_during_confirmation(
        ".instant-video-incomplete",
        cap_recording::instant_video::INCOMPLETE_MESSAGE,
    );
}

fn warning_during_confirmation(marker: &str, expected: &str) {
    let _shared_client = crate::auth::SHARED_API_CLIENT_TEST_LOCK.blocking_lock();
    let scratch = Scratch::new("queue_confirmation_warning");
    virtual_time(async {
        let mock = MockCap::start(vec![rule(
            Route::Api("recording-complete"),
            Fault::Delay(Duration::from_secs(5)),
        )])
        .await;
        scratch.sign_in(&mock.url);
        let (project, _, _) = saved_instant_project(&scratch.0, &mock.url);
        let manager = Arc::new(Manager::new(LiveBackend, CONFIRMATION_TIMEOUT));
        launch(&manager, &project).await;
        tokio::time::timeout(Duration::from_secs(30), async {
            while !mock.fault_injected() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("confirmation did not start");
        let warning = SavedWarning::create(&project, marker);
        settle(&manager).await;
        mock.drain().await;
        let state = read_state(&project).unwrap().unwrap();
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|error| error.contains(expected))
        );
        warning.assert_retained(&project, &mock, 1);
    });
}
