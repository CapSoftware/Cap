use super::{
    LinuxCaptureSource, PipewireNodeInput, VideoInfo, WAYLAND_SHARING_ENDED, WaylandPortalCapture,
    WaylandPortalReuse, open_wayland_portal, wayland_portal_for_segment,
    portal_grants::{self, open_wayland_portal_with, wayland_stream_output},
};
use crate::output_pipeline::PipelineBuildScope;
use ashpd::desktop::screencast::CursorMode;
use ashpd::zbus::{
    self, Connection,
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};
use std::{
    collections::HashMap,
    io::Read as _,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const CHILD_CASE: &str = "CAP_TEST_PRIVATE_SCREENCAST_PORTAL";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Capture,
    PendingStart,
    RemoteUnavailable,
    CloseRejected,
    MissingObject,
    MissingMethod,
    /// A start with a restore token fails ("Other").
    RefuseToken,
    /// A start with a restore token is cancelled, as when the dialog the
    /// refused token brings up is dismissed.
    CancelToken,
    /// The person stops sharing after the first remote: the portal ends the
    /// session and refuses it from then on.
    SharingEnds,
}

struct PortalSession {
    closes: Arc<AtomicUsize>,
    live: Arc<AtomicUsize>,
    behavior: Behavior,
    closed: Arc<tokio::sync::Notify>,
}
#[zbus::interface(name = "org.freedesktop.portal.Session", crate = "ashpd::zbus")]
impl PortalSession {
    fn close(&self) -> zbus::fdo::Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        if self.behavior == Behavior::MissingObject {
            return Err(zbus::fdo::Error::UnknownObject(
                "fixture session already removed".into(),
            ));
        }
        if self.behavior == Behavior::MissingMethod {
            return Err(zbus::fdo::Error::UnknownMethod(
                "fixture session already removed".into(),
            ));
        }
        if self.behavior == Behavior::CloseRejected {
            return Err(zbus::fdo::Error::Failed("fixture close failed".into()));
        }
        self.live.fetch_sub(1, Ordering::SeqCst);
        self.closed.notify_one();
        Ok(())
    }
    #[zbus(property)]
    fn version(&self) -> u32 {
        1
    }
}
struct Portal {
    closes: Arc<AtomicUsize>,
    live: Arc<AtomicUsize>,
    peers: Arc<Mutex<Vec<UnixStream>>>,
    behavior: Behavior,
    started: Arc<tokio::sync::Notify>,
    closed: Arc<tokio::sync::Notify>,
    /// Each SelectSources call's restore token and persist mode.
    selects: Arc<Mutex<Vec<(Option<String>, u32)>>>,
    issued: Arc<AtomicUsize>,
    /// Where the shared stream sits in the layout.
    stream_at: (i32, i32),
    /// The output name the stream reports, as xdg-desktop-portal-hyprland and
    /// KDE do.
    mapping_id: Option<&'static str>,
    node: u32,
    /// A real PipeWire socket to hand out as the remote, for tests that capture.
    pipewire: Option<std::path::PathBuf>,
}

fn request_path(header: &Header<'_>, token: &str, kind: &str) -> OwnedObjectPath {
    let sender = header
        .sender()
        .unwrap()
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    format!("/org/freedesktop/portal/desktop/{kind}/{sender}/{token}")
        .try_into()
        .unwrap()
}
async fn respond(
    connection: &Connection,
    header: &Header<'_>,
    token: &str,
    body: HashMap<&str, Value<'_>>,
) -> zbus::fdo::Result<OwnedObjectPath> {
    respond_with(connection, header, token, 0, body).await
}
async fn respond_with(
    connection: &Connection,
    header: &Header<'_>,
    token: &str,
    code: u32,
    body: HashMap<&str, Value<'_>>,
) -> zbus::fdo::Result<OwnedObjectPath> {
    let path = request_path(header, token, "request");
    connection
        .emit_signal(
            header.sender().map(|sender| sender.as_str()),
            path.as_str(),
            "org.freedesktop.portal.Request",
            "Response",
            &(code, body),
        )
        .await?;
    Ok(path)
}

#[zbus::interface(name = "org.freedesktop.portal.ScreenCast", crate = "ashpd::zbus")]
impl Portal {
    async fn create_session(
        &self,
        options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let token = options["handle_token"].downcast_ref::<&str>().unwrap();
        let session_token = options["session_handle_token"]
            .downcast_ref::<&str>()
            .unwrap();
        let session_path = request_path(&header, session_token, "session");
        connection
            .object_server()
            .at(
                session_path.clone(),
                PortalSession {
                    closes: self.closes.clone(),
                    live: self.live.clone(),
                    behavior: self.behavior,
                    closed: self.closed.clone(),
                },
            )
            .await?;
        self.live.fetch_add(1, Ordering::SeqCst);
        respond(
            connection,
            &header,
            token,
            HashMap::from([("session_handle", Value::from(session_path.as_str()))]),
        )
        .await
    }
    async fn select_sources(
        &self,
        _session: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let restore_token = options
            .get("restore_token")
            .map(|token| token.downcast_ref::<&str>().unwrap().to_string());
        let persist_mode = options
            .get("persist_mode")
            .map_or(0, |mode| mode.downcast_ref::<u32>().unwrap());
        self.selects
            .lock()
            .unwrap()
            .push((restore_token, persist_mode));
        respond(
            connection,
            &header,
            options["handle_token"].downcast_ref::<&str>().unwrap(),
            HashMap::new(),
        )
        .await
    }
    async fn start(
        &self,
        _session: OwnedObjectPath,
        _parent: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        if self.behavior == Behavior::PendingStart {
            self.started.notify_one();
            self.closed.notified().await;
        }
        let handle_token = options["handle_token"].downcast_ref::<&str>().unwrap();
        let (sent_token, persist_mode) = self.selects.lock().unwrap().last().cloned().unwrap();
        if sent_token.is_some() {
            let code = match self.behavior {
                Behavior::RefuseToken => Some(2),
                Behavior::CancelToken => Some(1),
                _ => None,
            };
            if let Some(code) = code {
                return respond_with(connection, &header, handle_token, code, HashMap::new()).await;
            }
        }
        let streams = vec![(
            self.node,
            HashMap::from([
                ("size", Value::from((1920_i32, 1080_i32))),
                ("position", Value::from(self.stream_at)),
            ]),
        )];
        let streams = streams
            .into_iter()
            .map(|(node, mut properties)| {
                if let Some(mapping_id) = self.mapping_id {
                    properties.insert("mapping_id", Value::from(mapping_id));
                }
                (node, properties)
            })
            .collect::<Vec<_>>();
        let mut body = HashMap::from([("streams", Value::from(streams))]);
        if persist_mode != 0 {
            let issued = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
            body.insert("restore_token", Value::from(format!("token-{issued}")));
            body.insert("persist_mode", Value::from(persist_mode));
        }
        respond(connection, &header, handle_token, body).await
    }
    fn open_pipe_wire_remote(
        &self,
        _session: OwnedObjectPath,
        _options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
        if self.behavior == Behavior::RemoteUnavailable {
            return Err(zbus::fdo::Error::Failed(
                "fixture remote unavailable".into(),
            ));
        }
        if self.behavior == Behavior::SharingEnds && !self.peers.lock().unwrap().is_empty() {
            return Err(zbus::fdo::Error::AccessDenied("Invalid session".into()));
        }
        if let Some(path) = &self.pipewire {
            let socket = UnixStream::connect(path).unwrap();
            return Ok(OwnedFd::from(socket).into());
        }
        let (fd, peer) = UnixStream::pair().unwrap();
        self.peers.lock().unwrap().push(peer);
        Ok(OwnedFd::from(fd).into())
    }
    #[zbus(property)]
    fn version(&self) -> u32 {
        5
    }
    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        3
    }
}

async fn probe(case: &str) -> anyhow::Result<()> {
    let behavior = match case {
        "cancel-start" => Behavior::PendingStart,
        "fd-error" => Behavior::RemoteUnavailable,
        "close-error" => Behavior::CloseRejected,
        "already-closed-object" => Behavior::MissingObject,
        "already-closed-method" => Behavior::MissingMethod,
        "resume-after-sharing-ended" => Behavior::SharingEnds,
        _ => Behavior::Capture,
    };
    let closes = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let peers = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(tokio::sync::Notify::new());
    let closed = Arc::new(tokio::sync::Notify::new());
    let connection = zbus::connection::Builder::session()?
        .name("org.freedesktop.portal.Desktop")?
        .serve_at(
            "/org/freedesktop/portal/desktop",
            Portal {
                closes: closes.clone(),
                live: live.clone(),
                peers: peers.clone(),
                behavior,
                started: started.clone(),
                closed,
                selects: Arc::default(),
                issued: Arc::default(),
                stream_at: (0, 0),
                mapping_id: None,
                node: 42,
                pipewire: None,
            },
        )?
        .build()
        .await?;
    let proxy = ashpd::desktop::screencast::Screencast::new().await?;
    let proxy = &proxy;
    if case == "cancel-start" {
        let scope = PipelineBuildScope::new_lifetime();
        scope.run(async {
            tokio::select! {
                result = open_wayland_portal_with(proxy, &LinuxCaptureSource::Display, CursorMode::Hidden, None, &[], None) => panic!("unexpected finished start: {:?}", result.err()),
                _ = started.notified() => {}
            }
        }).await;
        scope.cancel_and_join().await.map_err(anyhow::Error::msg)?;
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "cancelled startup must close its acquired session"
        );
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        return Ok(());
    }
    if case == "resume-same-session" || case == "resume-after-sharing-ended" {
        let reuse = WaylandPortalReuse::default();
        let scope = PipelineBuildScope::new_lifetime();
        let (first, kept) = scope
            .run(reuse.scope(
                true,
                wayland_portal_for_segment(&LinuxCaptureSource::Display, false, None),
            ))
            .await?;
        assert!(!kept);
        assert_eq!(first.stream.pipe_wire_node_id(), 42);
        // Pause: the segment's capture stops and drops what it read.
        drop(first);
        tokio::task::yield_now().await;
        assert_eq!(
            live.load(Ordering::SeqCst),
            1,
            "a paused recording must keep its screen-cast session"
        );
        assert_eq!(closes.load(Ordering::SeqCst), 0);
        let resumed = scope
            .child_transaction()
            .run(reuse.scope(
                false,
                wayland_portal_for_segment(&LinuxCaptureSource::Display, false, None),
            ))
            .await;
        assert_eq!(
            live.load(Ordering::SeqCst),
            1,
            "resuming must not open another session, which asks to share again"
        );
        if behavior == Behavior::SharingEnds {
            let error = resumed.err().expect("an ended session cannot resume");
            assert_eq!(error.to_string(), WAYLAND_SHARING_ENDED);
        } else {
            let (resumed, kept) = resumed?;
            assert!(kept);
            assert_eq!(resumed.stream.pipe_wire_node_id(), 42);
            assert_eq!(
                peers.lock().unwrap().len(),
                2,
                "the resumed segment reads a new PipeWire remote of the same session"
            );
        }
        // Stop lets the session go, and the lifetime join sees it close.
        reuse.release();
        let report = scope.cancel_and_join_report().await;
        assert!(report.quiescent);
        assert!(report.error.is_none());
        assert_eq!(live.load(Ordering::SeqCst), 0);
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        return Ok(());
    }
    if case == "resume-after-release" {
        // Stop released the kept session while a resume was being built.
        let reuse = WaylandPortalReuse::default();
        let scope = PipelineBuildScope::new_lifetime();
        let (first, _) = scope
            .run(reuse.scope(
                true,
                wayland_portal_for_segment(&LinuxCaptureSource::Display, false, None),
            ))
            .await?;
        drop(first);
        reuse.release();
        let resumed = scope
            .child_transaction()
            .run(reuse.scope(
                false,
                wayland_portal_for_segment(&LinuxCaptureSource::Display, false, None),
            ))
            .await;
        let error = resumed.err().expect("a released session cannot resume");
        assert_eq!(error.to_string(), WAYLAND_SHARING_ENDED);
        let report = scope.cancel_and_join_report().await;
        assert!(report.quiescent);
        assert_eq!(
            closes.load(Ordering::SeqCst),
            1,
            "a resume after release must not open a session, which asks to share again"
        );
        assert_eq!(live.load(Ordering::SeqCst), 0);
        return Ok(());
    }
    if case == "fd-error" {
        let scope = PipelineBuildScope::new_lifetime();
        let result = scope
            .run(open_wayland_portal_with(
                proxy,
                &LinuxCaptureSource::Display,
                CursorMode::Hidden,
                None,
                &[],
                None,
            ))
            .await;
        assert!(result.is_err());
        scope.cancel_and_join().await.map_err(anyhow::Error::msg)?;
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "failed startup must close its acquired session"
        );
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        return Ok(());
    }
    for _ in 1..=if case == "repeat-stop" { 2 } else { 1 } {
        let parent = PipelineBuildScope::new_lifetime();
        let scope = if case == "committed-stop" {
            parent.child_transaction()
        } else {
            parent.clone()
        };
        let capture = tokio::time::timeout(
            Duration::from_secs(3),
            scope.run(open_wayland_portal_with(
                proxy,
                &LinuxCaptureSource::Display,
                CursorMode::Hidden,
                None,
                &[],
                None,
            )),
        )
        .await??;
        if case == "committed-stop" {
            assert!(
                scope.idle_report().is_none(),
                "session cleanup must be owned before commit"
            );
            assert!(scope.commit());
            assert!(
                parent.idle_report().is_none(),
                "the lifetime parent must retain ownership after commit"
            );
        }
        assert_eq!(capture.stream.pipe_wire_node_id(), 42);
        let WaylandPortalCapture {
            stream,
            fd,
            portal_session,
        } = capture;
        drop(stream);
        drop(fd);
        std::thread::spawn(move || drop(portal_session))
            .join()
            .unwrap();
        if behavior == Behavior::MissingObject || behavior == Behavior::MissingMethod {
            live.fetch_sub(1, Ordering::SeqCst);
        }
        let report = parent.cancel_and_join_report().await;
        let mut byte = [0_u8];
        let mut peer = peers.lock().unwrap().pop().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1)))?;
        assert_eq!(
            peer.read(&mut byte)?,
            0,
            "the capture PipeWire remote must have closed"
        );
        if case == "close-error" {
            assert!(
                !report.quiescent,
                "a portal close failure must not be reported as joined cleanup"
            );
            assert!(report.error.is_some_and(|error| {
                error.contains("close Wayland screen capture portal session")
            }));
            assert_eq!(live.load(Ordering::SeqCst), 1);
            return Ok(());
        }
        assert!(report.quiescent);
        assert!(report.error.is_none());
        if behavior == Behavior::MissingObject || behavior == Behavior::MissingMethod {
            assert_eq!(closes.load(Ordering::SeqCst), 1);
            return Ok(());
        }
    }
    assert_eq!(
        live.load(Ordering::SeqCst),
        0,
        "dropping captures must close the portal session"
    );
    assert_eq!(
        closes.load(Ordering::SeqCst),
        if case == "repeat-stop" { 2 } else { 1 }
    );
    drop(connection);
    Ok(())
}

#[test]
fn portal_sessions_end_with_capture() {
    if let Ok(case) = std::env::var(CHILD_CASE) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(8), probe(&case))
                .await
                .unwrap()
                .unwrap();
        });
        return;
    }
    let module = module_path!().split_once("::").unwrap().1;
    let test = format!("{module}::portal_sessions_end_with_capture");
    for case in [
        "repeat-stop",
        "committed-stop",
        "cancel-start",
        "fd-error",
        "close-error",
        "already-closed-object",
        "already-closed-method",
        "resume-same-session",
        "resume-after-sharing-ended",
        "resume-after-release",
    ] {
        let output = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture", "--test-threads=1"])
            .env(CHILD_CASE, case)
            .output()
            .expect("the Wayland portal regression requires dbus-run-session");
        assert!(
            output.status.success(),
            "{case}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

const GRANT_CASE: &str = "CAP_TEST_PRIVATE_SCREENCAST_GRANTS";

fn layout(names: &[&str]) -> Vec<(Option<String>, scap_targets::bounds::LogicalBounds)> {
    use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            (
                Some(name.to_string()),
                LogicalBounds::new(
                    LogicalPosition::new(1920.0 * index as f64, 0.0),
                    LogicalSize::new(1920.0, 1080.0),
                ),
            )
        })
        .collect()
}

async fn grant_probe(case: &str) -> anyhow::Result<()> {
    let behavior = match case {
        "refused" => Behavior::RefuseToken,
        "cancelled" => Behavior::CancelToken,
        _ => Behavior::Capture,
    };
    let live = Arc::new(AtomicUsize::new(0));
    let selects = Arc::new(Mutex::new(Vec::new()));
    let peers = Arc::new(Mutex::new(Vec::new()));
    let _connection = zbus::connection::Builder::session()?
        .name("org.freedesktop.portal.Desktop")?
        .serve_at(
            "/org/freedesktop/portal/desktop",
            Portal {
                closes: Arc::default(),
                live: live.clone(),
                peers,
                behavior,
                started: Arc::default(),
                closed: Arc::default(),
                selects: selects.clone(),
                issued: Arc::default(),
                // The stream is always at (0, 0): display A by position.
                stream_at: (0, 0),
                // "mapping-id": the stream names output 2, as xdph does for its
                // second monitor while still reporting (0, 0).
                mapping_id: matches!(case, "mapping-id" | "mismatch-named").then_some("OUT-2"),
                node: 42,
                pipewire: None,
            },
        )?
        .build()
        .await?;
    let proxy = ashpd::desktop::screencast::Screencast::new().await?;
    let proxy = &proxy;
    let dir = tempfile::tempdir()?;
    let grants = dir.path().join("cap").join("screencast-grants.json");
    let key = |output: &str| portal_grants::display_key(output, CursorMode::Hidden);
    let open_with_cursor =
        |source: LinuxCaptureSource,
         cursor_mode: CursorMode,
         selected: Option<&'static str>,
         outputs: Vec<(Option<String>, scap_targets::bounds::LogicalBounds)>| {
            let grants = grants.clone();
            async move {
                let scope = crate::output_pipeline::PipelineBuildScope::new_lifetime();
                let result = scope
                    .run(open_wayland_portal_with(
                        proxy,
                        &source,
                        cursor_mode,
                        selected,
                        &outputs,
                        Some(&grants),
                    ))
                    .await;
                let failed = result.as_ref().err().map(|error| format!("{error:#}"));
                drop(result);
                scope.cancel_and_join().await.map_err(anyhow::Error::msg)?;
                anyhow::Ok(failed)
            }
        };
    let open =
        |source, selected, outputs| open_with_cursor(source, CursorMode::Hidden, selected, outputs);
    let sent = || selects.lock().unwrap().clone();

    match case {
        // Two recordings of one display: the first asks and keeps the token,
        // the second hands it back and keeps the new one.
        "reuse" => {
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("A"), layout(&["A"])).await?,
                None
            );
            assert_eq!(sent(), vec![(None, 2)]);
            assert_eq!(
                portal_grants::load(&grants, &key("A")).as_deref(),
                Some("token-1")
            );
            assert_eq!(
                open(LinuxCaptureSource::Area, Some("A"), layout(&["A"])).await?,
                None
            );
            assert_eq!(sent(), vec![(None, 2), (Some("token-1".into()), 2)]);
            assert_eq!(
                portal_grants::load(&grants, &key("A")).as_deref(),
                Some("token-2")
            );
        }
        // With two displays, a stream that does not name its output keeps
        // nothing: its position alone cannot tell them apart (xdph 1.3 sends
        // (0, 0) for every monitor and no mapping id).
        "xdph-1.3-two-displays" => {
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("B"), layout(&["A", "B"])).await?,
                None
            );
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("A"), layout(&["A", "B"])).await?,
                None
            );
            assert_eq!(sent(), vec![(None, 2), (None, 2)]);
            assert!(!grants.exists());
        }
        // A token that brings back a different display is dropped and the
        // dialog asked instead; the first session is closed.
        "mismatch" => {
            portal_grants::store(&grants, &key("B"), Some("old"))?;
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("B"), layout(&["A", "B"])).await?,
                None
            );
            assert_eq!(sent(), vec![(Some("old".into()), 2), (None, 2)]);
            assert_eq!(portal_grants::load(&grants, &key("B")), None);
            assert_eq!(portal_grants::load(&grants, &key("A")), None);
        }
        // The same when the restored stream names another output: it is
        // dropped, the dialog asked, and the shared output keeps the grant.
        "mismatch-named" => {
            let one: &'static str =
                Box::leak(portal_grants::wayland_output_id("OUT-1").into_boxed_str());
            let two: &'static str =
                Box::leak(portal_grants::wayland_output_id("OUT-2").into_boxed_str());
            let mut outputs = layout(&["A", "B"]);
            outputs[0].0 = Some(one.to_string());
            outputs[1].0 = Some(two.to_string());
            portal_grants::store(&grants, &key(one), Some("old"))?;
            assert_eq!(
                open(LinuxCaptureSource::Display, Some(one), outputs).await?,
                None
            );
            assert_eq!(sent(), vec![(Some("old".into()), 2), (None, 2)]);
            assert_eq!(portal_grants::load(&grants, &key(one)), None);
            assert_eq!(
                portal_grants::load(&grants, &key(two)).as_deref(),
                Some("token-2")
            );
        }
        // A stream no display matches keeps nothing.
        "unknown-display" => {
            let mut outputs = layout(&["A", "B"]);
            outputs[0].1 = outputs[1].1;
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("A"), outputs).await?,
                None
            );
            assert!(!grants.exists());
        }
        // A refused token falls back to the dialog with no error.
        "refused" => {
            portal_grants::store(&grants, &key("A"), Some("stale"))?;
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("A"), layout(&["A"])).await?,
                None
            );
            assert_eq!(sent(), vec![(Some("stale".into()), 2), (None, 2)]);
            assert_eq!(
                portal_grants::load(&grants, &key("A")).as_deref(),
                Some("token-1")
            );
        }
        // Dismissing the dialog is the person's answer: no second dialog.
        "cancelled" => {
            portal_grants::store(&grants, &key("A"), Some("stale"))?;
            let failed = open(LinuxCaptureSource::Display, Some("A"), layout(&["A"])).await?;
            assert!(failed.is_some_and(|error| error.contains("cancelled")));
            assert_eq!(sent(), vec![(Some("stale".into()), 2)]);
            assert_eq!(portal_grants::load(&grants, &key("A")), None);
        }
        // A grant made with the cursor hidden is never restored into a
        // session that asks for it embedded, and the other way round.
        "cursor-mode" => {
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("A"), layout(&["A"])).await?,
                None
            );
            assert_eq!(
                open_with_cursor(
                    LinuxCaptureSource::Display,
                    CursorMode::Embedded,
                    Some("A"),
                    layout(&["A"])
                )
                .await?,
                None
            );
            assert_eq!(sent(), vec![(None, 2), (None, 2)]);
            let embedded = portal_grants::display_key("A", CursorMode::Embedded);
            assert_eq!(
                portal_grants::load(&grants, &key("A")).as_deref(),
                Some("token-1")
            );
            assert_eq!(
                portal_grants::load(&grants, &embedded).as_deref(),
                Some("token-2")
            );
            assert_eq!(
                open_with_cursor(
                    LinuxCaptureSource::Display,
                    CursorMode::Embedded,
                    Some("A"),
                    layout(&["A"])
                )
                .await?,
                None
            );
            assert_eq!(sent().last().cloned(), Some((Some("token-2".into()), 2)));
            assert_eq!(
                open(LinuxCaptureSource::Display, Some("A"), layout(&["A"])).await?,
                None
            );
            assert_eq!(sent().last().cloned(), Some((Some("token-1".into()), 2)));
        }
        // A stream that names its output is kept under that output, even
        // when its position is another display's.
        "mapping-id" => {
            let one: &'static str =
                Box::leak(portal_grants::wayland_output_id("OUT-1").into_boxed_str());
            let two: &'static str =
                Box::leak(portal_grants::wayland_output_id("OUT-2").into_boxed_str());
            let named = || {
                let mut outputs = layout(&["A", "B"]);
                outputs[0].0 = Some(one.to_string());
                outputs[1].0 = Some(two.to_string());
                outputs
            };
            assert_eq!(
                open(LinuxCaptureSource::Display, Some(two), named()).await?,
                None
            );
            assert_eq!(
                portal_grants::load(&grants, &key(two)).as_deref(),
                Some("token-1")
            );
            assert_eq!(portal_grants::load(&grants, &key(one)), None);
            assert_eq!(
                open(LinuxCaptureSource::Display, Some(one), named()).await?,
                None
            );
            assert_eq!(sent().last().cloned(), Some((None, 2)));
            assert_eq!(
                open(LinuxCaptureSource::Display, Some(two), named()).await?,
                None
            );
            assert_eq!(sent().last().cloned(), Some((Some("token-2".into()), 2)));
        }
        // Window sources keep the dialog: nothing persisted, nothing kept.
        "window" => {
            let scope = crate::output_pipeline::PipelineBuildScope::new_lifetime();
            let result = scope
                .run(open_wayland_portal_with(
                    proxy,
                    &LinuxCaptureSource::Window {
                        id: "0".parse().unwrap(),
                    },
                    CursorMode::Hidden,
                    None,
                    &[],
                    None,
                ))
                .await;
            assert!(result.is_ok());
            drop(result);
            scope.cancel_and_join().await.map_err(anyhow::Error::msg)?;
            assert_eq!(sent(), vec![(None, 0)]);
        }
        _ => unreachable!("unknown case {case}"),
    }
    for _ in 0..50 {
        if live.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        live.load(Ordering::SeqCst),
        0,
        "every portal session must be closed"
    );
    Ok(())
}

#[test]
fn display_streams_are_matched_to_one_output() {
    // Two displays and a stream without a name: never matched, even where the
    // position fits one of them (xdph 1.3 reports (0, 0) for both).
    let two = layout(&["A", "B"]);
    assert_eq!(
        wayland_stream_output(None, Some((0, 0)), Some((1920, 1080)), &two),
        None
    );
    assert_eq!(
        wayland_stream_output(None, Some((1920, 0)), Some((1920, 1080)), &two),
        None
    );
    let one = layout(&["A"]);
    assert_eq!(wayland_stream_output(None, None, None, &one), Some("A"));
    assert_eq!(
        wayland_stream_output(None, Some((0, 0)), Some((1920, 1080)), &one),
        Some("A")
    );
    assert_eq!(
        wayland_stream_output(None, Some((0, 0)), Some((3840, 2160)), &one),
        None
    );
    let mut named = layout(&["A", "B"]);
    named[0].0 = Some(super::portal_grants::wayland_output_id("OUT-1"));
    named[1].0 = Some(super::portal_grants::wayland_output_id("OUT-2"));
    let two_id = super::portal_grants::wayland_output_id("OUT-2");
    assert_eq!(
        wayland_stream_output(Some("OUT-2"), Some((0, 0)), Some((1920, 1080)), &named),
        Some(two_id.as_str())
    );
    assert_eq!(
        wayland_stream_output(Some("OUT-9"), Some((0, 0)), Some((1920, 1080)), &named),
        None
    );
    let unnamed = vec![(None, one[0].1)];
    assert_eq!(wayland_stream_output(None, None, None, &unnamed), None);
}

#[test]
fn display_grants_skip_the_dialog() {
    if let Ok(case) = std::env::var(GRANT_CASE) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(8), grant_probe(&case))
                .await
                .unwrap()
                .unwrap();
        });
        return;
    }
    let module = module_path!().split_once("::").unwrap().1;
    let test = format!("{module}::display_grants_skip_the_dialog");
    for case in [
        "reuse",
        "xdph-1.3-two-displays",
        "mismatch",
        "mismatch-named",
        "unknown-display",
        "refused",
        "cancelled",
        "cursor-mode",
        "mapping-id",
        "window",
    ] {
        let output = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture", "--test-threads=1"])
            .env(GRANT_CASE, case)
            .output()
            .expect("the Wayland portal regression requires dbus-run-session");
        assert!(
            output.status.success(),
            "{case}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// A resume at a new size (the screen's scale changed while paused) replaces
/// the kept stream. If that resume is then discarded (Pause or Stop before it
/// is built), its cleanup must not wait on the new stream, which belongs to the
/// recording; and Stop's cleanup must still end it. Runs with a real PipeWire
/// producer; the name extends the producer tests' filter so their job runs it.
#[test]
#[ignore = "needs a PipeWire daemon, a session bus and CAP_FAKE_NIRI_PRODUCER"]
fn frames_from_a_producer_that_shares_only_dmabufs_are_captured_after_a_discarded_resize_resume() {
    use std::io::BufRead;

    let producer = std::env::var("CAP_FAKE_NIRI_PRODUCER")
        .expect("set CAP_FAKE_NIRI_PRODUCER to the built producer");
    let mut child = Command::new(producer)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let stdout = child.stdout.take().unwrap();
    let _child = Kill(child);
    let (node_tx, node_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if let Some(node) = line.strip_prefix("node ") {
                let _ = node_tx.send(node.trim().parse::<u32>().unwrap());
            }
        }
    });
    let node_id = node_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the producer announced no node");
    let runtime_dir = std::env::var("PIPEWIRE_RUNTIME_DIR")
        .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
        .unwrap();
    let socket = std::path::PathBuf::from(format!("{runtime_dir}/pipewire-0"));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let closes = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicUsize::new(0));
        let _connection = zbus::connection::Builder::session()
            .unwrap()
            .name("org.freedesktop.portal.Desktop")
            .unwrap()
            .serve_at(
                "/org/freedesktop/portal/desktop",
                Portal {
                    closes: closes.clone(),
                    live: live.clone(),
                    peers: Arc::new(Mutex::new(Vec::new())),
                    behavior: Behavior::Capture,
                    started: Arc::new(tokio::sync::Notify::new()),
                    closed: Arc::new(tokio::sync::Notify::new()),
                    node: node_id,
                    pipewire: Some(socket),
                    selects: Arc::default(),
                    issued: Arc::default(),
                    stream_at: (0, 0),
                    mapping_id: None,
                },
            )
            .unwrap()
            .build()
            .await
            .unwrap();
        let node = |fd| PipewireNodeInput {
            fd,
            node_id,
            fps: 30,
            crop_bounds: None,
            video_crop_meta: false,
            keep_shape: false,
        };
        let size = |width, height| {
            VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::BGRZ, width, height, 30)
        };
        let reuse = WaylandPortalReuse::default();
        let root = PipelineBuildScope::new_lifetime();

        // Segment 0 opens the session and keeps its stream.
        let (first, kept) = root
            .run(reuse.scope(
                true,
                wayland_portal_for_segment(&LinuxCaptureSource::Display, false, None),
            ))
            .await
            .unwrap();
        assert!(!kept);
        let capture = root
            .run(async { reuse.capture(size(640, 360), node(first.fd), &first.portal_session) })
            .await
            .unwrap();
        drop(capture);
        drop(first.portal_session);

        // Resumed at a new size: a new stream replaces the kept one, inside the
        // resume's own scope; then the resume is discarded.
        let resume = root.child_transaction();
        let (second, kept) = resume
            .run(reuse.scope(
                false,
                wayland_portal_for_segment(&LinuxCaptureSource::Display, false, None),
            ))
            .await
            .unwrap();
        assert!(kept);
        let replacement = resume
            .run(async { reuse.capture(size(320, 180), node(second.fd), &second.portal_session) })
            .await
            .unwrap();
        drop(replacement);
        drop(second.portal_session);
        tokio::time::timeout(Duration::from_secs(3), resume.cancel_and_join())
            .await
            .expect("a discarded resume's cleanup waited on the recording's kept stream")
            .unwrap();

        // Stop: the kept stream and the session end, and the join sees both.
        reuse.release();
        let report = tokio::time::timeout(Duration::from_secs(5), root.cancel_and_join_report())
            .await
            .expect("Stop's cleanup did not finish");
        assert!(report.quiescent, "{:?}", report.error);
        assert_eq!(live.load(Ordering::SeqCst), 0);
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    });
}
