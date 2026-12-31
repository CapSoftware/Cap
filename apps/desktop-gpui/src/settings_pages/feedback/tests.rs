use super::*;
use crate::sign_in::SignIn;

fn sample(i: u64) -> Snapshot {
    Snapshot {
        app_version: "1.0",
        sampled_at: format!("sample-{i}"),
        memory_bytes: Some(i * 1_000_000),
        cpu_percent: Some(i as f64),
        ..Snapshot::default()
    }
}

#[test]
fn low_cpu_usage_stays_visible_on_many_core_machines() {
    assert_eq!(percent(Some(0.03)), crate::i18n::decimal("0.03%"));
    assert_eq!(percent(Some(10.25)), crate::i18n::decimal("10.2%"));
    assert_eq!(percent(None), "—");
}

#[test]
fn a_message_only_includes_diagnostics_after_opt_in() {
    let mut monitor = Monitor::default();
    assert_eq!(monitor.message("draft", None).as_deref(), Some("draft"));
    assert_eq!(monitor.report(None), None);
    monitor.push(sample(1));
    let payload = DiagnosticPayload {
        report_json: "/Users/Private/Recording.cap".into(),
        diagnostics_json: "Private microphone".into(),
        summary: json!({"syncTest": {"verdict": "warn"}}),
    };
    assert_eq!(
        monitor.message("draft", Some(&payload)).as_deref(),
        Some("draft")
    );
    monitor.attach = true;
    let report = monitor.report(Some(&payload)).unwrap();
    assert!(!report.contains("Private"));
    assert!(report.contains("warn"));
    assert_eq!(
        monitor.message("draft", Some(&payload)).unwrap(),
        format!("draft\n\nCap diagnostics\n{report}")
    );
    monitor.preview = Some(report);
    monitor.test_changed();
    assert!(!monitor.attach);
    assert_eq!(monitor.preview, None);
    assert!(!monitor.report(None).unwrap().contains("syncTest"));
}

#[test]
fn report_preserves_unknown_and_unsupported_capture_states() {
    let mut monitor = Monitor::default();
    for support in [None, Some(false), Some(true)] {
        monitor.push(Snapshot {
            screen_capture_supported: support,
            ..sample(1)
        });
        let report: Value = serde_json::from_str(&monitor.report(None).unwrap()).unwrap();
        assert_eq!(
            report["snapshot"].get("screenCaptureSupported"),
            Some(&json!(support))
        );
    }
}

#[test]
fn review_freezes_the_exact_attachment_and_history_is_bounded() {
    let mut monitor = Monitor::default();
    for i in 0..45 {
        monitor.push(sample(i));
    }
    monitor.pause();
    monitor.preview = monitor.report(None);
    monitor.attach = true;
    let preview = monitor.preview.clone().unwrap();
    let json: Value = serde_json::from_str(&preview).unwrap();
    assert_eq!(
        json["processHistory"].as_array().unwrap().len(),
        HISTORY_LEN
    );
    assert_eq!(json["processHistory"][0]["at"], "sample-15");
    assert_eq!(json["snapshot"]["sampledAt"], "sample-44");
    assert_eq!(json["snapshot"]["freeDiskBytes"], Value::Null);
    assert!(json.get("diagnosticTest").is_none());
    monitor.snapshot = Some(sample(46));
    assert!(
        monitor
            .message("test", None)
            .unwrap()
            .ends_with(preview.as_ref())
    );
    assert_eq!(monitor.report(None).unwrap(), preview);
}

#[test]
fn agent_text_preserves_reproduction_details_and_requests_missing_steps() {
    let issue = "Click \"Finish\"\nAudio drifts 🤔";
    let prompt = agent_prompt(issue, "{}");
    assert!(prompt.contains(&serde_json::to_string(issue).unwrap()));
    assert!(prompt.contains("CapSoftware/Cap"));
    assert!(prompt.contains("regression test"));
    assert!(prompt.contains("pull request"));
    assert!(prompt.ends_with("{}"));
    assert!(agent_prompt("   ", "{}").contains("Ask me what happened"));
}

#[gpui::test]
fn signed_out_copy_works_offline_and_uploads_require_confirmation(cx: &mut gpui::TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    store::set_test_tauri_store_path(Some(temp.path().join("store")));
    cx.update(SignIn::init);
    let cx = cx.add_empty_window();
    let settings = cx.update(|window, cx| {
        cx.new(|cx| SettingsWindow::new_with_theme(Page::Feedback, Theme::light(), window, cx))
    });
    settings.update_in(cx, |settings, window, cx| {
        settings.pages.feedback_draft = "Reproduce this bug".into();
        settings.pages.monitor.push(sample(7));
        settings.copy_feedback(CopyTarget::Metrics, window, cx);
        let text = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(!text.contains("Reproduce this bug"));
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["snapshot"]["cpuPercent"],
            7.0
        );
        settings.copy_feedback(CopyTarget::Agent, window, cx);
        let prompt = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(prompt.contains("Reproduce this bug"));
        assert!(prompt.ends_with(&text));
        settings.upload_to_cap(UploadTarget::Logs, window, cx);
        assert_eq!(settings.pages.logs_upload, UploadStatus::Idle);
    });
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer(tr::common::cancel());
    cx.run_until_parked();
    settings.update_in(cx, |settings, window, cx| {
        assert_eq!(settings.pages.logs_upload, UploadStatus::Idle);
        settings.diagnostic_run(window, cx);
        settings.pages.diagnostic_duration_secs = 60;
    });
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer(tr::settings::feedback::diagnostic::run());
    cx.run_until_parked();
    settings.update_in(cx, |settings, window, cx| {
        assert!(matches!(settings.pages.diagnostic, DiagnosticStatus::Idle));
        assert!(settings.pages.diagnostic_cancel.is_none());
        settings.start_monitor(window, cx);
        assert!(settings.pages.monitor.task.is_some());
        assert!(settings.pages.monitor.disk_task.is_some());
        assert!(settings.pages.monitor.trace.is_some());
        settings.pages.monitor.push(sample(8));
        settings.pages.monitor.pause();
        assert!(settings.pages.monitor.task.is_none());
        assert!(settings.pages.monitor.disk_task.is_none());
        assert!(settings.pages.monitor.trace.is_none());
        assert!(settings.feedback_report().is_some());
        settings.pages.monitor.attach = true;
        settings.start_monitor(window, cx);
        assert!(!settings.pages.monitor.paused);
        assert!(!settings.pages.monitor.attach);
        assert!(settings.pages.monitor.readings.is_empty());
        settings.pages.monitor.push(sample(9));
        settings.pages.monitor.attach = true;
        settings.set_page(Page::General, window, cx);
        assert!(settings.pages.monitor.task.is_none());
        assert!(settings.pages.monitor.disk_task.is_none());
        assert!(settings.pages.monitor.trace.is_none());
        assert!(!settings.pages.monitor.attach);
        assert_eq!(settings.pages.feedback_draft, "Reproduce this bug");
        settings.pages.monitor.preview = settings.feedback_report();
        assert!(settings.pages.monitor.preview.is_some());
        settings.reset_feedback_session(window, cx);
        assert!(settings.pages.feedback_draft.is_empty());
        assert!(settings.pages.monitor.preview.is_none());
        assert!(settings.pages.monitor.snapshot.is_none());
    });
    store::set_test_tauri_store_path(None);
}

async fn receive_feedback(listener: &tokio::net::TcpListener, status: &str, reply: &str) -> String {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let (socket, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(socket);
    let mut line = String::new();
    let mut length = None;
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, "POST /api/desktop/feedback HTTP/1.1\r\n");
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    stream.read_exact(&mut body).await.unwrap();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
    let mut form = reqwest::Url::parse("http://localhost").unwrap();
    form.set_query(Some(std::str::from_utf8(&body).unwrap()));
    let fields = form.query_pairs().collect::<Vec<_>>();
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0].0, "feedback");
    assert_eq!(fields[1].0, "os");
    assert_eq!(fields[1].1, std::env::consts::OS);
    assert_eq!(fields[2].0, "version");
    assert_eq!(fields[2].1, env!("CARGO_PKG_VERSION"));
    fields[0].1.to_string()
}

#[gpui::test]
fn feedback_posts_only_the_selected_data_and_keeps_failed_drafts(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    store::set_test_tauri_store_path(Some(directory.path().join("store")));
    assert!(store::set_auth(Some(json!({
        "user_id": "fixture",
        "secret": { "api_key": "disposable-key" }
    }))));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    cx.update(|cx| {
        gpui_tokio::init_from_handle(cx, runtime.handle().clone());
        SignIn::init(cx);
    });
    let cx = cx.add_empty_window();
    let draft = "Audio & video drifted.\nSteps + details";
    let settings = cx.update(|window, cx| {
        cx.new(|cx| {
            let mut settings =
                SettingsWindow::new_with_theme(Page::Feedback, Theme::light(), window, cx);
            settings.settings.server_url = format!("http://{}", listener.local_addr().unwrap());
            settings.pages.feedback_draft = draft.into();
            settings.pages.monitor.push(sample(3));
            settings
        })
    });
    for (status, reply, success) in [
        ("500 Internal Server Error", "{}", false),
        ("200 OK", "{}", false),
        ("200 OK", r#"{"success":true}"#, true),
    ] {
        let expected = settings.update_in(cx, |settings, window, cx| {
            let expected = if success {
                settings.pages.monitor.pause();
                let report = settings.feedback_report().unwrap();
                settings.pages.monitor.preview = Some(report.clone());
                settings.pages.monitor.attach = true;
                format!("{draft}\n\nCap diagnostics\n{report}")
            } else {
                assert!(!settings.pages.monitor.attach);
                draft.to_string()
            };
            settings.feedback_submit(window, cx);
            assert_eq!(settings.pages.feedback, FeedbackStatus::Pending);
            expected
        });
        cx.run_until_parked();
        let received = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let received = receive_feedback(&listener, status, reply).await;
                while runtime.metrics().num_alive_tasks() > 0 {
                    tokio::task::yield_now().await;
                }
                received
            })
            .await
            .unwrap()
        });
        assert_eq!(received, expected);
        cx.run_until_parked();
        settings.update_in(cx, |settings, _, cx| {
            assert!(!settings.pages.feedback_input.read(cx).is_disabled());
            assert!(!settings.pages.monitor.attach);
            if success {
                assert_eq!(settings.pages.feedback, FeedbackStatus::Success);
            } else {
                assert!(matches!(settings.pages.feedback, FeedbackStatus::Error(_)));
                assert_eq!(settings.pages.feedback_draft, draft);
            }
        });
    }
    store::set_test_tauri_store_path(None);
}
