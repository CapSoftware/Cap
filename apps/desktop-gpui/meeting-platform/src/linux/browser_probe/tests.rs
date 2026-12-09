use std::collections::HashMap;

use zbus::{
    Connection, Guid, connection, fdo, interface,
    zvariant::{ObjectPath, OwnedObjectPath},
};

use super::*;

struct Fake {
    role: u32,
    name: String,
    children: Vec<(String, OwnedObjectPath)>,
    broken: bool,
    slow: bool,
}

#[interface(name = "org.a11y.atspi.Accessible")]
impl Fake {
    async fn get_role(&self) -> u32 {
        if self.slow {
            std::future::pending::<()>().await;
        }
        self.role
    }

    fn get_children(&self) -> fdo::Result<Vec<(String, OwnedObjectPath)>> {
        if self.broken {
            return Err(fdo::Error::Failed("the app stopped answering".into()));
        }
        Ok(self.children.clone())
    }

    #[zbus(property)]
    fn name(&self) -> String {
        self.name.clone()
    }
}

struct FakeDocument(Option<(&'static str, String)>);

#[interface(name = "org.a11y.atspi.Document")]
impl FakeDocument {
    fn get_attribute_value(&self, attribute: &str) -> fdo::Result<String> {
        Ok(self
            .0
            .as_ref()
            .filter(|(name, _)| *name == attribute)
            .map(|(_, url)| url.clone())
            .unwrap_or_default())
    }
}

struct FakeBus(HashMap<String, u32>);

#[interface(name = "org.freedesktop.DBus")]
impl FakeBus {
    #[zbus(name = "GetConnectionUnixProcessID")]
    fn connection_pid(&self, name: &str) -> fdo::Result<u32> {
        self.0
            .get(name)
            .copied()
            .ok_or_else(|| fdo::Error::NameHasNoOwner(name.to_owned()))
    }
}

struct Item {
    path: &'static str,
    role: u32,
    name: &'static str,
    url: Option<(&'static str, &'static str)>,
    children: &'static [&'static str],
}

const fn item(path: &'static str, role: u32, name: &'static str) -> Item {
    Item {
        path,
        role,
        name,
        url: None,
        children: &[],
    }
}

const ROLE_APPLICATION: u32 = 75;
const ROLE_PAGE_TAB_LIST: u32 = 38;
const ROLE_PANEL: u32 = 39;
const ROLE_NOTIFICATION: u32 = 98;
const ROLE_TOOL_BAR: u32 = 63;

const BROWSER: &str = ":1.9";
const TERMINAL: &str = ":1.7";

fn firefox_like(url_attribute: &'static str) -> Vec<(&'static str, Item)> {
    vec![
        (
            REGISTRY,
            Item {
                children: &["/t/app", "/b/app"],
                ..item(ROOT, ROLE_APPLICATION, "main")
            },
        ),
        (
            TERMINAL,
            Item {
                children: &["/t/window"],
                ..item("/t/app", ROLE_APPLICATION, "Terminal")
            },
        ),
        (TERMINAL, item("/t/window", ROLE_FRAME, "ssh secret-host")),
        (
            BROWSER,
            Item {
                children: &["/b/window", "/b/indicator"],
                ..item("/b/app", ROLE_APPLICATION, "Firefox")
            },
        ),
        (
            BROWSER,
            Item {
                children: &["/b/menubar", "/b/tabbar", "/b/content"],
                ..item(
                    "/b/window",
                    ROLE_FRAME,
                    "Meet - Weekly sync \u{2014} Mozilla Firefox",
                )
            },
        ),
        (
            BROWSER,
            item(
                "/b/indicator",
                ROLE_NOTIFICATION,
                "Firefox \u{2014} Sharing Indicator",
            ),
        ),
        (
            BROWSER,
            Item {
                children: &["/b/menu_file"],
                ..item("/b/menubar", ROLE_MENU_BAR, "Application")
            },
        ),
        (BROWSER, item("/b/menu_file", ROLE_MENU, "File")),
        (
            BROWSER,
            Item {
                children: &["/b/tabs"],
                ..item("/b/tabbar", ROLE_TOOL_BAR, "Browser tabs")
            },
        ),
        (
            BROWSER,
            Item {
                children: &["/b/tab1", "/b/tab2"],
                ..item("/b/tabs", ROLE_PAGE_TAB_LIST, "")
            },
        ),
        (
            BROWSER,
            item("/b/tab1", ROLE_PAGE_TAB, "Meet - Weekly sync"),
        ),
        (BROWSER, item("/b/tab2", ROLE_PAGE_TAB, "Inbox")),
        (
            BROWSER,
            Item {
                children: &["/b/page"],
                ..item("/b/content", ROLE_PANEL, "")
            },
        ),
        (
            BROWSER,
            Item {
                url: Some((url_attribute, "https://meet.google.com/abc-defg-hij")),
                children: &["/b/page_text"],
                ..item("/b/page", ROLE_DOCUMENT_WEB, "Meet - Weekly sync")
            },
        ),
        (BROWSER, item("/b/page_text", ROLE_STATIC, "what was said")),
    ]
}

async fn serve(items: Vec<(&'static str, Item)>, pids: &[(&str, u32)]) -> (Connection, Connection) {
    let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
    let mut server = connection::Builder::unix_stream(theirs)
        .server(Guid::generate())
        .unwrap()
        .p2p()
        .serve_at(
            DBUS_PATH,
            FakeBus(pids.iter().map(|(n, p)| (n.to_string(), *p)).collect()),
        )
        .unwrap();
    let owners: HashMap<&str, &str> = items.iter().map(|(owner, i)| (i.path, *owner)).collect();
    for (owner, item) in items {
        let children = item
            .children
            .iter()
            .map(|child| {
                (
                    owners.get(child).copied().unwrap_or(owner).to_owned(),
                    OwnedObjectPath::from(ObjectPath::try_from(*child).unwrap()),
                )
            })
            .collect();
        let url = item.url.map(|(name, url)| (name, url.to_owned()));
        server = server
            .serve_at(
                item.path,
                Fake {
                    role: item.role,
                    name: item.name.to_owned(),
                    children,
                    broken: item.path.contains("broken"),
                    slow: item.path.contains("slow"),
                },
            )
            .unwrap();
        if item.role == ROLE_DOCUMENT_WEB {
            server = server.serve_at(item.path, FakeDocument(url)).unwrap();
        }
    }
    let client = connection::Builder::unix_stream(ours).p2p().build();
    let (server, client) = tokio::join!(server.build(), client);
    (server.unwrap(), client.unwrap())
}

async fn read(bus: &Connection, lineage: &[u32]) -> BrowserProbe {
    let mut probe = unreadable();
    probe_on(bus, lineage, &mut probe).await;
    probe
}

fn run<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn reads_what_macos_reads_from_the_browser_on_the_microphone() {
    run(async {
        let (_server, bus) =
            serve(firefox_like("DocURL"), &[(BROWSER, 200), (TERMINAL, 100)]).await;
        let probe = read(&bus, &[200]).await;
        assert_eq!(probe.urls, vec!["https://meet.google.com/abc-defg-hij"]);
        assert_eq!(
            probe.titles,
            vec![
                "Meet - Weekly sync \u{2014} Mozilla Firefox",
                "Meet - Weekly sync",
                "Inbox",
            ]
        );
        assert!(probe.complete && probe.trusted);
    });
}

#[test]
fn reads_a_chromium_page_address() {
    run(async {
        let (_server, bus) = serve(firefox_like("URI"), &[(BROWSER, 200)]).await;
        let probe = read(&bus, &[200]).await;
        assert_eq!(probe.urls, vec!["https://meet.google.com/abc-defg-hij"]);
    });
}

#[test]
fn finds_the_browser_from_its_audio_process() {
    run(async {
        let (_server, bus) =
            serve(firefox_like("DocURL"), &[(BROWSER, 200), (TERMINAL, 100)]).await;
        let probe = read(&bus, &[321, 200]).await;
        assert_eq!(probe.urls.len(), 1);
        assert!(probe.complete);
    });
}

#[test]
fn reads_nothing_of_an_app_not_on_the_microphone() {
    run(async {
        let (_server, bus) =
            serve(firefox_like("DocURL"), &[(BROWSER, 200), (TERMINAL, 100)]).await;
        let probe = read(&bus, &[999]).await;
        assert_eq!(probe, unreadable());
        assert!(!probe.complete);
    });
}

#[test]
fn a_window_without_its_pages_is_not_read_in_full() {
    run(async {
        let items = vec![
            (
                REGISTRY,
                Item {
                    children: &["/b/app"],
                    ..item(ROOT, ROLE_APPLICATION, "main")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/window"],
                    ..item("/b/app", ROLE_APPLICATION, "Google Chrome")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/org/a11y/atspi/null"],
                    ..item("/b/window", ROLE_FRAME, "Zoom Meeting - Google Chrome")
                },
            ),
        ];
        let (_server, bus) = serve(items, &[(BROWSER, 200)]).await;
        let probe = read(&bus, &[200]).await;
        assert!(probe.urls.is_empty());
        assert_eq!(probe.titles, vec!["Zoom Meeting - Google Chrome"]);
        assert!(!probe.complete);
    });
}

#[test]
fn a_parent_process_id_survives_odd_process_names() {
    assert_eq!(parse_parent("4242 (Web Content) S 4100 4100 0"), Some(4100));
    assert_eq!(parse_parent("7 (a) b (c)) R 3 7 7"), Some(3));
    assert_eq!(parse_parent("garbage"), None);
}

#[test]
fn the_lineage_stops_at_another_program() {
    let own = std::process::id();
    let chain = lineage(own);
    assert_eq!(chain[0], own);
    let program = executable(own);
    assert!(chain.iter().all(|pid| executable(*pid) == program));
}

fn one_window(window: Item, extra: Vec<Item>) -> Vec<(&'static str, Item)> {
    let mut items = vec![
        (
            REGISTRY,
            Item {
                children: &["/b/app"],
                ..item(ROOT, ROLE_APPLICATION, "main")
            },
        ),
        (
            BROWSER,
            Item {
                children: &["/b/window"],
                ..item("/b/app", ROLE_APPLICATION, "Firefox")
            },
        ),
        (BROWSER, window),
    ];
    items.extend(extra.into_iter().map(|i| (BROWSER, i)));
    items
}

#[test]
fn a_failed_read_leaves_the_probe_incomplete() {
    run(async {
        let items = one_window(
            Item {
                children: &["/b/broken_panel"],
                ..item("/b/window", ROLE_FRAME, "Inbox \u{2014} Mozilla Firefox")
            },
            vec![item("/b/broken_panel", ROLE_PANEL, "")],
        );
        let (_server, bus) = serve(items, &[(BROWSER, 200)]).await;
        let probe = read(&bus, &[200]).await;
        assert_eq!(probe.titles, vec!["Inbox \u{2014} Mozilla Firefox"]);
        assert!(!probe.complete);
    });
}

#[test]
fn the_whole_probe_keeps_its_deadline() {
    run(async {
        let items = vec![
            (
                REGISTRY,
                Item {
                    children: &["/b/app"],
                    ..item(ROOT, ROLE_APPLICATION, "main")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/slow_window"],
                    ..item("/b/app", ROLE_APPLICATION, "Firefox")
                },
            ),
            (BROWSER, item("/b/slow_window", ROLE_FRAME, "Meet - Sync")),
        ];
        let (_server, bus) = serve(items, &[(BROWSER, 200)]).await;
        let started = Instant::now();
        let probe =
            within_deadline(async |probe: &mut BrowserProbe| probe_on(&bus, &[200], probe).await)
                .await;
        assert!(started.elapsed() < DEADLINE + Duration::from_millis(500));
        assert_eq!(probe, unreadable());
    });
}

#[test]
fn a_meeting_found_before_the_deadline_still_counts() {
    run(async {
        let items = vec![
            (
                REGISTRY,
                Item {
                    children: &["/b/app"],
                    ..item(ROOT, ROLE_APPLICATION, "main")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/window"],
                    ..item("/b/app", ROLE_APPLICATION, "Firefox")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/slow_panel"],
                    ..item(
                        "/b/window",
                        ROLE_FRAME,
                        "Meet - Sync \u{2014} Mozilla Firefox",
                    )
                },
            ),
            (BROWSER, item("/b/slow_panel", ROLE_PANEL, "")),
        ];
        let (_server, bus) = serve(items, &[(BROWSER, 200)]).await;
        let probe =
            within_deadline(async |probe: &mut BrowserProbe| probe_on(&bus, &[200], probe).await)
                .await;
        assert_eq!(probe.titles, vec!["Meet - Sync \u{2014} Mozilla Firefox"]);
        assert!(!probe.complete);
    });
}

#[test]
fn a_window_showing_its_tabs_is_read_while_its_page_loads() {
    run(async {
        let items = vec![
            (
                REGISTRY,
                Item {
                    children: &["/b/app"],
                    ..item(ROOT, ROLE_APPLICATION, "main")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/window"],
                    ..item("/b/app", ROLE_APPLICATION, "Firefox")
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/tabs"],
                    ..item(
                        "/b/window",
                        ROLE_FRAME,
                        "Voice notes \u{2014} Mozilla Firefox",
                    )
                },
            ),
            (
                BROWSER,
                Item {
                    children: &["/b/tab"],
                    ..item("/b/tabs", ROLE_PAGE_TAB_LIST, "")
                },
            ),
            (BROWSER, item("/b/tab", ROLE_PAGE_TAB, "Voice notes")),
        ];
        let (_server, bus) = serve(items, &[(BROWSER, 200)]).await;
        let probe = read(&bus, &[200]).await;
        assert_eq!(
            probe.titles,
            vec!["Voice notes \u{2014} Mozilla Firefox", "Voice notes"]
        );
        assert!(probe.complete);
    });
}

#[test]
fn the_settings_check_needs_no_runtime_of_its_own() {
    let _ = accessibility_bus_enabled();
}
