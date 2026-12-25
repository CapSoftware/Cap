//! Screen reader support on a host whose AT-SPI registry cannot start.
//!
//! The test runs two private `dbus-daemon`s: a session bus with a stand-in
//! `org.a11y.Bus` that reports a screen reader as on, and an accessibility bus
//! whose `org.a11y.atspi.Registry` activation file starts a process that never
//! takes the name, so activation fails with "timed out". AccessKit's adapter
//! must survive that, and try again the next time a screen reader turns on.
#![cfg(target_os = "linux")]

use std::{
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const START_TIMEOUT_MS: u64 = 1500;
// Only a bound for a hung run: every wait below ends on an event.
const EVENT_BOUND: Duration = Duration::from_secs(60);

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_bus(dir: &Path, name: &str, services: &Path) -> (Daemon, String) {
    let socket_dir = dir.join(format!("{name}-socket"));
    std::fs::create_dir_all(&socket_dir).unwrap();
    let config = dir.join(format!("{name}.conf"));
    std::fs::write(
        &config,
        format!(
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir={socket}</listen>
  <auth>EXTERNAL</auth>
  <servicedir>{services}</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
  <limit name="service_start_timeout">{START_TIMEOUT_MS}</limit>
</busconfig>
"#,
            socket = socket_dir.display(),
            services = services.display(),
        ),
    )
    .unwrap();
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon must be installed to run this test");
    let mut address = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Daemon(child), address.trim().to_owned())
}

/// Each start of the stand-in registry writes one line to a FIFO; this turns
/// those lines into a stream of events.
fn registry_starts(dir: &Path) -> (std::path::PathBuf, UnboundedReceiver<()>) {
    let fifo = dir.join("registry-starts");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success(), "mkfifo failed");
    let (tx, rx) = unbounded_channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        loop {
            let Ok(file) = std::fs::File::open(&path) else {
                return;
            };
            for _ in BufReader::new(file).lines() {
                if tx.send(()).is_err() {
                    return;
                }
            }
        }
    });
    (fifo, rx)
}

struct A11yStatus {
    screen_reader: bool,
}

#[zbus::interface(name = "org.a11y.Status")]
impl A11yStatus {
    #[zbus(property)]
    fn is_enabled(&self) -> bool {
        self.screen_reader
    }

    #[zbus(property)]
    fn screen_reader_enabled(&self) -> bool {
        self.screen_reader
    }
}

struct NoTree;

impl ActivationHandler for NoTree {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        None
    }
}

impl ActionHandler for NoTree {
    fn do_action(&mut self, _request: ActionRequest) {}
}

impl DeactivationHandler for NoTree {
    fn deactivate_accessibility(&mut self) {}
}

/// Waits for the next registry start, failing at once if any thread panics
/// first.
async fn next_registry_start(
    starts: &mut UnboundedReceiver<()>,
    panics: &mut UnboundedReceiver<String>,
    what: &str,
) {
    tokio::time::timeout(EVENT_BOUND, async {
        tokio::select! {
            biased;
            Some(panic) = panics.recv() => panic!("{what}: a thread panicked first: {panic}"),
            Some(()) = starts.recv() => {}
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: no registry start"));
}

#[tokio::test(flavor = "multi_thread")]
async fn adapter_survives_a_registry_that_never_starts() {
    let dir = tempfile::tempdir().unwrap();
    let services = dir.path().join("services");
    std::fs::create_dir_all(&services).unwrap();
    let (fifo, mut starts) = registry_starts(dir.path());
    let registry = dir.path().join("hung-registry");
    std::fs::write(
        &registry,
        format!(
            "#!/bin/sh\necho started > '{}'\nexec sleep 30\n",
            fifo.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&registry, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        services.join("org.a11y.atspi.Registry.service"),
        format!(
            "[D-BUS Service]\nName=org.a11y.atspi.Registry\nExec={}\n",
            registry.display()
        ),
    )
    .unwrap();
    let no_services = dir.path().join("no-services");
    std::fs::create_dir_all(&no_services).unwrap();

    let (_session_daemon, session_address) = start_bus(dir.path(), "session", &no_services);
    let (_a11y_daemon, a11y_address) = start_bus(dir.path(), "a11y", &services);

    let status = zbus::connection::Builder::address(session_address.as_str())
        .unwrap()
        .serve_at(
            "/org/a11y/bus",
            A11yStatus {
                screen_reader: true,
            },
        )
        .unwrap()
        .name("org.a11y.Bus")
        .unwrap()
        .build()
        .await
        .unwrap();

    // SAFETY: set before the adapter starts its D-Bus thread, the only reader;
    // this test binary runs no other test.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &session_address);
        std::env::set_var("AT_SPI_BUS_ADDRESS", &a11y_address);
    }

    let (panic_tx, mut panics) = unbounded_channel();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = panic_tx.send(info.to_string());
        previous(info);
    }));

    let _adapter = accesskit_unix::Adapter::new(NoTree, NoTree, NoTree);
    next_registry_start(&mut starts, &mut panics, "screen reader on at start").await;

    // While AccessKit waits out the registry, turn the screen reader off and
    // on. It only gets to these changes if its D-Bus thread outlives the
    // failed start, and the "on" makes it ask for the registry again.
    let iface = status
        .object_server()
        .interface::<_, A11yStatus>("/org/a11y/bus")
        .await
        .unwrap();
    for screen_reader in [false, true] {
        let mut status = iface.get_mut().await;
        status.screen_reader = screen_reader;
        status
            .screen_reader_enabled_changed(iface.signal_emitter())
            .await
            .unwrap();
    }

    next_registry_start(&mut starts, &mut panics, "screen reader on again").await;
    assert!(
        panics.try_recv().is_err(),
        "a thread panicked after the registry failed to start"
    );
}
