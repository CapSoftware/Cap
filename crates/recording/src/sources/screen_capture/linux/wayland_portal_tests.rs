use super::{
    LinuxCaptureSource, WaylandPortalCapture, portal_cursor_mode,
    portal_grants::{self, open_wayland_portal_with, wayland_stream_output},
    stop_when_share_ends, wait_for_share_transition,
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
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const CHILD_CASE: &str = "CAP_TEST_PRIVATE_SCREENCAST_PORTAL";
const CURSOR_CASE: &str = "CAP_TEST_PRIVATE_SCREENCAST_CURSOR_RESTORE";

#[test]
fn wait_for_share_transition_only_on_affected_desktop_captures() {
    let window = LinuxCaptureSource::Window {
        id: "0".parse().unwrap(),
    };
    for desktop in ["Hyprland", "session:Hyprland", "hyprland:other"] {
        for source in [LinuxCaptureSource::Area, LinuxCaptureSource::Display] {
            assert!(wait_for_share_transition(&source, Some(desktop)));
        }
        assert!(!wait_for_share_transition(&window, Some(desktop)));
    }
    for desktop in [
        None,
        Some("KDE"),
        Some("GNOME"),
        Some("niri"),
        Some("not-Hyprland"),
    ] {
        assert!(!wait_for_share_transition(
            &LinuxCaptureSource::Display,
            desktop
        ));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Capture,
    CancelSelection,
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
    /// The desktop closes the session, as GNOME's "Stop sharing" does.
    EndShare,
    /// Offers the cursor as metadata (cursor modes hidden, embedded, metadata).
    CursorMetadata,
}

struct PendingRequest {
    session_closes: Arc<AtomicUsize>,
}

static REQUEST_CLOSED_FIRST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[zbus::interface(name = "org.freedesktop.portal.Request", crate = "ashpd::zbus")]
impl PendingRequest {
    fn close(&self) {
        REQUEST_CLOSED_FIRST.store(
            self.session_closes.load(Ordering::SeqCst) == 0,
            Ordering::SeqCst,
        );
    }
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
    /// The `cursor_mode` the last SelectSources asked for.
    cursor_mode: Arc<AtomicU32>,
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
        if let Some(mode) = options.get("cursor_mode") {
            self.cursor_mode
                .store(mode.downcast_ref::<u32>().unwrap(), Ordering::SeqCst);
        }
        respond_with(
            connection,
            &header,
            options["handle_token"].downcast_ref::<&str>().unwrap(),
            u32::from(self.behavior == Behavior::CancelSelection),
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
        let handle_token = options["handle_token"].downcast_ref::<&str>().unwrap();
        if self.behavior == Behavior::PendingStart {
            let path = request_path(&header, handle_token, "request");
            connection
                .object_server()
                .at(
                    path.clone(),
                    PendingRequest {
                        session_closes: self.closes.clone(),
                    },
                )
                .await?;
            self.started.notify_one();
            return Ok(path);
        }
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
            42_u32,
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
        session: OwnedObjectPath,
        _options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
        if self.behavior == Behavior::RemoteUnavailable {
            return Err(zbus::fdo::Error::Failed(
                "fixture remote unavailable".into(),
            ));
        }
        if self.behavior == Behavior::EndShare {
            let connection = connection.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let details = HashMap::<&str, Value<'_>>::new();
                    let _ = connection
                        .emit_signal(
                            None::<&str>,
                            &session,
                            "org.freedesktop.portal.Session",
                            "Closed",
                            &details,
                        )
                        .await;
                }
            });
        }
        let (fd, peer) = UnixStream::pair().unwrap();
        self.peers.lock().unwrap().push(peer);
        Ok(OwnedFd::from(fd).into())
    }
    // The portal spells this property in lower case; ashpd reads it to
    // decide which other properties it may ask for.
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        5
    }
    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        if self.behavior == Behavior::CursorMetadata {
            7
        } else {
            3
        }
    }
}

async fn probe(case: &str) -> anyhow::Result<()> {
    let behavior = match case {
        "cancel-selection" => Behavior::CancelSelection,
        "cancel-start" => Behavior::PendingStart,
        "fd-error" => Behavior::RemoteUnavailable,
        "ended-by-desktop" => Behavior::EndShare,
        "close-error" => Behavior::CloseRejected,
        "already-closed-object" => Behavior::MissingObject,
        "already-closed-method" => Behavior::MissingMethod,
        "cursor-metadata" | "cursor-other-desktop" => Behavior::CursorMetadata,
        _ => Behavior::Capture,
    };
    let closes = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let peers = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(tokio::sync::Notify::new());
    let closed = Arc::new(tokio::sync::Notify::new());
    let cursor_mode = Arc::new(AtomicU32::new(0));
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
                cursor_mode: cursor_mode.clone(),
            },
        )?
        .build()
        .await?;
    let proxy = ashpd::desktop::screencast::Screencast::new().await?;
    let proxy = &proxy;
    if case == "cursor-metadata" || case == "cursor-embedded" || case == "cursor-other-desktop" {
        // A cursor track asks for metadata only where the portal offers it on
        // a measured desktop, and keeps the cursor drawn in elsewhere.
        let metadata = case == "cursor-metadata";
        let scope = PipelineBuildScope::new_lifetime();
        let gate = crate::RecordingStartGate::new();
        assert!(!gate.share_granted());
        let mode = portal_cursor_mode(proxy, true, true).await;
        let capture = scope
            .run(open_wayland_portal_with(
                proxy,
                &LinuxCaptureSource::Display,
                mode,
                None,
                &[],
                None,
                Some(&gate),
            ))
            .await?;
        assert!(gate.share_granted());
        assert!(!gate.is_armed());
        assert_eq!(capture.cursor_metadata, metadata);
        assert_eq!(
            cursor_mode.load(Ordering::SeqCst),
            if metadata { 4 } else { 2 }
        );
        drop(capture);
        // Without a cursor track the cursor stays drawn in.
        let mode = portal_cursor_mode(proxy, true, false).await;
        let capture = scope
            .run(open_wayland_portal_with(
                proxy,
                &LinuxCaptureSource::Display,
                mode,
                None,
                &[],
                None,
                None,
            ))
            .await?;
        assert!(!capture.cursor_metadata);
        assert_eq!(cursor_mode.load(Ordering::SeqCst), 2);
        drop(capture);
        scope.cancel_and_join().await.map_err(anyhow::Error::msg)?;
        return Ok(());
    }
    if case == "cancel-start" {
        let scope = PipelineBuildScope::new_lifetime();
        scope.run(async {
            tokio::select! {
                result = open_wayland_portal_with(proxy, &LinuxCaptureSource::Display, CursorMode::Hidden, None, &[], None, None) => panic!("unexpected finished start: {:?}", result.err()),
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
        assert!(REQUEST_CLOSED_FIRST.load(Ordering::SeqCst));
        return Ok(());
    }
    if matches!(case, "fd-error" | "cancel-selection") {
        let scope = PipelineBuildScope::new_lifetime();
        let result = scope
            .run(open_wayland_portal_with(
                proxy,
                &LinuxCaptureSource::Display,
                CursorMode::Hidden,
                None,
                &[],
                None,
                None,
            ))
            .await;
        let error = result
            .err()
            .expect("the portal should have refused the request");
        assert_eq!(portal_grants::cancelled(&error), case == "cancel-selection");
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
        if case == "ended-by-desktop" {
            let stop_token = CancellationToken::new();
            tokio::time::timeout(
                Duration::from_secs(3),
                stop_when_share_ends(capture.portal_session.session.clone(), stop_token.clone()),
            )
            .await
            .expect("the desktop ending the share must be noticed")?;
            assert!(stop_token.is_cancelled());
        }
        let WaylandPortalCapture {
            stream,
            fd,
            portal_session,
            ..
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
        "ended-by-desktop",
        "cancel-selection",
        "cancel-start",
        "fd-error",
        "close-error",
        "already-closed-object",
        "already-closed-method",
        "cursor-metadata",
        "cursor-embedded",
        "cursor-other-desktop",
    ] {
        let output = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture", "--test-threads=1"])
            .env(CHILD_CASE, case)
            .env(
                "XDG_CURRENT_DESKTOP",
                if case == "cursor-other-desktop" {
                    "niri"
                } else {
                    "ubuntu:GNOME"
                },
            )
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
    let cursor_mode = Arc::new(AtomicU32::new(0));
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
                cursor_mode: cursor_mode.clone(),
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
                        None,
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
        // A cursor track's grant (cursor as metadata) and a drawn-in cursor's
        // grant are kept apart: each mode only gets its own token back.
        "cursor-metadata" => {
            let metadata = portal_grants::display_key("A", CursorMode::Metadata);
            let embedded = portal_grants::display_key("A", CursorMode::Embedded);
            let open_as = |cursor| {
                open_with_cursor(
                    LinuxCaptureSource::Display,
                    cursor,
                    Some("A"),
                    layout(&["A"]),
                )
            };
            assert_eq!(open_as(CursorMode::Metadata).await?, None);
            assert_eq!(cursor_mode.load(Ordering::SeqCst), 4);
            assert_eq!(
                portal_grants::load(&grants, &metadata).as_deref(),
                Some("token-1")
            );
            assert_eq!(open_as(CursorMode::Embedded).await?, None);
            assert_eq!(cursor_mode.load(Ordering::SeqCst), 2);
            assert_eq!(sent(), vec![(None, 2), (None, 2)]);
            assert_eq!(
                portal_grants::load(&grants, &embedded).as_deref(),
                Some("token-2")
            );
            assert_eq!(open_as(CursorMode::Metadata).await?, None);
            assert_eq!(cursor_mode.load(Ordering::SeqCst), 4);
            assert_eq!(sent().last().cloned(), Some((Some("token-1".into()), 2)));
            assert_eq!(open_as(CursorMode::Embedded).await?, None);
            assert_eq!(cursor_mode.load(Ordering::SeqCst), 2);
            assert_eq!(sent().last().cloned(), Some((Some("token-2".into()), 2)));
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
        "cursor-metadata",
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

async fn cursor_restore_probe(case: &str) -> anyhow::Result<()> {
    let behavior = match case {
        "dialog" => Behavior::PendingStart,
        "refused" => Behavior::RefuseToken,
        _ => Behavior::Capture,
    };
    let closes = Arc::new(AtomicUsize::new(0));
    let selects = Arc::new(Mutex::new(Vec::new()));
    let _connection = zbus::connection::Builder::session()?
        .name("org.freedesktop.portal.Desktop")?
        .serve_at(
            "/org/freedesktop/portal/desktop",
            Portal {
                closes: closes.clone(),
                live: Arc::default(),
                peers: Arc::default(),
                behavior,
                started: Arc::default(),
                closed: Arc::default(),
                selects: selects.clone(),
                issued: Arc::default(),
                stream_at: (0, 0),
                mapping_id: None,
                cursor_mode: Arc::default(),
            },
        )?
        .build()
        .await?;
    let proxy = ashpd::desktop::screencast::Screencast::new().await?;
    let dir = tempfile::tempdir()?;
    let grants = dir.path().join("cap").join("screencast-grants.json");
    let key = portal_grants::display_key("A", CursorMode::Embedded);
    if case.starts_with("ask") {
        // The Show cursor ask: the person shares a display; it counts only
        // when its approval was kept for an output the stream matches.
        let outputs = if case == "ask-unmatched" {
            layout(&["A", "B"])
        } else {
            layout(&["A"])
        };
        let capture = open_wayland_portal_with(
            &proxy,
            &LinuxCaptureSource::Display,
            CursorMode::Embedded,
            None,
            &outputs,
            Some(&grants),
            None,
        )
        .await?;
        let kept = portal_grants::kept_with(&capture, CursorMode::Embedded, &outputs, &grants);
        assert_eq!(kept, case == "ask-kept", "{case}");
        return Ok(());
    }
    if case != "no-grant" {
        portal_grants::store(&grants, &key, Some("kept"))?;
    }
    let started = std::time::Instant::now();
    let restored = portal_grants::restore_only_with(
        &proxy,
        CursorMode::Embedded,
        "A",
        &layout(&["A"]),
        &grants,
        Duration::from_millis(400),
    )
    .await?;
    let waited = started.elapsed();
    let kept = portal_grants::load(&grants, &key);
    let sent = selects.lock().unwrap().clone();
    match case {
        "no-grant" => {
            assert!(matches!(restored, portal_grants::Restored::NoGrant));
            assert!(waited < Duration::from_millis(300), "no wait: {waited:?}");
            assert!(
                sent.is_empty(),
                "nothing may be asked without a kept approval"
            );
        }
        "restored" => {
            assert!(matches!(restored, portal_grants::Restored::Capture(_)));
            assert!(waited < Duration::from_millis(300), "no wait: {waited:?}");
            assert_eq!(sent, vec![(Some("kept".to_string()), 2)]);
            assert_eq!(kept.as_deref(), Some("token-1"));
        }
        "dialog" => {
            assert!(matches!(restored, portal_grants::Restored::Dropped));
            assert!(
                waited >= Duration::from_millis(400) + portal_grants::DIALOG_GONE,
                "waits for the dialog to go: {waited:?}"
            );
            assert!(
                waited < Duration::from_secs(2),
                "given up after the wait: {waited:?}"
            );
            assert_eq!(kept, None);
            for _ in 0..100 {
                if closes.load(Ordering::SeqCst) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                closes.load(Ordering::SeqCst) > 0,
                "the dialog's session stayed open"
            );
        }
        "refused" => {
            assert!(matches!(restored, portal_grants::Restored::Dropped));
            assert!(waited < Duration::from_millis(300), "no wait: {waited:?}");
            assert_eq!(kept, None);
        }
        _ => unreachable!("{case}"),
    }
    Ok(())
}

#[test]
fn cursor_screenshots_only_restore_kept_grants() {
    if let Ok(case) = std::env::var(CURSOR_CASE) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(8), cursor_restore_probe(&case))
                .await
                .unwrap()
                .unwrap();
        });
        return;
    }
    let module = module_path!().split_once("::").unwrap().1;
    let test = format!("{module}::cursor_screenshots_only_restore_kept_grants");
    for case in [
        "no-grant",
        "restored",
        "dialog",
        "refused",
        "ask-kept",
        "ask-unmatched",
    ] {
        let output = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture", "--test-threads=1"])
            .env(CURSOR_CASE, case)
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
