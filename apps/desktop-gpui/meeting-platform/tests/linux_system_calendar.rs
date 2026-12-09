//! The public calendar API on Linux, against a calendar server on a bus of
//! its own: the same calls Evolution Data Server answers on GNOME.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::BufRead;

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};

const STANDUP: &str = "BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261208T120000Z\r\n\
DTSTART:20300109T090000Z\r\nDTEND:20300109T093000Z\r\nSUMMARY:Team standup\r\nEND:VEVENT\r\n";
const CALENDAR: &str = "/org/gnome/evolution/dataserver/Subprocess/7/1";

fn serve(server: Connection, incoming: MessageIterator) {
    for message in incoming {
        let Ok(message) = message else { return };
        let header = message.header();
        if header.message_type() != zbus::message::Type::MethodCall {
            continue;
        }
        let member = header.member().map(|m| m.to_string()).unwrap_or_default();
        let sent = match member.as_str() {
            "GetManagedObjects" => {
                let props = HashMap::from([
                    ("UID", Value::from("system-calendar")),
                    (
                        "Data",
                        Value::from(
                            "[Data Source]\nDisplayName=Personal\n[Calendar]\nBackendName=local\n",
                        ),
                    ),
                ]);
                let ifaces = HashMap::from([("org.gnome.evolution.dataserver.Source", props)]);
                let path: OwnedObjectPath =
                    ObjectPath::try_from("/org/gnome/evolution/dataserver/SourceManager/Source_1")
                        .unwrap()
                        .into();
                server.reply(&header, &(HashMap::from([(path, ifaces)]),))
            }
            "OpenCalendar" => server.reply(
                &header,
                &(CALENDAR, "org.gnome.evolution.dataserver.Calendar8"),
            ),
            "Open" => server.reply(&header, &(Vec::<String>::new(),)),
            "GetObjectList" => server.reply(&header, &(vec![STANDUP.to_string()],)),
            "Get" => server.reply(&header, &(Value::from(""),)),
            "Close" => server.reply(&header, &()),
            other => panic!("unexpected call {other}"),
        };
        if sent.is_err() {
            return;
        }
    }
}

/// Stops the bus daemon and removes its folder however the test ends.
struct Daemon(std::process::Child, std::path::PathBuf);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

#[test]
fn the_desktop_calendar_service_is_read_on_linux() {
    let dir = std::env::temp_dir().join(format!("cap-calendar-bus-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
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
    .unwrap();
    let mut daemon = match std::process::Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(daemon) => Daemon(daemon, dir.clone()),
        Err(error) => {
            eprintln!("skipped: no dbus-daemon ({error})");
            return;
        }
    };
    let mut address = String::new();
    std::io::BufReader::new(daemon.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim().to_string();
    // The only test in this binary, and set before anything connects.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address) };

    // No calendar server on the bus: nothing is offered.
    assert_eq!(
        cap_meeting_platform::calendar_access(),
        cap_meeting_platform::CalendarAccess::Unsupported
    );

    let server = zbus::blocking::connection::Builder::address(address.as_str())
        .unwrap()
        .build()
        .unwrap();
    let incoming = MessageIterator::from(&server);
    server
        .request_name("org.gnome.evolution.dataserver.Sources5")
        .unwrap();
    server
        .request_name("org.gnome.evolution.dataserver.Calendar8")
        .unwrap();
    let serving = server.clone();
    std::thread::spawn(move || serve(serving, incoming));

    assert_eq!(
        cap_meeting_platform::calendar_access(),
        cap_meeting_platform::CalendarAccess::Granted
    );
    let (tx, rx) = flume::bounded(1);
    cap_meeting_platform::request_calendar_access(move |granted| {
        let _ = tx.send(granted);
    });
    assert_eq!(rx.recv(), Ok(true));
    assert_eq!(
        cap_meeting_platform::system_calendars().unwrap(),
        vec![cap_meeting_platform::SystemCalendar {
            id: "system-calendar".into(),
            title: "Personal".into(),
            subscribed: false,
        }]
    );
    let start = 1_893_456_000_000; // 2030-01-01
    let events = cap_meeting_platform::system_events(start, start + 14 * 86_400_000).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].title, "Team standup");
    assert_eq!(events[0].start_unix_ms, 1_894_179_600_000);
    assert_eq!(events[0].calendar_title, "Personal");
    let (changes, _) = flume::unbounded();
    assert!(cap_meeting_platform::CalendarWatcher::spawn(changes).is_some());
}
