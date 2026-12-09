use std::collections::HashMap;

use chrono::{TimeZone, Utc};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};

use super::*;

const BERLIN_DAILY: &str = "BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261208T120000Z\r\n\
DTSTART;TZID=Europe/Berlin:20261209T100000\r\nDTEND;TZID=Europe/Berlin:20261209T103000\r\n\
SUMMARY:Team standup\r\nLOCATION:https://meet.google.com/abc-defg-hij\r\n\
RRULE;X-EVOLUTION-ENDDATE=20261211T090000Z:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\n";

const BERLIN_ZONE: &str = "BEGIN:VTIMEZONE\r\nTZID:/freeassociation.sourceforge.net/Europe/Berlin\r\n\
X-LIC-LOCATION:Europe/Berlin\r\nBEGIN:STANDARD\r\nTZNAME:CET\r\nTZOFFSETFROM:+0200\r\n\
TZOFFSETTO:+0100\r\nDTSTART:19701025T030000\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\r\n\
END:STANDARD\r\nBEGIN:DAYLIGHT\r\nTZNAME:CEST\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
DTSTART:19700329T020000\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\n\
END:VTIMEZONE\r\n";

fn source(uid: &str) -> Source {
    Source {
        uid: uid.into(),
        title: "Personal".into(),
        subscribed: false,
    }
}

fn ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
        .unwrap()
        .timestamp_millis()
}

fn window() -> std::ops::Range<DateTime<Utc>> {
    Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap()
        ..Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0).unwrap()
}

#[test]
fn the_newest_server_version_wins() {
    let names = [
        "org.gnome.evolution.dataserver.Calendar7",
        "org.gnome.evolution.dataserver.Calendar8",
        "org.gnome.evolution.dataserver.CalendarView",
        "org.gnome.evolution.dataserver.Calendar",
    ];
    assert_eq!(
        newest_name(names, CALENDARS_PREFIX).as_deref(),
        Some("org.gnome.evolution.dataserver.Calendar8")
    );
    assert_eq!(newest_name(["org.example"], CALENDARS_PREFIX), None);
}

#[test]
fn a_server_counts_only_when_its_registry_already_runs() {
    let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let registry = names(&["org.gnome.evolution.dataserver.Sources5"]);
    let factory = names(&["org.gnome.evolution.dataserver.Calendar8"]);
    let both = names(&[
        "org.gnome.evolution.dataserver.Sources5",
        "org.gnome.evolution.dataserver.Calendar8",
    ]);
    let running = pick_eds(&both, &[], |_| false).unwrap();
    assert_eq!(
        running.calendars,
        "org.gnome.evolution.dataserver.Calendar8"
    );
    // A running registry with a factory the bus can start.
    assert!(pick_eds(&registry, &factory, |_| true).is_some());
    // ...but not when the factory's program is missing.
    assert_eq!(pick_eds(&registry, &factory, |_| false), None);
    // Installed but not running: Cap never starts the server itself.
    assert_eq!(pick_eds(&[], &both, |_| true), None);
    assert_eq!(pick_eds(&[], &[], |_| true), None);
}

#[test]
fn a_service_file_names_its_program() {
    let text = "[D-BUS Service]\nName=org.gnome.evolution.dataserver.Calendar8\n\
Exec=/usr/libexec/evolution-calendar-factory --keep-running\nSystemdService=x.service\n";
    assert_eq!(
        service_exec(text),
        Some("/usr/libexec/evolution-calendar-factory")
    );

    let dir = std::env::temp_dir().join(format!("cap-eds-services-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("org.example.Missing.service"),
        "[D-BUS Service]\nExec=/nonexistent/cap-test-server\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("org.example.Present.service"),
        "[D-BUS Service]\nExec=/bin/sh\n",
    )
    .unwrap();
    let dirs = [dir.clone()];
    assert!(!service_installed_in(&dirs, "org.example.Missing"));
    assert!(service_installed_in(&dirs, "org.example.Present"));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn only_enabled_calendars_are_read() {
    let raw = vec![
        (
            "personal".to_string(),
            "[Data Source]\nDisplayName=Personal\nDisplayName[de]=Persönlich\nEnabled=true\nParent=local-stub\n\n[Calendar]\nBackendName=local\n".to_string(),
        ),
        (
            "contacts".to_string(),
            "[Data Source]\nDisplayName=Address\\sbook\n[Address Book]\nBackendName=local\n".to_string(),
        ),
        (
            "off".to_string(),
            "[Data Source]\nDisplayName=Off\nEnabled=false\n[Calendar]\nBackendName=local\n".to_string(),
        ),
        (
            "account".to_string(),
            "[Data Source]\nDisplayName=Work account\nEnabled=false\n[Collection]\nBackendName=google\n".to_string(),
        ),
        (
            "work".to_string(),
            "[Data Source]\nDisplayName=Work\nParent=account\n[Calendar]\nBackendName=google\n".to_string(),
        ),
        (
            "holidays".to_string(),
            "# subscribed\n[Data Source]\nDisplayName=Public\\sholidays\n[Calendar]\nBackendName=webcal\n".to_string(),
        ),
    ];
    assert_eq!(
        calendar_sources(&raw),
        vec![
            Source {
                uid: "personal".into(),
                title: "Personal".into(),
                subscribed: false
            },
            Source {
                uid: "holidays".into(),
                title: "Public holidays".into(),
                subscribed: true
            },
        ]
    );
}

#[test]
fn the_query_asks_for_the_window_in_utc() {
    assert_eq!(
        time_range_query(ms(2026, 12, 7, 21, 0), ms(2026, 12, 22, 21, 0)),
        "(occur-in-time-range? (make-time \"20261207T210000Z\") (make-time \"20261222T210000Z\"))"
    );
}

#[test]
fn zones_are_collected_from_parameters() {
    let objects = vec![
        BERLIN_DAILY.to_string(),
        "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE-TIME;TZID=\"America/New_York\":20261210T090000\r\nEND:VEVENT\r\n".to_string(),
    ];
    let zones: Vec<String> = referenced_zones(&objects).into_iter().collect();
    assert_eq!(zones, vec!["America/New_York", "Europe/Berlin"]);
}

#[test]
fn a_daily_series_becomes_one_event_per_day_like_the_mac_store() {
    let events = source_events(
        &source("personal"),
        &[],
        &[BERLIN_DAILY.to_string()],
        &[],
        window(),
        Tz::UTC,
    );
    assert_eq!(events.len(), 3);
    for (day, event) in events.iter().enumerate() {
        assert_eq!(event.id, "personal:standup");
        assert!(event.recurring);
        assert_eq!(event.calendar_id, "personal");
        assert_eq!(event.calendar_title, "Personal");
        assert_eq!(event.title, "Team standup");
        assert_eq!(event.start_unix_ms, ms(2026, 12, 9 + day as u32, 9, 0));
        assert_eq!(event.end_unix_ms, ms(2026, 12, 9 + day as u32, 9, 30));
        assert!(!event.all_day && !event.cancelled);
        assert_eq!(
            event.location.as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
    }
}

#[test]
fn the_server_zone_definition_is_used_for_its_own_tzid() {
    let event = BERLIN_DAILY.replace(
        "TZID=Europe/Berlin",
        "TZID=/freeassociation.sourceforge.net/Europe/Berlin",
    );
    let events = source_events(
        &source("personal"),
        &[BERLIN_ZONE.to_string()],
        &[event],
        &[],
        window(),
        Tz::UTC,
    );
    assert_eq!(
        events.first().map(|e| e.start_unix_ms),
        Some(ms(2026, 12, 9, 9, 0))
    );
}

#[test]
fn an_all_day_event_starts_at_local_midnight() {
    let object = "BEGIN:VEVENT\r\nUID:offsite\r\nDTSTAMP:20261208T120000Z\r\nDTSTART;VALUE=DATE:20261210\r\n\
DTEND;VALUE=DATE:20261212\r\nSUMMARY:Offsite\r\nEND:VEVENT\r\n";
    let zone: Tz = "America/Los_Angeles".parse().unwrap();
    let events = source_events(
        &source("personal"),
        &[],
        &[object.to_string()],
        &[],
        window(),
        zone,
    );
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert!(event.all_day && !event.recurring);
    assert_eq!(event.id, "personal:offsite");
    assert_eq!(event.start_unix_ms, ms(2026, 12, 10, 8, 0));
    assert_eq!(event.end_unix_ms, ms(2026, 12, 12, 8, 0));
}

#[test]
fn people_cancellation_and_floating_times_carry_over() {
    let object = "BEGIN:VEVENT\r\nUID:review\r\nDTSTAMP:20261208T120000Z\r\nDTSTART:20261210T150000\r\n\
DTEND:20261210T160000\r\nSUMMARY:Design review\r\nSTATUS:CANCELLED\r\nURL:https://example.com/review\r\n\
DESCRIPTION:Notes for the review\r\nORGANIZER;CN=Ada:mailto:ada@example.com\r\n\
ATTENDEE;CN=Me;PARTSTAT=DECLINED:mailto:me@example.com\r\n\
ATTENDEE;CN=Bo;PARTSTAT=NEEDS-ACTION:mailto:bo@example.com\r\nEND:VEVENT\r\n";
    let zone: Tz = "Europe/Paris".parse().unwrap();
    let events = source_events(
        &source("work"),
        &[],
        &[object.to_string()],
        &["me@example.com".to_string()],
        window(),
        zone,
    );
    assert_eq!(events.len(), 1);
    let event = &events[0];
    // Floating times are read in the computer's zone, as macOS does.
    assert_eq!(event.start_unix_ms, ms(2026, 12, 10, 14, 0));
    assert!(event.cancelled);
    assert_eq!(event.url.as_deref(), Some("https://example.com/review"));
    assert_eq!(event.notes.as_deref(), Some("Notes for the review"));
    let organizer = event.organizer.as_ref().unwrap();
    assert_eq!(organizer.email.as_deref(), Some("ada@example.com"));
    let me = event
        .attendees
        .iter()
        .find(|a| a.email.as_deref() == Some("me@example.com"))
        .unwrap();
    assert!(me.is_self);
    assert_eq!(me.status, AttendeeStatus::Declined);
    let bo = event
        .attendees
        .iter()
        .find(|a| a.email.as_deref() == Some("bo@example.com"))
        .unwrap();
    assert!(!bo.is_self);
    assert_eq!(bo.status, AttendeeStatus::Pending);
}

#[test]
fn events_outside_the_window_are_left_out() {
    let object = "BEGIN:VEVENT\r\nUID:old\r\nDTSTAMP:20261208T120000Z\r\nDTSTART:20261101T100000Z\r\n\
DTEND:20261101T110000Z\r\nSUMMARY:Old\r\nEND:VEVENT\r\n";
    assert!(
        source_events(
            &source("personal"),
            &[],
            &[object.to_string()],
            &[],
            window(),
            Tz::UTC
        )
        .is_empty()
    );
}

// ----- a calendar server on a private connection -----

/// Answers the calls Cap makes the way Evolution Data Server 3.52 does, from
/// one calendar holding `objects`. Counts opens and closes.
struct FakeEds {
    opens: std::sync::atomic::AtomicUsize,
    closes: std::sync::atomic::AtomicUsize,
    queries: Mutex<Vec<String>>,
    list_fails: AtomicBool,
    broken_second: AtomicBool,
    recover_work: AtomicBool,
    work_clients: Mutex<Vec<String>>,
    healthy_clients: Mutex<Vec<String>>,
    registry_reads: std::sync::atomic::AtomicUsize,
}

const WORK_PATH: &str = "/org/gnome/evolution/dataserver/Subprocess/4242/3";
const SUBPROCESS_PATH: &str = "/org/gnome/evolution/dataserver/Subprocess/4242/2";

fn serve(server: Connection, incoming: MessageIterator, fake: Arc<FakeEds>, objects: Vec<String>) {
    let personal =
        "[Data Source]\nDisplayName=Personal\nEnabled=true\n[Calendar]\nBackendName=local\n";
    let broken = "[Data Source]\nDisplayName=Work\nEnabled=true\n[Calendar]\nBackendName=ews\n";
    for message in incoming {
        let Ok(message) = message else { return };
        let header = message.header();
        if header.message_type() != zbus::message::Type::MethodCall {
            continue;
        }
        let member = header.member().map(|m| m.to_string()).unwrap_or_default();
        let path = header.path().map(|p| p.to_string()).unwrap_or_default();
        let result = match member.as_str() {
            "GetManagedObjects" => {
                fake.registry_reads.fetch_add(1, Ordering::SeqCst);
                let mut props: HashMap<&str, Value> = HashMap::new();
                props.insert("UID", Value::from("system-calendar"));
                props.insert("Data", Value::from(personal));
                let mut ifaces: HashMap<&str, HashMap<&str, Value>> = HashMap::new();
                ifaces.insert(SOURCE_IFACE, props);
                let mut objects: HashMap<OwnedObjectPath, HashMap<&str, HashMap<&str, Value>>> =
                    HashMap::new();
                objects.insert(
                    ObjectPath::try_from("/org/gnome/evolution/dataserver/SourceManager/Source_1")
                        .unwrap()
                        .into(),
                    ifaces,
                );
                if fake.broken_second.load(Ordering::SeqCst) {
                    let mut props: HashMap<&str, Value> = HashMap::new();
                    props.insert("UID", Value::from("work"));
                    props.insert("Data", Value::from(broken));
                    let mut ifaces: HashMap<&str, HashMap<&str, Value>> = HashMap::new();
                    ifaces.insert(SOURCE_IFACE, props);
                    objects.insert(
                        ObjectPath::try_from(
                            "/org/gnome/evolution/dataserver/SourceManager/Source_2",
                        )
                        .unwrap()
                        .into(),
                        ifaces,
                    );
                }
                server.reply(&header, &(objects,))
            }
            "OpenCalendar" => {
                let uid: String = message.body().deserialize().unwrap_or_default();
                let client = header.sender().unwrap().to_string();
                if uid == "work" && fake.recover_work.load(Ordering::SeqCst) {
                    let mut clients = fake.work_clients.lock().unwrap();
                    clients.push(client);
                    if clients.len() == 1 {
                        continue;
                    }
                } else if uid == "work" {
                    let sent = server.reply_error(
                        &header,
                        zbus::names::ErrorName::try_from(
                            "org.gnome.evolution.dataserver.Error.BackendFactoryNotFound",
                        )
                        .unwrap(),
                        &("No backend factory for ews",),
                    );
                    if sent.is_err() {
                        return;
                    }
                    continue;
                } else {
                    assert_eq!(uid, "system-calendar");
                    fake.healthy_clients.lock().unwrap().push(client);
                }
                let path = if uid == "work" {
                    WORK_PATH
                } else {
                    SUBPROCESS_PATH
                };
                server.reply(&header, &(path, "org.gnome.evolution.dataserver.Calendar8"))
            }
            "Open" => {
                assert!(path == SUBPROCESS_PATH || path == WORK_PATH);
                fake.opens.fetch_add(1, Ordering::SeqCst);
                server.reply(&header, &(Vec::<String>::new(),))
            }
            "GetObjectList" if fake.list_fails.load(Ordering::SeqCst) => server.reply_error(
                &header,
                zbus::names::ErrorName::try_from("org.gnome.evolution.dataserver.Calendar.Busy")
                    .unwrap(),
                &("Backend is busy",),
            ),
            "GetObjectList" => {
                let query: String = message.body().deserialize().unwrap_or_default();
                fake.queries.lock().unwrap().push(query);
                server.reply(&header, &(objects.clone(),))
            }
            "GetTimezone" => server.reply_error(
                &header,
                zbus::names::ErrorName::try_from(
                    "org.gnome.evolution.dataserver.Calendar.ObjectNotFound",
                )
                .unwrap(),
                &("Timezone not found",),
            ),
            "Get" => server.reply(&header, &(Value::from("me@example.com"),)),
            "Close" => {
                fake.closes.fetch_add(1, Ordering::SeqCst);
                server.reply(&header, &())
            }
            other => panic!("unexpected call {other}"),
        };
        if result.is_err() {
            return;
        }
    }
}

/// A bus of its own: no service files, so nothing on it can be started,
/// and nothing of the computer's is on it.
struct PrivateBus {
    daemon: std::process::Child,
    address: String,
    dir: PathBuf,
}

impl PrivateBus {
    fn start() -> Option<Self> {
        let dir = std::env::temp_dir().join(format!(
            "cap-eds-bus-{}-{}",
            std::process::id(),
            BUS_SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).ok()?;
        let config = dir.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}/socket</listen>\
<policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
<allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                dir.display()
            ),
        )
        .ok()?;
        let mut daemon = match std::process::Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(daemon) => daemon,
            Err(error) => {
                eprintln!("skipped: no dbus-daemon ({error})");
                return None;
            }
        };
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(daemon.stdout.take()?),
            &mut line,
        )
        .ok()?;
        Some(Self {
            daemon,
            address: line.trim().to_string(),
            dir,
        })
    }

    fn connect(&self) -> Connection {
        zbus::blocking::connection::Builder::address(self.address.as_str())
            .unwrap()
            .method_timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static BUS_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn fake_eds(bus: &PrivateBus, objects: Vec<String>) -> (Connection, Arc<FakeEds>) {
    let server = bus.connect();
    // Listening before the names are taken: a call that arrives before the
    // serving thread runs is otherwise lost and times out.
    let incoming = MessageIterator::from(&server);
    server
        .request_name("org.gnome.evolution.dataserver.Sources5")
        .unwrap();
    server
        .request_name("org.gnome.evolution.dataserver.Calendar8")
        .unwrap();
    let fake = Arc::new(FakeEds {
        opens: Default::default(),
        closes: Default::default(),
        queries: Default::default(),
        list_fails: AtomicBool::new(false),
        broken_second: AtomicBool::new(false),
        recover_work: AtomicBool::new(false),
        work_clients: Default::default(),
        healthy_clients: Default::default(),
        registry_reads: Default::default(),
    });
    let (serving, fake_for_server) = (server.clone(), fake.clone());
    std::thread::spawn(move || serve(serving, incoming, fake_for_server, objects));
    (server, fake)
}

#[test]
fn the_store_is_read_through_the_calendar_server() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (_server, fake) = fake_eds(&bus, vec![BERLIN_DAILY.to_string()]);
    let client = bus.connect();
    let start = ms(2026, 12, 7, 0, 0);
    let end = ms(2026, 12, 22, 0, 0);
    let (calendars, events) = read_store(&client, start, end, &LastReads::default()).unwrap();
    assert_eq!(
        calendars,
        vec![SystemCalendar {
            id: "system-calendar".into(),
            title: "Personal".into(),
            subscribed: false,
        }]
    );
    assert_eq!(events.len(), 3);
    assert!(
        events
            .iter()
            .all(|e| e.id == "system-calendar:standup" && e.recurring)
    );
    assert_eq!(
        fake.queries.lock().unwrap().as_slice(),
        [time_range_query(start, end)]
    );
    // Every calendar opened for a read is closed again.
    assert_eq!(fake.opens.load(Ordering::SeqCst), 1);
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn a_new_revision_is_a_change() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (server, _fake) = fake_eds(&bus, Vec::new());
    let client = bus.connect();
    let (tx, rx) = flume::unbounded();
    let watcher = StoreWatcher::spawn_on(client, tx).expect("watcher");
    let emit = |changed: HashMap<&str, Value>| {
        server
            .emit_signal(
                None::<&str>,
                SUBPROCESS_PATH,
                PROPERTIES_IFACE,
                "PropertiesChanged",
                &(CALENDAR_IFACE, changed, Vec::<String>::new()),
            )
            .unwrap();
    };
    // The calendar going offline is not a change to its events.
    emit(HashMap::from([("Online", Value::from(false))]));
    emit(HashMap::from([(
        "Revision",
        Value::from("2026-12-08T21:23:54Z(2)"),
    )]));
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(()));
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(300))
            .is_err()
    );
    drop(watcher);
}

#[test]
fn no_server_means_no_calendars() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let client = bus.connect();
    assert_eq!(find(&client), None);
    assert_eq!(
        read_store(&client, 0, 1, &LastReads::default()).err(),
        Some(CalendarAccess::Unsupported)
    );
    let (tx, _rx) = flume::unbounded();
    assert!(StoreWatcher::spawn_on(client, tx).is_none());
}

#[test]
fn a_calendar_document_wraps_bare_and_wrapped_objects() {
    let doc = calendar_document(
        &[BERLIN_ZONE.to_string()],
        &[
            BERLIN_DAILY.to_string(),
            format!(
                "BEGIN:VCALENDAR\r\n{}END:VCALENDAR\r\n",
                BERLIN_DAILY.replace("standup", "other")
            ),
        ],
    );
    assert_eq!(doc.matches("BEGIN:VCALENDAR").count(), 1);
    assert_eq!(doc.matches("END:VCALENDAR").count(), 1);
    assert_eq!(doc.matches("BEGIN:VEVENT").count(), 2);
    assert_eq!(doc.matches("BEGIN:VTIMEZONE").count(), 1);
}

#[test]
fn a_join_link_found_only_in_a_conference_property_is_kept() {
    let object = "BEGIN:VEVENT\r\nUID:sync\r\nDTSTAMP:20261208T120000Z\r\nDTSTART:20261210T150000Z\r\n\
DTEND:20261210T160000Z\r\nSUMMARY:Weekly sync\r\n\
CONFERENCE;VALUE=URI;FEATURE=VIDEO:https://zoom.us/j/1234567890\r\nEND:VEVENT\r\n";
    let events = source_events(
        &source("work"),
        &[],
        &[object.to_string()],
        &[],
        window(),
        Tz::UTC,
    );
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].url.as_deref(),
        Some("https://zoom.us/j/1234567890")
    );
}

#[test]
fn a_calendar_that_cannot_be_read_keeps_its_last_events() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (_server, fake) = fake_eds(&bus, vec![BERLIN_DAILY.to_string()]);
    let client = bus.connect();
    let last = LastReads::default();
    let (start, end) = (ms(2026, 12, 7, 0, 0), ms(2026, 12, 22, 0, 0));

    // Nothing read yet: the whole read fails, so the app keeps what it saved.
    fake.list_fails.store(true, Ordering::SeqCst);
    assert_eq!(
        read_store(&client, start, end, &last).err(),
        Some(CalendarAccess::Unsupported)
    );

    fake.list_fails.store(false, Ordering::SeqCst);
    let (_, good) = read_store(&client, start, end, &last).unwrap();
    assert_eq!(good.len(), 3);

    fake.list_fails.store(true, Ordering::SeqCst);
    let (_, kept) = read_store(&client, start, end, &last).unwrap();
    assert_eq!(kept, good);
}

#[test]
fn a_restarted_server_gets_its_calendars_opened_again() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (server, fake) = fake_eds(&bus, Vec::new());
    let client = bus.connect();
    let (tx, rx) = flume::unbounded();
    let watcher = StoreWatcher::spawn_on(client, tx).expect("watcher");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fake.opens.load(Ordering::SeqCst) < 1 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fake.opens.load(Ordering::SeqCst), 1);

    server
        .release_name("org.gnome.evolution.dataserver.Calendar8")
        .unwrap();
    server
        .request_name("org.gnome.evolution.dataserver.Calendar8")
        .unwrap();
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(()));
    assert_eq!(fake.opens.load(Ordering::SeqCst), 2);
    drop(watcher);
}

#[test]
fn a_calendar_that_never_opens_leaves_the_others_working() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (_server, fake) = fake_eds(&bus, vec![BERLIN_DAILY.to_string()]);
    fake.broken_second.store(true, Ordering::SeqCst);
    let client = bus.connect();
    let (calendars, events) = read_store(
        &client,
        ms(2026, 12, 7, 0, 0),
        ms(2026, 12, 22, 0, 0),
        &LastReads::default(),
    )
    .unwrap();
    assert_eq!(calendars.len(), 2);
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|e| e.calendar_id == "system-calendar"));
}

#[test]
fn a_folded_tzid_is_still_found() {
    let object =
        "BEGIN:VEVENT\r\nDTSTART;TZID=America/New_Y\r\n ork:20261210T090000\r\nEND:VEVENT\r\n";
    let zones: Vec<String> = referenced_zones(&[object.to_string()])
        .into_iter()
        .collect();
    assert_eq!(zones, vec!["America/New_York"]);
}

#[test]
fn a_timed_out_watch_open_recovers_without_reopening_healthy_calendars() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let (server, fake) = fake_eds(&bus, Vec::new());
    fake.broken_second.store(true, Ordering::SeqCst);
    fake.recover_work.store(true, Ordering::SeqCst);
    let client = bus.connect();
    let watcher_name = client.unique_name().unwrap().to_string();
    let (tx, rx) = flume::unbounded();
    let watcher = StoreWatcher::spawn_on(client, tx).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while fake.work_clients.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }

    let reader = bus.connect();
    read_store(&reader, 0, 1, &LastReads::default()).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(()));
    assert_eq!(
        *fake.work_clients.lock().unwrap(),
        [
            watcher_name.as_str(),
            reader.unique_name().unwrap().as_str(),
            watcher_name.as_str()
        ]
    );
    assert_eq!(
        fake.healthy_clients
            .lock()
            .unwrap()
            .iter()
            .filter(|name| **name == watcher_name)
            .count(),
        1
    );

    server
        .emit_signal(
            Some(watcher_name.as_str()),
            WORK_PATH,
            PROPERTIES_IFACE,
            "PropertiesChanged",
            &(
                CALENDAR_IFACE,
                HashMap::from([("Revision", Value::from("2"))]),
                Vec::<String>::new(),
            ),
        )
        .unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(()));
    let registry_reads = fake.registry_reads.load(Ordering::SeqCst);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)),
        Err(flume::RecvTimeoutError::Timeout)
    );
    assert_eq!(fake.registry_reads.load(Ordering::SeqCst), registry_reads);
    drop(watcher);
}
