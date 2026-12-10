use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::task::JoinHandle;
use zbus::{
    Connection, Proxy,
    message::Header,
    object_server::SignalEmitter,
    proxy::CacheProperties,
    zvariant::{ObjectPath, OwnedValue, Value},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/StatusNotifierItem/Menu";
const MENU_ROOT: i32 = 0;
const MENU_ENTRY: i32 = 1;
const OPERATION_TIMEOUT: Duration = Duration::from_secs(2);
const HEALTH_INTERVAL: Duration = Duration::from_secs(1);
/// One click or double click on a tray icon can reach the item as several
/// activations (waybar sends one per GTK button press, a double click among
/// them), and a person who double clicks an icon means one action. Repeats
/// inside this window belong to the activation before them.
const SAME_GESTURE: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopTrayEvent {
    Activated { generation: u64 },
    Unavailable { generation: u64 },
}

#[derive(Debug)]
pub struct StopTrayOpenError {
    message: String,
    can_fallback: bool,
}

impl StopTrayOpenError {
    pub fn can_fallback(&self) -> bool {
        self.can_fallback
    }
}

impl std::fmt::Display for StopTrayOpenError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(formatter)
    }
}

impl std::error::Error for StopTrayOpenError {}

#[derive(Clone, Debug)]
pub struct StopTrayIcon {
    width: i32,
    height: i32,
    argb: Vec<u8>,
}

impl StopTrayIcon {
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, String> {
        if width == 0 || width != height || width > 256 {
            return Err("The recording Stop icon must be square and at most 256 pixels".into());
        }
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Err("The recording Stop icon has invalid pixel data".into());
        }
        let mut argb = Vec::with_capacity(expected);
        for pixel in rgba.chunks_exact(4) {
            argb.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
        }
        Ok(Self {
            width: width as i32,
            height: height as i32,
            argb,
        })
    }

    fn with_visible_template_color(mut self) -> Self {
        // StatusNotifier hosts render pixmaps literally; the macOS black template
        // otherwise disappears on dark panels. This red contrasts on light and dark.
        if self
            .argb
            .chunks_exact(4)
            .all(|pixel| pixel[0] == 0 || pixel[1..] == [0, 0, 0])
        {
            for pixel in self.argb.chunks_exact_mut(4) {
                pixel[1..].copy_from_slice(&[220, 38, 38]);
            }
        }
        self
    }
}

/// What a tray host shows for the control, in the app's language.
#[derive(Clone, Debug)]
pub struct StopTrayLabels {
    pub start_title: String,
    pub stop_title: String,
    pub start_entry: String,
    pub stop_entry: String,
}

struct ActivationState {
    hosts: Vec<String>,
    available: bool,
    activated_host: Option<String>,
    /// The first activation started the recording.
    recording: bool,
    /// The capture is over; the control takes no more activations and waits
    /// to be removed.
    ended: bool,
    last_activation: Option<Instant>,
}

/// Tray hosts are told only when this returns true.
fn enter_recording_state(state: &Mutex<ActivationState>) -> bool {
    let Ok(mut state) = state.lock() else {
        return false;
    };
    if !state.available || state.recording || state.ended {
        return false;
    }
    state.recording = true;
    true
}

fn leave_recording_state(state: &Mutex<ActivationState>) -> bool {
    let Ok(mut state) = state.lock() else {
        return false;
    };
    if state.ended {
        return false;
    }
    state.ended = true;
    state.recording = false;
    true
}

fn is_recording(state: &Mutex<ActivationState>) -> bool {
    state.lock().is_ok_and(|state| state.recording)
}

/// Called with the control's turn held (`StopTray::turn`), so the signals of
/// one state change cannot overtake those of the next.
async fn announce_state(
    connection: &Connection,
    state: &Mutex<ActivationState>,
    labels: &StopTrayLabels,
) {
    let (status, entry, revision) = state_view(state, labels);
    let result = async {
        let item = SignalEmitter::new(connection, ITEM_PATH)?;
        StopItem::new_status(&item, status).await?;
        StopItem::new_icon(&item).await?;
        StopItem::new_attention_icon(&item).await?;
        StopItem::new_title(&item).await?;
        let menu = SignalEmitter::new(connection, MENU_PATH)?;
        StopMenu::items_properties_updated(
            &menu,
            vec![(MENU_ENTRY, menu_properties(MENU_ENTRY, entry))],
            Vec::new(),
        )
        .await?;
        StopMenu::layout_updated(&menu, revision, MENU_ROOT).await
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, status, "could not tell the tray host the recording control changed");
    }
}

/// Passive tells tray hosts to hide the item.
fn state_view<'a>(
    state: &Mutex<ActivationState>,
    labels: &'a StopTrayLabels,
) -> (&'static str, &'a str, u32) {
    let (recording, ended) = state
        .lock()
        .map(|state| (state.recording, state.ended))
        .unwrap_or((false, false));
    if ended {
        ("Passive", &labels.start_entry, 3)
    } else if recording {
        ("NeedsAttention", &labels.stop_entry, 2)
    } else {
        ("Active", &labels.start_entry, 1)
    }
}

struct StopItem {
    generation: u64,
    icon: StopTrayIcon,
    recording_icon: StopTrayIcon,
    labels: Arc<StopTrayLabels>,
    events: flume::Sender<StopTrayEvent>,
    state: Arc<Mutex<ActivationState>>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl StopItem {
    async fn activated(
        &self,
        sender: Option<String>,
        emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let _turn = self.turn.lock().await;
        if self.start_or_stop(sender.as_deref())? {
            announce_state(emitter.connection(), &self.state, &self.labels).await;
        }
        Ok(())
    }

    fn activate_for(&self, sender: Option<&str>) -> zbus::fdo::Result<()> {
        activate(
            self.generation,
            &self.events,
            &self.state,
            sender,
            Instant::now(),
        )
    }

    fn start_or_stop(&self, sender: Option<&str>) -> zbus::fdo::Result<bool> {
        self.activate_for(sender)?;
        Ok(enter_recording_state(&self.state))
    }
}

fn activate(
    generation: u64,
    events: &flume::Sender<StopTrayEvent>,
    state: &Mutex<ActivationState>,
    sender: Option<&str>,
    now: Instant,
) -> zbus::fdo::Result<()> {
    let sender = sender.ok_or_else(|| {
        zbus::fdo::Error::AccessDenied("The Stop activation has no bus sender".into())
    })?;
    let mut state = state
        .lock()
        .map_err(|_| zbus::fdo::Error::Failed("Recording Stop state is unavailable".into()))?;
    if !state.available {
        return Err(zbus::fdo::Error::Failed(
            "The recording Stop control is no longer available".into(),
        ));
    }
    if state.ended {
        return Err(zbus::fdo::Error::Failed(
            "This recording has already ended".into(),
        ));
    }
    if !state.hosts.iter().any(|host| host == sender)
        || state
            .activated_host
            .as_deref()
            .is_some_and(|host| host != sender)
    {
        return Err(zbus::fdo::Error::AccessDenied(
            "The recording Stop activation came from a different tray host".into(),
        ));
    }
    state.activated_host = Some(sender.to_owned());
    if state
        .last_activation
        .is_some_and(|last| now.saturating_duration_since(last) < SAME_GESTURE)
    {
        return Ok(());
    }
    state.last_activation = Some(now);
    match events.try_send(StopTrayEvent::Activated { generation }) {
        Ok(()) | Err(flume::TrySendError::Full(_)) => Ok(()),
        Err(flume::TrySendError::Disconnected(_)) => Err(zbus::fdo::Error::Failed(
            "The recording Stop listener has closed".into(),
        )),
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl StopItem {
    async fn activate(
        &self,
        _x: i32,
        _y: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.activated(header.sender().map(|sender| sender.to_string()), emitter)
            .await
    }

    async fn secondary_activate(
        &self,
        _x: i32,
        _y: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.activated(header.sender().map(|sender| sender.to_string()), emitter)
            .await
    }

    async fn context_menu(
        &self,
        _x: i32,
        _y: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.activated(header.sender().map(|sender| sender.to_string()), emitter)
            .await
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "cap-recording-stop"
    }

    #[zbus(property)]
    fn title(&self) -> String {
        if is_recording(&self.state) {
            self.labels.stop_title.clone()
        } else {
            self.labels.start_title.clone()
        }
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        state_view(&self.state, &self.labels).0
    }

    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> &str {
        ""
    }

    /// Hosts that ignore NeedsAttention still show the stop icon.
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        let icon = if is_recording(&self.state) {
            &self.recording_icon
        } else {
            &self.icon
        };
        vec![(icon.width, icon.height, icon.argb.clone())]
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![(
            self.recording_icon.width,
            self.recording_icon.height,
            self.recording_icon.argb.clone(),
        )]
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'_> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_attention_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// A one-entry menu that does what activating the icon does. GNOME's
/// AppIndicator extension only activates an item on a double click; a single
/// click opens the item's menu, so without one the icon did nothing.
struct StopMenu {
    generation: u64,
    labels: Arc<StopTrayLabels>,
    events: flume::Sender<StopTrayEvent>,
    state: Arc<Mutex<ActivationState>>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

type MenuProperties = HashMap<String, OwnedValue>;

fn menu_properties(id: i32, entry_label: &str) -> MenuProperties {
    let properties: &[(&str, Value<'_>)] = match id {
        MENU_ROOT => &[("children-display", Value::from("submenu"))],
        MENU_ENTRY => &[
            ("label", Value::from(entry_label)),
            ("enabled", Value::from(true)),
            ("visible", Value::from(true)),
        ],
        _ => &[],
    };
    properties
        .iter()
        .filter_map(|(name, value)| {
            OwnedValue::try_from(value.try_clone().ok()?)
                .ok()
                .map(|value| ((*name).to_owned(), value))
        })
        .collect()
}

impl StopMenu {
    fn handle_event(&self, id: i32, event: &str, sender: Option<&str>) -> zbus::fdo::Result<bool> {
        if id == MENU_ENTRY && event == "clicked" {
            activate(
                self.generation,
                &self.events,
                &self.state,
                sender,
                Instant::now(),
            )?;
            Ok(enter_recording_state(&self.state))
        } else {
            Ok(false)
        }
    }

    fn entry_label(&self) -> &str {
        state_view(&self.state, &self.labels).1
    }

    fn properties(&self, id: i32) -> MenuProperties {
        menu_properties(id, self.entry_label())
    }

    async fn handle_events(
        &self,
        events: &[(i32, &str)],
        sender: Option<String>,
        emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let _turn = self.turn.lock().await;
        let mut started = false;
        for (id, event) in events {
            started |= self.handle_event(*id, event, sender.as_deref())?;
        }
        if started {
            announce_state(emitter.connection(), &self.state, &self.labels).await;
        }
        Ok(())
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl StopMenu {
    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, (i32, MenuProperties, Vec<OwnedValue>))> {
        let (_, entry_label, revision) = state_view(&self.state, &self.labels);
        let mut children = Vec::new();
        if parent_id == MENU_ROOT {
            let entry = Value::from((
                MENU_ENTRY,
                menu_properties(MENU_ENTRY, entry_label),
                Vec::<OwnedValue>::new(),
            ));
            children.push(
                OwnedValue::try_from(entry)
                    .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?,
            );
        }
        Ok((
            revision,
            (parent_id, menu_properties(parent_id, entry_label), children),
        ))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, MenuProperties)> {
        let ids = if ids.is_empty() {
            vec![MENU_ROOT, MENU_ENTRY]
        } else {
            ids
        };
        ids.into_iter()
            .filter(|id| matches!(*id, MENU_ROOT | MENU_ENTRY))
            .map(|id| (id, self.properties(id)))
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        self.properties(id)
            .remove(&name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("No property {name} on {id}")))
    }

    async fn event(
        &self,
        id: i32,
        event_id: String,
        _data: OwnedValue,
        _timestamp: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = header.sender().map(|sender| sender.to_string());
        self.handle_events(&[(id, &event_id)], sender, emitter)
            .await
    }

    async fn event_group(
        &self,
        events: Vec<(i32, String, OwnedValue, u32)>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<Vec<i32>> {
        let sender = header.sender().map(|sender| sender.to_string());
        let events: Vec<_> = events
            .iter()
            .map(|(id, event_id, _, _)| (*id, event_id.as_str()))
            .collect();
        self.handle_events(&events, sender, emitter).await?;
        Ok(Vec::new())
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated: Vec<(i32, MenuProperties)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

pub struct StopTray {
    connection: Option<Connection>,
    monitor: Option<JoinHandle<()>>,
    events: flume::Receiver<StopTrayEvent>,
    state: Arc<Mutex<ActivationState>>,
    labels: Arc<StopTrayLabels>,
    /// Held across a state change and its signals by every path that changes
    /// the state.
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl StopTray {
    /// `start_icon` shows until the first activation starts the recording;
    /// `stop_icon` shows from then on, as the item's attention icon.
    pub async fn open(
        generation: u64,
        start_icon: StopTrayIcon,
        stop_icon: StopTrayIcon,
        labels: StopTrayLabels,
    ) -> Result<Self, StopTrayOpenError> {
        let (sender, receiver) = flume::bounded(8);
        let state = Arc::new(Mutex::new(ActivationState {
            hosts: Vec::new(),
            available: true,
            activated_host: None,
            recording: false,
            ended: false,
            last_activation: None,
        }));
        let labels = Arc::new(labels);
        let tray_state = state.clone();
        let tray_labels = labels.clone();
        let turn = Arc::new(tokio::sync::Mutex::new(()));
        let item = StopItem {
            generation,
            icon: start_icon.with_visible_template_color(),
            recording_icon: stop_icon.with_visible_template_color(),
            labels: labels.clone(),
            events: sender.clone(),
            state: state.clone(),
            turn: turn.clone(),
        };
        let menu = StopMenu {
            generation,
            labels,
            events: sender.clone(),
            state: state.clone(),
            turn: turn.clone(),
        };
        let builder = zbus::connection::Builder::session()
            .and_then(|builder| builder.serve_at(ITEM_PATH, item))
            .and_then(|builder| builder.serve_at(MENU_PATH, menu))
            .map_err(|error| StopTrayOpenError {
                message: format!("Could not prepare the recording Stop tray: {error}"),
                can_fallback: true,
            })?;
        let connection = tokio::time::timeout(OPERATION_TIMEOUT, builder.build())
            .await
            .map_err(|_| StopTrayOpenError {
                message: "Connecting the recording Stop tray timed out; cleanup is unconfirmed"
                    .into(),
                can_fallback: false,
            })?
            .map_err(|error| StopTrayOpenError {
                message: format!("Could not connect the recording Stop tray: {error}"),
                can_fallback: false,
            })?;
        let setup = tokio::time::timeout(OPERATION_TIMEOUT, async {
            let watcher = watcher_proxy(&connection).await?;
            let bus = bus_proxy(&connection).await?;
            let owner: String = bus.call("GetNameOwner", &WATCHER).await?;
            if !watcher
                .get_property::<bool>("IsStatusNotifierHostRegistered")
                .await?
            {
                return Err(zbus::Error::Failure(
                    "No system tray host is available for the recording Stop control".into(),
                ));
            }
            let hosts = crate::linux_status_item::panel_owners(&connection, &owner).await?;
            watcher
                .call::<_, _, ()>("RegisterStatusNotifierItem", &ITEM_PATH)
                .await?;
            if bus.call::<_, _, String>("GetNameOwner", &WATCHER).await? != owner {
                return Err(zbus::Error::Failure(
                    "The tray watcher changed during registration".into(),
                ));
            }
            state.lock().unwrap_or_else(|err| err.into_inner()).hosts = hosts;
            Ok::<_, zbus::Error>((watcher, bus, owner))
        })
        .await;
        let (watcher, bus, owner) = match setup {
            Ok(Ok(setup)) => setup,
            failure => {
                let mut message = match failure {
                    Ok(Err(error)) => {
                        format!("Could not register the recording Stop control: {error}")
                    }
                    Err(_) => "Registering the recording Stop control timed out".into(),
                    Ok(Ok(_)) => unreachable!(),
                };
                let can_fallback = match tokio::time::timeout(OPERATION_TIMEOUT, connection.close())
                    .await
                {
                    Ok(Ok(())) => true,
                    Ok(Err(error)) => {
                        message.push_str(&format!("; closing the Stop control failed: {error}"));
                        false
                    }
                    Err(_) => {
                        message.push_str("; closing the Stop control timed out");
                        false
                    }
                };
                return Err(StopTrayOpenError {
                    message,
                    can_fallback,
                });
            }
        };
        let monitor_connection = connection.clone();
        let monitor_receiver = receiver.clone();
        let monitor = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = monitor_connection.closed() => break,
                    _ = tokio::time::sleep(HEALTH_INTERVAL) => {}
                }
                let host = match state.lock() {
                    Ok(state) => state.activated_host.clone(),
                    Err(_) => break,
                };
                let healthy = tokio::time::timeout(OPERATION_TIMEOUT, async {
                    let current_owner: String = bus.call("GetNameOwner", &WATCHER).await?;
                    if current_owner != owner
                        || !watcher
                            .get_property::<bool>("IsStatusNotifierHostRegistered")
                            .await?
                    {
                        return Ok(false);
                    }
                    match host {
                        Some(host) => bus.call::<_, _, bool>("NameHasOwner", &host).await,
                        None => Ok(true),
                    }
                })
                .await;
                if !matches!(healthy, Ok(Ok(true))) {
                    break;
                }
            }
            report_unavailable(&state, &sender, &monitor_receiver, generation);
        });
        Ok(Self {
            connection: Some(connection),
            monitor: Some(monitor),
            events: receiver,
            state: tray_state,
            labels: tray_labels,
            turn,
        })
    }

    /// The capture is over, but the control is removed only once Cap's windows
    /// are back; until then it turns Passive (hosts hide it) and takes no
    /// activations.
    pub async fn show_ended(&self) {
        let _turn = self.turn.lock().await;
        if !leave_recording_state(&self.state) {
            return;
        }
        if let Some(connection) = &self.connection {
            announce_state(connection, &self.state, &self.labels).await;
        }
    }

    pub fn events(&self) -> flume::Receiver<StopTrayEvent> {
        self.events.clone()
    }

    pub async fn close(mut self) -> Result<(), String> {
        let monitor_result = if let Some(monitor) = self.monitor.take() {
            monitor.abort();
            match monitor.await {
                Ok(()) => Ok(()),
                Err(error) if error.is_cancelled() => Ok(()),
                Err(error) => Err(format!("The recording Stop monitor failed: {error}")),
            }
        } else {
            Ok(())
        };
        if let Some(connection) = self.connection.take() {
            tokio::time::timeout(OPERATION_TIMEOUT, connection.close())
                .await
                .map_err(|_| "Closing the recording Stop control timed out".to_string())?
                .map_err(|error| format!("Could not close the recording Stop control: {error}"))?;
        }
        monitor_result
    }
}

impl Drop for StopTray {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            monitor.abort();
        }
    }
}

async fn watcher_proxy(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    zbus::proxy::Builder::new(connection)
        .destination(WATCHER)?
        .path(WATCHER_PATH)?
        .interface(WATCHER)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn bus_proxy(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new_owned(
        connection.clone(),
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
}

fn report_unavailable(
    state: &Mutex<ActivationState>,
    sender: &flume::Sender<StopTrayEvent>,
    receiver: &flume::Receiver<StopTrayEvent>,
    generation: u64,
) {
    let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
    state.available = false;
    while receiver.try_recv().is_ok() {}
    let _ = sender.try_send(StopTrayEvent::Unavailable { generation });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> StopTrayLabels {
        StopTrayLabels {
            start_title: "Start Cap recording".into(),
            stop_title: "Stop Cap recording".into(),
            start_entry: "Start recording".into(),
            stop_entry: "Stop recording".into(),
        }
    }

    fn menu_for(item: &StopItem) -> StopMenu {
        StopMenu {
            generation: item.generation,
            labels: item.labels.clone(),
            events: item.events.clone(),
            state: item.state.clone(),
            turn: item.turn.clone(),
        }
    }

    fn entry_label(menu: &StopMenu) -> String {
        String::try_from(menu.get_property(MENU_ENTRY, "label".into()).unwrap()).unwrap()
    }

    fn item() -> (StopItem, flume::Receiver<StopTrayEvent>) {
        let (events, receiver) = flume::bounded(8);
        (
            StopItem {
                generation: 42,
                icon: StopTrayIcon::from_rgba(1, 1, &[10, 20, 30, 255]).unwrap(),
                recording_icon: StopTrayIcon::from_rgba(1, 1, &[200, 0, 0, 255]).unwrap(),
                labels: Arc::new(labels()),
                events,
                state: Arc::new(Mutex::new(ActivationState {
                    hosts: vec![":1.42".into(), ":1.43".into()],
                    available: true,
                    activated_host: None,
                    recording: false,
                    ended: false,
                    last_activation: None,
                })),
                turn: Arc::new(tokio::sync::Mutex::new(())),
            },
            receiver,
        )
    }

    #[test]
    fn stop_icon_uses_exact_network_argb_and_rejects_invalid_dimensions() {
        let icon = StopTrayIcon::from_rgba(1, 1, &[10, 20, 30, 40]).unwrap();
        assert_eq!(icon.argb, [40, 10, 20, 30]);
        for (width, height, data) in [
            (0, 0, &[][..]),
            (1, 2, &[0; 8]),
            (257, 257, &[]),
            (1, 1, &[0; 3]),
        ] {
            assert!(StopTrayIcon::from_rgba(width, height, data).is_err());
        }
    }

    #[test]
    fn black_stop_template_is_visible_on_dark_and_light_panels() {
        let icon = StopTrayIcon::from_rgba(
            2,
            2,
            &[0, 0, 0, 255, 0, 0, 0, 128, 0, 0, 0, 0, 0, 0, 0, 255],
        )
        .unwrap()
        .with_visible_template_color();
        let linear = |value: u8| {
            let value = f64::from(value) / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let pixel = &icon.argb[..4];
        let luminance =
            0.2126 * linear(pixel[1]) + 0.7152 * linear(pixel[2]) + 0.0722 * linear(pixel[3]);
        assert!((luminance + 0.05) / 0.05 > 3.);
        assert!(1.05 / (luminance + 0.05) > 3.);
        assert_eq!(
            icon.argb.iter().step_by(4).copied().collect::<Vec<_>>(),
            [255, 128, 0, 255]
        );
    }

    #[test]
    fn colored_stop_icons_preserve_their_pixels() {
        let original = StopTrayIcon::from_rgba(1, 1, &[10, 20, 30, 40]).unwrap();
        assert_eq!(
            original.clone().with_visible_template_color().argb,
            original.argb
        );
    }

    fn activate_at(item: &StopItem, sender: &str, at: Instant) -> zbus::fdo::Result<()> {
        activate(item.generation, &item.events, &item.state, Some(sender), at)
    }

    #[test]
    fn a_stranger_cannot_claim_the_start_or_stop_control() {
        let (item, receiver) = item();
        let menu = menu_for(&item);
        assert!(item.start_or_stop(Some(":1.99")).is_err());
        assert!(
            menu.handle_event(MENU_ENTRY, "clicked", Some(":1.99"))
                .is_err()
        );
        assert!(item.state.lock().unwrap().activated_host.is_none());
        assert!(receiver.is_empty());
        assert!(
            menu.handle_event(MENU_ENTRY, "clicked", Some(":1.43"))
                .is_ok()
        );
        assert!(item.activate_for(Some(":1.99")).is_err());
        assert_eq!(receiver.len(), 1);
    }

    #[test]
    fn the_unpublished_control_rejects_every_sender() {
        let (item, receiver) = item();
        item.state.lock().unwrap().hosts.clear();
        assert!(item.start_or_stop(Some(":1.42")).is_err());
        assert!(receiver.is_empty());
    }

    #[test]
    fn stop_activation_is_bound_to_its_generation_and_first_host() {
        let (item, receiver) = item();
        let start = Instant::now();
        assert!(item.activate_for(None).is_err());
        activate_at(&item, ":1.42", start).unwrap();
        assert_eq!(
            receiver.recv().unwrap(),
            StopTrayEvent::Activated { generation: 42 }
        );
        assert!(activate_at(&item, ":1.43", start + SAME_GESTURE).is_err());
        assert!(receiver.is_empty());
        activate_at(&item, ":1.42", start + SAME_GESTURE).unwrap();
        assert_eq!(
            receiver.recv().unwrap(),
            StopTrayEvent::Activated { generation: 42 }
        );
    }

    #[test]
    fn loss_invalidates_queued_activation_and_prevents_further_events() {
        let (item, receiver) = item();
        let start = Instant::now();
        for step in 0..16 {
            activate_at(&item, ":1.42", start + SAME_GESTURE * step).unwrap();
        }
        assert_eq!(receiver.len(), 8);
        report_unavailable(&item.state, &item.events, &receiver, item.generation);
        assert_eq!(
            receiver.recv().unwrap(),
            StopTrayEvent::Unavailable { generation: 42 }
        );
        assert!(item.activate_for(Some(":1.42")).is_err());
        assert!(receiver.is_empty());
    }

    #[test]
    fn one_click_or_double_click_is_one_start_or_stop() {
        let (item, receiver) = item();
        let start = Instant::now();
        // waybar: Activate for each press of a double click and one more for
        // the double click itself.
        for offset in [0, 1, 150, 152] {
            activate_at(&item, ":1.42", start + Duration::from_millis(offset)).unwrap();
        }
        assert_eq!(receiver.len(), 1);
        // The menu entry is the same control as the icon: a click on it right
        // after is part of the same gesture.
        let menu = menu_for(&item);
        menu.handle_event(MENU_ENTRY, "clicked", Some(":1.42"))
            .unwrap();
        assert_eq!(receiver.len(), 1);
        // The next deliberate activation still stops or cancels at once.
        activate_at(&item, ":1.42", start + SAME_GESTURE).unwrap();
        assert_eq!(
            receiver.drain().collect::<Vec<_>>(),
            [
                StopTrayEvent::Activated { generation: 42 },
                StopTrayEvent::Activated { generation: 42 }
            ]
        );
    }

    #[test]
    fn the_menu_entry_does_what_activating_the_icon_does() {
        let (item, receiver) = item();
        assert!(!item.item_is_menu());
        assert_eq!(item.menu().as_str(), MENU_PATH);
        item.scroll(1, "vertical");
        assert!(receiver.is_empty());
        assert_eq!(item.icon_pixmap(), vec![(1, 1, vec![255, 10, 20, 30])]);

        let menu = menu_for(&item);
        let (revision, (root, properties, children)) =
            menu.get_layout(MENU_ROOT, -1, Vec::new()).unwrap();
        assert_eq!((revision, root, children.len()), (1, MENU_ROOT, 1));
        assert!(properties.contains_key("children-display"));
        assert_eq!(children[0].value_signature().to_string(), "(ia{sv}av)");
        assert_eq!(menu.get_group_properties(Vec::new(), Vec::new()).len(), 2);

        menu.handle_event(MENU_ENTRY, "hovered", Some(":1.42"))
            .unwrap();
        menu.handle_event(MENU_ROOT, "clicked", Some(":1.42"))
            .unwrap();
        assert!(receiver.is_empty());
        menu.handle_event(MENU_ENTRY, "clicked", Some(":1.42"))
            .unwrap();
        assert_eq!(
            receiver.recv().unwrap(),
            StopTrayEvent::Activated { generation: 42 }
        );
        // The panel that opened the menu is the only host that may stop.
        assert!(
            menu.handle_event(MENU_ENTRY, "clicked", Some(":1.43"))
                .is_err()
        );
    }

    #[test]
    fn the_control_shows_it_stops_once_its_first_activation_started_recording() {
        let (item, receiver) = item();
        let menu = menu_for(&item);
        assert_eq!(item.title(), "Start Cap recording");
        assert_eq!(item.status(), "Active");
        assert_eq!(entry_label(&menu), "Start recording");
        assert_eq!(menu.get_layout(MENU_ROOT, -1, Vec::new()).unwrap().0, 1);
        assert_eq!(item.icon_pixmap(), vec![(1, 1, vec![255, 10, 20, 30])]);
        assert_eq!(
            item.attention_icon_pixmap(),
            vec![(1, 1, vec![255, 200, 0, 0])]
        );

        assert!(item.start_or_stop(None).is_err());
        assert_eq!(item.status(), "Active");

        assert!(item.start_or_stop(Some(":1.42")).unwrap());
        assert_eq!(item.title(), "Stop Cap recording");
        assert_eq!(item.status(), "NeedsAttention");
        assert_eq!(entry_label(&menu), "Stop recording");
        assert_eq!(menu.get_layout(MENU_ROOT, -1, Vec::new()).unwrap().0, 2);
        assert_eq!(item.icon_pixmap(), vec![(1, 1, vec![255, 200, 0, 0])]);

        activate_at(&item, ":1.42", Instant::now() + SAME_GESTURE).unwrap();
        assert!(!enter_recording_state(&item.state));
        assert_eq!(receiver.len(), 2);
        assert_eq!(item.title(), "Stop Cap recording");
    }

    #[test]
    fn starting_from_the_menu_switches_the_control_too() {
        let (item, _receiver) = item();
        let menu = menu_for(&item);
        assert!(
            !menu
                .handle_event(MENU_ENTRY, "hovered", Some(":1.42"))
                .unwrap()
        );
        assert_eq!(item.status(), "Active");
        assert!(
            menu.handle_event(MENU_ENTRY, "clicked", Some(":1.42"))
                .unwrap()
        );
        assert_eq!(item.status(), "NeedsAttention");
        assert_eq!(entry_label(&menu), "Stop recording");
    }

    #[test]
    fn an_ended_capture_leaves_the_recording_state_and_takes_no_more_activations() {
        let (item, receiver) = item();
        let menu = menu_for(&item);
        assert!(item.start_or_stop(Some(":1.42")).unwrap());
        assert_eq!(item.status(), "NeedsAttention");

        assert!(leave_recording_state(&item.state));
        assert_eq!(item.status(), "Passive");
        assert_eq!(item.title(), "Start Cap recording");
        assert_eq!(item.icon_pixmap(), vec![(1, 1, vec![255, 10, 20, 30])]);
        assert_eq!(entry_label(&menu), "Start recording");
        assert_eq!(menu.get_layout(MENU_ROOT, -1, Vec::new()).unwrap().0, 3);
        assert!(!leave_recording_state(&item.state));

        assert!(item.start_or_stop(Some(":1.42")).is_err());
        assert!(
            menu.handle_event(MENU_ENTRY, "clicked", Some(":1.42"))
                .is_err()
        );
        assert!(!enter_recording_state(&item.state));
        assert_eq!(receiver.len(), 1);
        assert_eq!(item.status(), "Passive");
    }

    #[test]
    fn a_control_that_never_started_also_hides_when_the_capture_ends() {
        let (item, _receiver) = item();
        assert!(leave_recording_state(&item.state));
        assert_eq!(item.status(), "Passive");
        assert_eq!(item.title(), "Start Cap recording");
    }

    #[test]
    fn a_lost_control_does_not_switch() {
        let (item, receiver) = item();
        report_unavailable(&item.state, &item.events, &receiver, item.generation);
        assert!(item.start_or_stop(Some(":1.42")).is_err());
        assert!(!enter_recording_state(&item.state));
        assert_eq!(item.status(), "Active");
    }
}
