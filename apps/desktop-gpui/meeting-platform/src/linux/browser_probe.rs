use std::{
    ops::ControlFlow,
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, connection,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type},
};

use crate::BrowserProbe;

#[cfg(test)]
mod tests;

const CALL_TIMEOUT: Duration = Duration::from_millis(400);
const DEADLINE: Duration = Duration::from_millis(1500);
const NODE_BUDGET: usize = 900;
const MAX_DEPTH: usize = 12;
/// Chromium holds the microphone from an audio child of the process that
/// owns its windows on the accessibility bus.
const MAX_ANCESTORS: usize = 8;

const ROLE_FRAME: u32 = 23;
const ROLE_IMAGE: u32 = 27;
const ROLE_LABEL: u32 = 29;
const ROLE_MENU: u32 = 33;
const ROLE_MENU_BAR: u32 = 34;
const ROLE_PAGE_TAB: u32 = 37;
const ROLE_SCROLL_BAR: u32 = 48;
const ROLE_DOCUMENT_WEB: u32 = 95;
const ROLE_STATIC: u32 = 116;

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const DOCUMENT: &str = "org.a11y.atspi.Document";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
/// AT-SPI's null reference. Chromium lists it as the only child of a window
/// whose page it does not expose.
const NULL_PATH: &str = "/org/a11y/atspi/null";
/// Firefox names a page's address `DocURL`; Chromium names it `URI`.
const URL_ATTRIBUTES: [&str; 2] = ["DocURL", "URI"];

type Node = (String, OwnedObjectPath);

pub fn probe_browser(pid: u32) -> BrowserProbe {
    let lineage = lineage(pid);
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return unreadable();
    };
    runtime.block_on(within_deadline(async |probe: &mut BrowserProbe| {
        if let Some(bus) = accessibility_bus().await {
            probe_on(&bus, &lineage, probe).await;
        }
    }))
}

/// A probe that runs out of time keeps what it read, marked incomplete: a
/// meeting page found before a slow part of the tree still counts.
async fn within_deadline(read: impl AsyncFnOnce(&mut BrowserProbe)) -> BrowserProbe {
    let mut probe = unreadable();
    if tokio::time::timeout(DEADLINE, read(&mut probe))
        .await
        .is_err()
    {
        probe.complete = false;
    }
    probe
}

pub fn accessibility_bus_enabled() -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    runtime.block_on(async {
        tokio::time::timeout(DEADLINE, async {
            match session_bus().await {
                Some(session) => enabled(&session).await,
                None => false,
            }
        })
        .await
        .unwrap_or(false)
    })
}

/// Whether the desktop runs the accessibility bus and asks apps to show
/// themselves on it. The settings note and the probe both go by this.
async fn enabled(session: &Connection) -> bool {
    if !bus_running(session).await {
        return false;
    }
    let enabled: Option<OwnedValue> = call(
        session,
        "org.a11y.Bus",
        "/org/a11y/bus",
        PROPERTIES,
        "Get",
        &("org.a11y.Status", "IsEnabled"),
    )
    .await;
    enabled.is_some_and(|value| bool::try_from(value).unwrap_or(false))
}

async fn session_bus() -> Option<Connection> {
    connection::Builder::session()
        .ok()?
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await
        .ok()
}

/// Asking a bus that is not running for anything would start it.
async fn bus_running(session: &Connection) -> bool {
    call::<_, bool>(
        session,
        DBUS,
        DBUS_PATH,
        DBUS,
        "NameHasOwner",
        &("org.a11y.Bus",),
    )
    .await
    .unwrap_or(false)
}

fn unreadable() -> BrowserProbe {
    BrowserProbe {
        trusted: true,
        ..BrowserProbe::default()
    }
}

async fn accessibility_bus() -> Option<Connection> {
    let session = session_bus().await?;
    if !enabled(&session).await {
        return None;
    }
    let address: String = call(
        &session,
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Bus",
        "GetAddress",
        &(),
    )
    .await?;
    connection::Builder::address(address.as_str())
        .ok()?
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await
        .ok()
}

async fn call<B, R>(
    bus: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Option<R>
where
    B: Serialize + DynamicType,
    R: DeserializeOwned + Type,
{
    bus.call_method(Some(destination), path, Some(interface), method, body)
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()
}

/// Only parents running the same program: a terminal or session that started
/// the browser must never be read.
fn lineage(pid: u32) -> Vec<u32> {
    let program = executable(pid);
    let mut chain = vec![pid];
    let mut current = pid;
    for _ in 0..MAX_ANCESTORS {
        let Some(parent) = parent_pid(current).filter(|parent| *parent > 1) else {
            break;
        };
        if program.is_none() || executable(parent) != program {
            break;
        }
        chain.push(parent);
        current = parent;
    }
    chain
}

fn executable(pid: u32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_parent(&stat)
}

fn parse_parent(stat: &str) -> Option<u32> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

pub(crate) async fn probe_on(bus: &Connection, lineage: &[u32], probe: &mut BrowserProbe) {
    let mut walk = Walk {
        bus,
        probe,
        visited: 0,
        started: Instant::now(),
        incomplete: false,
        shown: 0,
    };
    let Some(app) = walk.find_app(lineage).await else {
        return;
    };
    let mut windows = Vec::new();
    for child in walk.children(&app).await {
        if walk.role(&child).await == Some(ROLE_FRAME) {
            windows.push(child);
        }
    }
    for window in &windows {
        let title = walk.name(window).await;
        walk.push_title(title);
        let shown = walk.shown;
        if walk.visit(window).await.is_break() {
            break;
        }
        // Chrome shows its windows without their pages or tabs unless its own
        // accessibility is on: a title alone cannot rule a meeting out.
        if walk.shown == shown {
            walk.incomplete = true;
        }
    }
    walk.probe.complete = !windows.is_empty() && !walk.incomplete;
}

struct Walk<'a> {
    bus: &'a Connection,
    probe: &'a mut BrowserProbe,
    visited: usize,
    started: Instant,
    incomplete: bool,
    shown: usize,
}

impl Walk<'_> {
    async fn ask<B, R>(&self, node: &Node, interface: &str, method: &str, body: &B) -> Option<R>
    where
        B: Serialize + DynamicType,
        R: DeserializeOwned + Type,
    {
        call(self.bus, &node.0, node.1.as_str(), interface, method, body).await
    }

    async fn find_app(&mut self, lineage: &[u32]) -> Option<Node> {
        let root: Node = (REGISTRY.to_owned(), OwnedObjectPath::try_from(ROOT).ok()?);
        let mut best: Option<(usize, Node)> = None;
        for app in self.children(&root).await {
            let Some(pid) = call::<_, u32>(
                self.bus,
                DBUS,
                DBUS_PATH,
                DBUS,
                "GetConnectionUnixProcessID",
                &(app.0.as_str(),),
            )
            .await
            else {
                continue;
            };
            if let Some(rank) = lineage.iter().position(|p| *p == pid)
                && best.as_ref().is_none_or(|(r, _)| rank < *r)
            {
                best = Some((rank, app));
            }
        }
        best.map(|(_, app)| app)
    }

    async fn role(&self, node: &Node) -> Option<u32> {
        self.ask(node, ACCESSIBLE, "GetRole", &()).await
    }

    /// A read that fails leaves the probe incomplete: the part it could not
    /// see may hold the call, so it must not count as "no meeting here".
    async fn children(&mut self, node: &Node) -> Vec<Node> {
        let children: Option<Vec<Node>> = self.ask(node, ACCESSIBLE, "GetChildren", &()).await;
        self.incomplete |= children.is_none();
        children
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, path)| path.as_str() != NULL_PATH)
            .collect()
    }

    async fn name(&self, node: &Node) -> Option<String> {
        let value: OwnedValue = self
            .ask(node, PROPERTIES, "Get", &(ACCESSIBLE, "Name"))
            .await?;
        String::try_from(value)
            .ok()
            .filter(|name| !name.trim().is_empty())
    }

    async fn url(&self, node: &Node) -> Option<String> {
        for attribute in URL_ATTRIBUTES {
            if let Some(url) = self
                .ask::<_, String>(node, DOCUMENT, "GetAttributeValue", &(attribute,))
                .await
                .filter(|url| !url.trim().is_empty())
            {
                return Some(url);
            }
        }
        None
    }

    fn push_title(&mut self, title: Option<String>) {
        if let Some(title) = title
            && !self.probe.titles.contains(&title)
        {
            self.probe.titles.push(title);
        }
    }

    async fn visit(&mut self, window: &Node) -> ControlFlow<()> {
        let mut stack = vec![(window.clone(), 0usize)];
        while let Some((node, depth)) = stack.pop() {
            self.visited += 1;
            if self.visited > NODE_BUDGET || self.started.elapsed() > DEADLINE {
                self.incomplete = true;
                return ControlFlow::Break(());
            }
            match self.role(&node).await {
                Some(ROLE_DOCUMENT_WEB) => {
                    self.shown += 1;
                    if let Some(url) = self.url(&node).await
                        && !self.probe.urls.contains(&url)
                    {
                        self.probe.urls.push(url);
                    }
                    let title = self.name(&node).await;
                    self.push_title(title);
                    continue;
                }
                Some(ROLE_PAGE_TAB) => {
                    self.shown += 1;
                    let title = self.name(&node).await;
                    self.push_title(title);
                    continue;
                }
                Some(
                    ROLE_MENU_BAR | ROLE_MENU | ROLE_SCROLL_BAR | ROLE_IMAGE | ROLE_LABEL
                    | ROLE_STATIC,
                ) => continue,
                _ => {}
            }
            if depth >= MAX_DEPTH {
                continue;
            }
            let children = self.children(&node).await;
            stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
        ControlFlow::Continue(())
    }
}
