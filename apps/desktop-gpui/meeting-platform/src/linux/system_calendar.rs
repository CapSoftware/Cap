//! The computer's own calendars on Linux: Evolution Data Server, the store
//! GNOME Calendar, Evolution and GNOME Shell's clock read, over D-Bus.
//!
//! The source registry lists the calendars, the calendar factory opens each
//! one, and its events come back as iCalendar text, which the same parser
//! as calendar links expands into occurrences. A calendar's `Revision`
//! changes with every edit, which is what the watcher listens for.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use cap_calendar::{CalendarEvent, EventStatus, Person, Response, Tz, ics};
use chrono::{DateTime, NaiveDate, NaiveTime, TimeZone, Utc};
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::{AttendeeStatus, CalendarAccess, SystemAttendee, SystemCalendar, SystemCalendarEvent};

const MAX_EVENTS: usize = 2_000;
/// A calendar on a server can take a while to open; one that takes longer
/// is left out of this read (keeping its last good events, if any) rather
/// than holding the others back.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

const SOURCES_PREFIX: &str = "org.gnome.evolution.dataserver.Sources";
const CALENDARS_PREFIX: &str = "org.gnome.evolution.dataserver.Calendar";
const SOURCE_MANAGER: &str = "/org/gnome/evolution/dataserver/SourceManager";
const SOURCE_IFACE: &str = "org.gnome.evolution.dataserver.Source";
const FACTORY: &str = "/org/gnome/evolution/dataserver/CalendarFactory";
const FACTORY_IFACE: &str = "org.gnome.evolution.dataserver.CalendarFactory";
const CALENDAR_IFACE: &str = "org.gnome.evolution.dataserver.Calendar";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// The version in each bus name changes when its interface does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Eds {
    sources: String,
    calendars: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub uid: String,
    pub title: String,
    pub subscribed: bool,
}

pub fn newest_name<'a>(names: impl IntoIterator<Item = &'a str>, prefix: &str) -> Option<String> {
    names
        .into_iter()
        .filter_map(|name| {
            let version = name.strip_prefix(prefix)?;
            (!version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
                .then(|| version.parse::<u32>().ok().map(|v| (v, name)))
                .flatten()
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, name)| name.to_string())
}

/// Picks the server only when its source registry is already running on
/// the session: Cap reads a calendar service the desktop uses and never
/// starts one. The calendar factory belongs to that server and may be started
/// on demand, as GNOME Shell's own calendar server does, but only when its
/// program is installed: a desktop can ship the service files without it.
pub fn pick_eds(
    owned: &[String],
    activatable: &[String],
    installed: impl Fn(&str) -> bool,
) -> Option<Eds> {
    let sources = newest_name(owned.iter().map(String::as_str), SOURCES_PREFIX)?;
    let calendars =
        newest_name(owned.iter().map(String::as_str), CALENDARS_PREFIX).or_else(|| {
            newest_name(
                activatable
                    .iter()
                    .map(String::as_str)
                    .filter(|name| installed(name)),
                CALENDARS_PREFIX,
            )
        })?;
    Some(Eds { sources, calendars })
}

fn service_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    dirs.extend(data_home);
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(
        data_dirs
            .split(':')
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
    );
    dirs.push(PathBuf::from("/usr/share"));
    dirs.into_iter()
        .map(|d| d.join("dbus-1/services"))
        .collect()
}

pub fn service_exec(text: &str) -> Option<&str> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("Exec="))
        .next()
        .and_then(|exec| exec.split_whitespace().next())
}

fn service_installed_in(dirs: &[PathBuf], name: &str) -> bool {
    let mut found_file = false;
    for dir in dirs {
        let Ok(text) = std::fs::read_to_string(dir.join(format!("{name}.service"))) else {
            continue;
        };
        found_file = true;
        if let Some(exec) = service_exec(&text)
            && Path::new(exec).is_file()
        {
            return true;
        }
    }
    // Started some other way (a systemd unit only): trust the bus.
    !found_file
}

fn service_installed(name: &str) -> bool {
    service_installed_in(&service_dirs(), name)
}

pub fn key_file(data: &str) -> HashMap<String, HashMap<String, String>> {
    let mut groups: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut group: Option<String> = None;
    for line in data.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = Some(name.to_string());
            groups.entry(name.to_string()).or_default();
            continue;
        }
        let (Some(group), Some((key, value))) = (&group, line.split_once('=')) else {
            continue;
        };
        let key = key.trim_end();
        if key.contains('[') {
            continue;
        }
        groups
            .entry(group.clone())
            .or_default()
            .insert(key.to_string(), unescape_key_value(value.trim_start()));
    }
    groups
}

fn unescape_key_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A source counts only when it and every parent it names are enabled: an
/// account that is turned off hides its calendars.
pub fn calendar_sources(raw: &[(String, String)]) -> Vec<Source> {
    let parsed: HashMap<&str, HashMap<String, HashMap<String, String>>> = raw
        .iter()
        .map(|(uid, data)| (uid.as_str(), key_file(data)))
        .collect();
    let field = |uid: &str, group: &str, key: &str| -> Option<String> {
        parsed.get(uid)?.get(group)?.get(key).cloned()
    };
    let enabled = |uid: &str| {
        let mut at = Some(uid.to_string());
        for _ in 0..16 {
            let Some(uid) = at.take() else {
                return true;
            };
            if !parsed.contains_key(uid.as_str()) {
                return true;
            }
            if field(&uid, "Data Source", "Enabled")
                .is_some_and(|v| v.eq_ignore_ascii_case("false"))
            {
                return false;
            }
            at = field(&uid, "Data Source", "Parent").filter(|p| !p.is_empty() && *p != uid);
        }
        true
    };
    let mut sources: Vec<Source> = raw
        .iter()
        .filter(|(uid, _)| {
            parsed
                .get(uid.as_str())
                .is_some_and(|g| g.contains_key("Calendar"))
        })
        .filter(|(uid, _)| enabled(uid))
        .map(|(uid, _)| Source {
            uid: uid.clone(),
            title: field(uid, "Data Source", "DisplayName").unwrap_or_default(),
            subscribed: field(uid, "Calendar", "BackendName").as_deref() == Some("webcal"),
        })
        .collect();
    sources.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.uid.cmp(&b.uid)));
    sources
}

fn ics_time(unix_ms: i64) -> String {
    Utc.timestamp_millis_opt(unix_ms)
        .single()
        .unwrap_or_default()
        .format("%Y%m%dT%H%M%SZ")
        .to_string()
}

pub fn time_range_query(start_unix_ms: i64, end_unix_ms: i64) -> String {
    format!(
        "(occur-in-time-range? (make-time \"{}\") (make-time \"{}\"))",
        ics_time(start_unix_ms),
        ics_time(end_unix_ms)
    )
}

pub fn referenced_zones(objects: &[String]) -> BTreeSet<String> {
    let mut zones = BTreeSet::new();
    for object in objects {
        let unfolded = object
            .replace("\r\n ", "")
            .replace("\r\n\t", "")
            .replace("\n ", "")
            .replace("\n\t", "");
        for line in unfolded.lines() {
            let Some((params, _)) = line.split_once(':') else {
                continue;
            };
            for param in params.split(';').skip(1) {
                let Some(value) = param.strip_prefix("TZID=") else {
                    continue;
                };
                let value = value.trim_matches('"').trim();
                if !value.is_empty() {
                    zones.insert(value.to_string());
                }
            }
        }
    }
    zones
}

pub fn calendar_document(zones: &[String], objects: &[String]) -> String {
    let mut doc =
        String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Cap//Linux calendar//EN\r\n");
    for part in zones.iter().chain(objects) {
        for line in part.lines() {
            if line == "BEGIN:VCALENDAR" || line == "END:VCALENDAR" {
                continue;
            }
            doc.push_str(line.trim_end_matches('\r'));
            doc.push_str("\r\n");
        }
    }
    doc.push_str("END:VCALENDAR\r\n");
    doc
}

fn local_midnight_ms(date: NaiveDate, zone: Tz) -> i64 {
    zone.from_local_datetime(&date.and_time(NaiveTime::MIN))
        .earliest()
        .map(|t| t.timestamp_millis())
        .unwrap_or_else(|| date.and_time(NaiveTime::MIN).and_utc().timestamp_millis())
}

fn status(response: Response) -> AttendeeStatus {
    match response {
        Response::Accepted => AttendeeStatus::Accepted,
        Response::Declined => AttendeeStatus::Declined,
        Response::Tentative => AttendeeStatus::Tentative,
        Response::NeedsAction => AttendeeStatus::Pending,
        Response::Unknown => AttendeeStatus::Unknown,
    }
}

fn attendee(person: &Person) -> SystemAttendee {
    SystemAttendee {
        name: person.name.clone(),
        email: person.email.clone(),
        is_self: person.is_self,
        status: status(person.response),
    }
}

/// An expanded occurrence in the shape the macOS calendar store hands over:
/// an all-day day starts at local midnight, and every occurrence of a series
/// carries the series id and the recurring flag.
pub fn system_event(source: &Source, event: &CalendarEvent, zone: Tz) -> SystemCalendarEvent {
    let (start, end) = if event.all_day {
        (
            local_midnight_ms(event.start.date_naive(), zone),
            local_midnight_ms(event.end.date_naive(), zone),
        )
    } else {
        (event.start.timestamp_millis(), event.end.timestamp_millis())
    };
    let uid = event.series_id.as_deref().unwrap_or(&event.id);
    SystemCalendarEvent {
        id: format!("{}:{uid}", source.uid),
        recurring: event.series_id.is_some(),
        calendar_id: source.uid.clone(),
        calendar_title: source.title.clone(),
        title: event.title.clone(),
        start_unix_ms: start,
        end_unix_ms: end,
        all_day: event.all_day,
        location: event.location.clone(),
        notes: event.description.clone(),
        url: event
            .web_url
            .clone()
            .or_else(|| event.link.as_ref().map(|link| link.url.clone())),
        organizer: event.organizer.as_ref().map(attendee),
        attendees: event.attendees.iter().map(attendee).collect(),
        cancelled: event.status == EventStatus::Cancelled,
    }
}

pub fn source_events(
    source: &Source,
    zones: &[String],
    objects: &[String],
    self_emails: &[String],
    window: std::ops::Range<DateTime<Utc>>,
    zone: Tz,
) -> Vec<SystemCalendarEvent> {
    let options = ics::ParseOptions {
        calendar_id: source.uid.clone(),
        default_zone: zone,
        max_events: MAX_EVENTS,
        include_cancelled: true,
        ..ics::ParseOptions::default()
    };
    let parsed = ics::parse_calendar_bytes(calendar_document(zones, objects).as_bytes(), &options);
    ics::expand(&parsed, window, self_emails)
        .iter()
        .map(|event| system_event(source, event, zone))
        .collect()
}

pub fn local_zone() -> Tz {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| name.parse::<Tz>().ok())
        .unwrap_or(Tz::UTC)
}

fn connect() -> zbus::Result<Connection> {
    zbus::blocking::connection::Builder::session()?
        .method_timeout(CALL_TIMEOUT)
        .build()
}

static SHARED: Mutex<Option<Connection>> = Mutex::new(None);

fn shared() -> Option<Connection> {
    let mut slot = SHARED.lock().ok()?;
    if slot.is_none() {
        match connect() {
            Ok(conn) => *slot = Some(conn),
            Err(error) => {
                tracing::debug!(%error, "no session bus for the system calendar");
                return None;
            }
        }
    }
    slot.clone()
}

fn forget_if_gone(error: &zbus::Error) {
    if matches!(error, zbus::Error::InputOutput(_))
        && let Ok(mut slot) = SHARED.lock()
    {
        slot.take();
    }
}

fn call<B, R>(
    conn: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
{
    let reply = conn.call_method(Some(dest), path, Some(iface), method, body)?;
    reply.body().deserialize::<R>()
}

pub fn find(conn: &Connection) -> Option<Eds> {
    let owned: Vec<String> = call(conn, BUS, BUS_PATH, BUS, "ListNames", &()).ok()?;
    let activatable: Vec<String> =
        call(conn, BUS, BUS_PATH, BUS, "ListActivatableNames", &()).unwrap_or_default();
    pick_eds(&owned, &activatable, service_installed)
}

pub fn list_sources(conn: &Connection, eds: &Eds) -> zbus::Result<Vec<Source>> {
    type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
    let objects: Objects = call(
        conn,
        &eds.sources,
        SOURCE_MANAGER,
        OBJECT_MANAGER_IFACE,
        "GetManagedObjects",
        &(),
    )?;
    let raw: Vec<(String, String)> = objects
        .into_values()
        .filter_map(|mut ifaces| {
            let mut props = ifaces.remove(SOURCE_IFACE)?;
            let uid = String::try_from(props.remove("UID")?).ok()?;
            let data = String::try_from(props.remove("Data")?).ok()?;
            Some((uid, data))
        })
        .collect();
    Ok(calendar_sources(&raw))
}

struct Opened {
    conn: Connection,
    bus: String,
    path: String,
}

impl Opened {
    fn open(conn: &Connection, eds: &Eds, uid: &str) -> zbus::Result<Self> {
        let (path, bus): (String, String) = call(
            conn,
            &eds.calendars,
            FACTORY,
            FACTORY_IFACE,
            "OpenCalendar",
            &(uid,),
        )?;
        let opened = Self {
            conn: conn.clone(),
            bus,
            path,
        };
        let _: Vec<String> = opened.call("Open", &())?;
        Ok(opened)
    }

    fn call<B, R>(&self, method: &str, body: &B) -> zbus::Result<R>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
    {
        call(
            &self.conn,
            &self.bus,
            &self.path,
            CALENDAR_IFACE,
            method,
            body,
        )
    }

    fn email(&self) -> Option<String> {
        let value: OwnedValue = call(
            &self.conn,
            &self.bus,
            &self.path,
            PROPERTIES_IFACE,
            "Get",
            &(CALENDAR_IFACE, "CalEmailAddress"),
        )
        .ok()?;
        String::try_from(value)
            .ok()
            .filter(|email| email.contains('@'))
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = self.call::<_, ()>("Close", &());
    }
}

fn read_source(
    conn: &Connection,
    eds: &Eds,
    source: &Source,
    start_unix_ms: i64,
    end_unix_ms: i64,
    zone: Tz,
) -> zbus::Result<Vec<SystemCalendarEvent>> {
    let calendar = Opened::open(conn, eds, &source.uid)?;
    let objects: Vec<String> = calendar.call(
        "GetObjectList",
        &(time_range_query(start_unix_ms, end_unix_ms),),
    )?;
    let zones: Vec<String> = referenced_zones(&objects)
        .iter()
        .filter_map(|tzid| {
            calendar
                .call::<_, String>("GetTimezone", &(tzid.as_str(),))
                .ok()
        })
        .collect();
    let self_emails: Vec<String> = calendar.email().into_iter().collect();
    let window = Utc
        .timestamp_millis_opt(start_unix_ms)
        .single()
        .unwrap_or_default()
        ..Utc
            .timestamp_millis_opt(end_unix_ms)
            .single()
            .unwrap_or_default();
    Ok(source_events(
        source,
        &zones,
        &objects,
        &self_emails,
        window,
        zone,
    ))
}

/// Each calendar's last good read. A calendar its server cannot open or list
/// right now keeps these, as the macOS store keeps serving its copy, instead of
/// losing its meetings and reminders until the next read.
pub type LastReads = Mutex<HashMap<String, Vec<SystemCalendarEvent>>>;

static LAST_READS: LazyLock<LastReads> = LazyLock::new(LastReads::default);

pub fn read_store(
    conn: &Connection,
    start_unix_ms: i64,
    end_unix_ms: i64,
    last_reads: &LastReads,
) -> Result<(Vec<SystemCalendar>, Vec<SystemCalendarEvent>), CalendarAccess> {
    let eds = find(conn).ok_or(CalendarAccess::Unsupported)?;
    let sources = list_sources(conn, &eds).map_err(|error| {
        tracing::debug!(%error, "could not list the system calendars");
        forget_if_gone(&error);
        CalendarAccess::Unsupported
    })?;
    let calendars = sources
        .iter()
        .map(|s| SystemCalendar {
            id: s.uid.clone(),
            title: s.title.clone(),
            subscribed: s.subscribed,
        })
        .collect();
    if end_unix_ms <= start_unix_ms {
        return Ok((calendars, Vec::new()));
    }
    let zone = local_zone();
    let started = std::time::Instant::now();
    let mut events = Vec::new();
    let mut read_any = false;
    if let Ok(mut last) = last_reads.lock() {
        last.retain(|uid, _| sources.iter().any(|s| &s.uid == uid));
    }
    for source in &sources {
        match read_source(conn, &eds, source, start_unix_ms, end_unix_ms, zone) {
            Ok(more) => {
                if let Ok(mut last) = last_reads.lock() {
                    last.insert(source.uid.clone(), more.clone());
                }
                events.extend(more);
                read_any = true;
            }
            Err(error) => {
                tracing::debug!(%error, calendar = %source.uid, "could not read a system calendar");
                forget_if_gone(&error);
                let kept = last_reads
                    .lock()
                    .ok()
                    .and_then(|last| last.get(&source.uid).cloned());
                if let Some(kept) = kept {
                    events.extend(kept);
                    read_any = true;
                }
            }
        }
        if events.len() >= MAX_EVENTS {
            break;
        }
    }
    // Not one calendar could be read: fail the whole read, so the app keeps
    // the events it saved instead of replacing them with nothing. A calendar
    // that never reads (a removed backend) leaves the others working.
    if !read_any && !sources.is_empty() {
        return Err(CalendarAccess::Unsupported);
    }
    events.truncate(MAX_EVENTS);
    tracing::debug!(
        calendars = sources.len(),
        events = events.len(),
        took_ms = started.elapsed().as_millis() as u64,
        "read the system calendars"
    );
    Ok((calendars, events))
}

pub fn calendar_access() -> CalendarAccess {
    match shared().as_ref().and_then(find) {
        Some(_) => CalendarAccess::Granted,
        None => CalendarAccess::Unsupported,
    }
}

/// Nothing to ask on Linux: the desktop's calendar store is the person's own.
pub fn request_calendar_access(done: impl FnOnce(bool) + Send + 'static) {
    done(calendar_access() == CalendarAccess::Granted);
}

pub fn system_calendars() -> Result<Vec<SystemCalendar>, CalendarAccess> {
    let conn = shared().ok_or(CalendarAccess::Unsupported)?;
    read_store(&conn, 0, 0, &LAST_READS).map(|(calendars, _)| calendars)
}

pub fn system_events(
    start_unix_ms: i64,
    end_unix_ms: i64,
) -> Result<Vec<SystemCalendarEvent>, CalendarAccess> {
    let conn = shared().ok_or(CalendarAccess::Unsupported)?;
    read_store(&conn, start_unix_ms, end_unix_ms, &LAST_READS).map(|(_, events)| events)
}

fn signals(
    conn: &Connection,
    rule: zbus::Result<zbus::MatchRule<'static>>,
) -> Option<MessageIterator> {
    let rule = rule
        .map_err(|error| tracing::info!(%error, "bad calendar match rule"))
        .ok()?;
    MessageIterator::for_match_rule(rule, conn, Some(64))
        .map_err(|error| tracing::debug!(%error, "could not watch the system calendars"))
        .ok()
}

/// Sends on `changes` whenever an event or the list of calendars changes.
/// It keeps each calendar open, so the server sends its new revision, and
/// waits for bus signals once all calendars are open.
pub struct StoreWatcher {
    conn: Option<Connection>,
    stop: Arc<AtomicBool>,
}

impl StoreWatcher {
    pub fn spawn(changes: flume::Sender<()>) -> Option<Self> {
        let conn = connect()
            .map_err(|error| tracing::info!(%error, "no session bus to watch calendars on"))
            .ok()?;
        Self::spawn_on(conn, changes)
    }

    pub fn spawn_on(conn: Connection, changes: flume::Sender<()>) -> Option<Self> {
        let eds = find(&conn)?;
        let revisions = signals(
            &conn,
            zbus::MatchRule::builder()
                .msg_type(MessageType::Signal)
                .interface(PROPERTIES_IFACE)
                .and_then(|b| b.member("PropertiesChanged"))
                .and_then(|b| b.add_arg(CALENDAR_IFACE))
                .map(|b| b.build()),
        )?;
        let registry = signals(
            &conn,
            zbus::MatchRule::builder()
                .msg_type(MessageType::Signal)
                .sender(eds.sources.clone())
                .and_then(|b| b.path_namespace(SOURCE_MANAGER))
                .map(|b| b.build()),
        )?;
        let owners = signals(
            &conn,
            zbus::MatchRule::builder()
                .msg_type(MessageType::Signal)
                .sender(BUS)
                .and_then(|b| b.interface(BUS))
                .and_then(|b| b.member("NameOwnerChanged"))
                .and_then(|b| b.arg0ns("org.gnome.evolution.dataserver"))
                .map(|b| b.build()),
        )?;
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = Self {
            conn: Some(conn.clone()),
            stop: stop.clone(),
        };
        let opened: Arc<Mutex<HashMap<String, Opened>>> = Arc::default();

        let (stop_rev, tx_rev) = (stop.clone(), changes.clone());
        std::thread::Builder::new()
            .name("cap-calendar-revisions".into())
            .spawn(move || {
                for message in revisions {
                    if stop_rev.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(message) = message else { continue };
                    let changed = message
                        .body()
                        .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                        .is_ok_and(|(_, changed, invalidated)| {
                            changed.contains_key("Revision")
                                || invalidated.iter().any(|p| p == "Revision")
                        });
                    if changed && tx_rev.send(()).is_err() {
                        return;
                    }
                }
            })
            .ok()?;

        // A restarted server has forgotten every calendar this watcher opened,
        // so they are opened again or no new revision would ever arrive.
        let (wake, pending) = flume::bounded(1);
        let (stop_own, own_opened, own_eds, wake_own) =
            (stop.clone(), opened.clone(), eds.clone(), wake.clone());
        std::thread::Builder::new()
            .name("cap-calendar-owners".into())
            .spawn(move || {
                for message in owners {
                    if stop_own.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(message) = message else { continue };
                    let Ok((name, _, owner)) =
                        message.body().deserialize::<(String, String, String)>()
                    else {
                        continue;
                    };
                    if name != own_eds.calendars && name != own_eds.sources {
                        continue;
                    }
                    own_opened.lock().map(|mut o| o.clear()).ok();
                    if owner.is_empty() {
                        continue;
                    }
                    let _ = wake_own.try_send(());
                }
            })
            .ok()?;

        let stop_reg = stop.clone();
        std::thread::Builder::new()
            .name("cap-calendar-sources".into())
            .spawn(move || {
                for message in registry {
                    if stop_reg.load(Ordering::Relaxed) {
                        return;
                    }
                    if message.is_ok() {
                        let _ = wake.try_send(());
                    }
                }
            })
            .ok()?;

        let sync_conn = conn.clone();
        let stop_sync = stop.clone();
        std::thread::Builder::new()
            .name("cap-calendar-open".into())
            .spawn(move || {
                let initial_delay = Duration::from_secs(2);
                let mut delay = initial_delay;
                let (mut complete, _) = sync_open(&sync_conn, &eds, &opened);
                loop {
                    let signaled = if complete {
                        if pending.recv().is_err() {
                            break;
                        }
                        true
                    } else {
                        match pending.recv_timeout(delay) {
                            Ok(()) => true,
                            Err(flume::RecvTimeoutError::Disconnected) => break,
                            Err(flume::RecvTimeoutError::Timeout) => false,
                        }
                    };
                    if stop_sync.load(Ordering::Relaxed) {
                        break;
                    }
                    let added;
                    (complete, added) = sync_open(&sync_conn, &eds, &opened);
                    if (signaled || added) && changes.send(()).is_err() {
                        break;
                    }
                    delay = if signaled || complete {
                        initial_delay
                    } else {
                        (delay * 2).min(Duration::from_secs(300))
                    };
                }
            })
            .ok()?;

        Some(watcher)
    }
}

fn sync_open(
    conn: &Connection,
    eds: &Eds,
    opened: &Mutex<HashMap<String, Opened>>,
) -> (bool, bool) {
    let Ok(sources) = list_sources(conn, eds) else {
        return (false, false);
    };
    let Ok(mut opened) = opened.lock() else {
        return (false, false);
    };
    opened.retain(|uid, _| sources.iter().any(|s| &s.uid == uid));
    let retained = opened.len();
    let total = sources.len();
    for source in sources {
        if opened.contains_key(&source.uid) {
            continue;
        }
        match Opened::open(conn, eds, &source.uid) {
            Ok(calendar) => {
                opened.insert(source.uid, calendar);
            }
            Err(error) => {
                tracing::debug!(%error, calendar = %source.uid, "could not watch a system calendar")
            }
        }
    }
    (opened.len() == total, opened.len() > retained)
}

impl Drop for StoreWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(conn) = self.conn.take() {
            // Ends the signal loops; the server closes what this connection
            // opened once it is gone.
            let _ = conn.close();
        }
    }
}

#[cfg(test)]
mod tests;
