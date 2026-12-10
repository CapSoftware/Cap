//! A long-lived StatusNotifierItem with a `com.canonical.dbusmenu` menu: Cap's
//! tray on Linux. Plasma, Ubuntu's GNOME (AppIndicator) and waybar host it.
//!
//! The item lives on its own bus connection, like the recording Stop control
//! in `linux_recording_stop`. Nothing here touches the app: menu clicks and
//! activations become [`StatusItemEvent`]s on a channel, and the app answers
//! by replacing the whole [`StatusItemState`].

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::StreamExt;
use tokio::task::JoinHandle;
use zbus::{
    Connection, Proxy,
    message::Header,
    proxy::CacheProperties,
    zvariant::{ObjectPath, OwnedValue, Value},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/StatusNotifierItem/Menu";
const MENU_ROOT: i32 = 0;
const OPERATION_TIMEOUT: Duration = Duration::from_secs(2);
/// A panel busy at login can take seconds to answer a registration.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);
const REGISTER_TRIES: u32 = 3;

/// One icon size as a StatusNotifier pixmap: ARGB32 in network byte order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusIcon {
    width: i32,
    height: i32,
    argb: Vec<u8>,
}

impl StatusIcon {
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, String> {
        if width == 0 || height == 0 || width > 512 || height > 512 {
            return Err("A tray icon must be between 1 and 512 pixels".into());
        }
        if rgba.len() != width as usize * height as usize * 4 {
            return Err("A tray icon has invalid pixel data".into());
        }
        let argb = rgba
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[3], pixel[0], pixel[1], pixel[2]])
            .collect();
        Ok(Self {
            width: width as i32,
            height: height as i32,
            argb,
        })
    }
}

/// One row of the menu. `id` is the app's own, stable across rebuilds, so a
/// click on a menu the host opened before a rebuild still means the same
/// action. Ids must be positive and unique; 0 is the root.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuRow {
    Separator {
        id: i32,
    },
    Item {
        id: i32,
        label: String,
        enabled: bool,
        /// PNG bytes, drawn beside the label.
        icon_png: Option<Vec<u8>>,
        /// Key names as dbusmenu spells them, e.g. `["Control", "Shift", "F9"]`.
        shortcut: Option<Vec<String>>,
        children: Vec<MenuRow>,
    },
}

impl MenuRow {
    fn id(&self) -> i32 {
        match self {
            Self::Separator { id } | Self::Item { id, .. } => *id,
        }
    }

    fn children(&self) -> &[MenuRow] {
        match self {
            Self::Separator { .. } => &[],
            Self::Item { children, .. } => children,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    Active,
    NeedsAttention,
}

impl ItemStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::NeedsAttention => "NeedsAttention",
        }
    }
}

/// Everything the item shows. The app builds a new one for every change.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusItemState {
    pub title: String,
    pub tooltip_title: String,
    pub tooltip_body: String,
    pub icon: Vec<StatusIcon>,
    pub status: ItemStatus,
    /// A left click opens the menu (hosts that honour it); otherwise it calls
    /// `Activate`.
    pub item_is_menu: bool,
    pub menu: Vec<MenuRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusItemEvent {
    /// `Activate`, `SecondaryActivate` or `ContextMenu` from a host.
    Activated { kind: Activation, host: String },
    /// A menu row was clicked.
    Clicked { id: i32, host: String },
    /// Whether a host shows the item now.
    HostChanged { host: TrayHost, owners: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayHost {
    /// A tray shows the item.
    Shown,
    /// A watcher runs but no tray has registered with it (yet: a panel that
    /// starts after Cap at login registers a moment later).
    NoHost,
    /// No StatusNotifier watcher at all, as on GNOME without AppIndicator.
    NoWatcher,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    Primary,
    Secondary,
    ContextMenu,
}

fn host_service(name: &str) -> bool {
    [
        "org.kde.StatusNotifierHost-",
        "org.freedesktop.StatusNotifierHost-",
    ]
    .iter()
    .any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|suffix| !suffix.is_empty())
    })
}

// GNOME hosts the item on the watcher connection. Plasma and Waybar may
// own separate host names. Bind to the unique senders before publishing.
pub(crate) async fn panel_owners(
    connection: &Connection,
    watcher: &str,
) -> zbus::Result<Vec<String>> {
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    let mut owners = vec![watcher.to_owned()];
    for name in bus
        .list_names()
        .await?
        .into_iter()
        .filter(|name| host_service(name.as_str()))
    {
        if let Ok(owner) = bus.get_name_owner(name.into()).await
            && !owners.iter().any(|known| known == owner.as_str())
        {
            owners.push(owner.to_string());
        }
    }
    Ok(owners)
}

pub async fn current_panel_owners() -> Vec<String> {
    let snapshot = async {
        let connection = Connection::session().await.ok()?;
        let bus = zbus::fdo::DBusProxy::new(&connection).await.ok()?;
        let name = zbus::names::BusName::try_from(WATCHER).ok()?;
        let owner = bus.get_name_owner(name.clone()).await.ok()?;
        let owners = panel_owners(&connection, owner.as_str()).await.ok()?;
        (bus.get_name_owner(name).await.ok()? == owner).then_some(owners)
    };
    tokio::time::timeout(OPERATION_TIMEOUT, snapshot)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

struct Shared {
    hosts: Vec<String>,
    state: StatusItemState,
    revision: u32,
}

type SharedState = Arc<Mutex<Shared>>;

fn lock(shared: &SharedState) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|error| error.into_inner())
}

struct Item {
    id: String,
    shared: SharedState,
    events: flume::Sender<StatusItemEvent>,
}

impl Item {
    fn activated(&self, kind: Activation, header: &Header<'_>) {
        if let Some(sender) = header.sender() {
            let _ = self.events.send(StatusItemEvent::Activated {
                kind,
                host: sender.to_string(),
            });
        }
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    fn activate(&self, _x: i32, _y: i32, #[zbus(header)] header: Header<'_>) {
        self.activated(Activation::Primary, &header);
    }

    fn secondary_activate(&self, _x: i32, _y: i32, #[zbus(header)] header: Header<'_>) {
        self.activated(Activation::Secondary, &header);
    }

    fn context_menu(&self, _x: i32, _y: i32, #[zbus(header)] header: Header<'_>) {
        self.activated(Activation::ContextMenu, &header);
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> String {
        self.id.clone()
    }

    #[zbus(property)]
    fn title(&self) -> String {
        lock(&self.shared).state.title.clone()
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        lock(&self.shared).state.status.as_str()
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

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        pixmaps(&lock(&self.shared).state.icon)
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
        // Hosts draw this one while the status is NeedsAttention.
        pixmaps(&lock(&self.shared).state.icon)
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        let shared = lock(&self.shared);
        (
            String::new(),
            Vec::new(),
            shared.state.tooltip_title.clone(),
            shared.state.tooltip_body.clone(),
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        lock(&self.shared).state.item_is_menu
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'_> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }
}

fn pixmaps(icons: &[StatusIcon]) -> Vec<(i32, i32, Vec<u8>)> {
    icons
        .iter()
        .map(|icon| (icon.width, icon.height, icon.argb.clone()))
        .collect()
}

type MenuProperties = HashMap<String, OwnedValue>;

/// dbusmenu reads `_` as a mnemonic marker; a literal one is doubled.
fn menu_label(label: &str) -> String {
    label.replace('_', "__")
}

fn owned(value: Value<'_>) -> Option<OwnedValue> {
    OwnedValue::try_from(value.try_clone().ok()?).ok()
}

fn row_properties(row: &MenuRow) -> MenuProperties {
    let mut properties = MenuProperties::new();
    let mut put = |name: &str, value: Value<'_>| {
        if let Some(value) = owned(value) {
            properties.insert(name.to_owned(), value);
        }
    };
    match row {
        MenuRow::Separator { .. } => put("type", Value::from("separator")),
        MenuRow::Item {
            label,
            enabled,
            icon_png,
            shortcut,
            children,
            ..
        } => {
            put("label", Value::from(menu_label(label)));
            put("enabled", Value::from(*enabled));
            put("visible", Value::from(true));
            if let Some(png) = icon_png {
                put("icon-data", Value::from(png.clone()));
            }
            if let Some(keys) = shortcut.as_ref().filter(|keys| !keys.is_empty()) {
                put("shortcut", Value::from(vec![keys.clone()]));
            }
            if !children.is_empty() {
                put("children-display", Value::from("submenu"));
            }
        }
    }
    properties
}

fn root_properties() -> MenuProperties {
    let mut properties = MenuProperties::new();
    if let Some(value) = owned(Value::from("submenu")) {
        properties.insert("children-display".to_owned(), value);
    }
    properties
}

fn find<'a>(rows: &'a [MenuRow], id: i32) -> Option<&'a MenuRow> {
    for row in rows {
        if row.id() == id {
            return Some(row);
        }
        if let Some(found) = find(row.children(), id) {
            return Some(found);
        }
    }
    None
}

fn filter_properties(mut properties: MenuProperties, names: &[String]) -> MenuProperties {
    if !names.is_empty() {
        properties.retain(|name, _| names.contains(name));
    }
    properties
}

type Layout = (i32, MenuProperties, Vec<OwnedValue>);

fn layout_children(
    rows: &[MenuRow],
    depth: i32,
    names: &[String],
) -> zbus::fdo::Result<Vec<OwnedValue>> {
    if depth == 0 {
        return Ok(Vec::new());
    }
    rows.iter()
        .map(|row| {
            let children = layout_children(row.children(), depth - 1, names)?;
            let node: Layout = (
                row.id(),
                filter_properties(row_properties(row), names),
                children,
            );
            OwnedValue::try_from(Value::from(node))
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
        })
        .collect()
}

fn layout(
    rows: &[MenuRow],
    parent_id: i32,
    depth: i32,
    names: &[String],
) -> zbus::fdo::Result<Layout> {
    let (properties, children) = if parent_id == MENU_ROOT {
        (root_properties(), rows)
    } else {
        let row = find(rows, parent_id)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("No menu row {parent_id}")))?;
        (row_properties(row), row.children())
    };
    // A negative depth means the whole tree below the parent.
    let depth = if depth < 0 { i32::MAX } else { depth };
    Ok((
        parent_id,
        filter_properties(properties, names),
        layout_children(children, depth, names)?,
    ))
}

/// A click reaches the app only for an enabled row with no children.
fn clickable(rows: &[MenuRow], id: i32) -> bool {
    matches!(
        find(rows, id),
        Some(MenuRow::Item {
            enabled: true,
            children,
            ..
        }) if children.is_empty()
    )
}

struct Menu {
    shared: SharedState,
    events: flume::Sender<StatusItemEvent>,
}

impl Menu {
    fn handle_event(&self, id: i32, event: &str, sender: Option<&str>) {
        if event != "clicked" {
            return;
        }
        let Some(host) = sender else {
            return;
        };
        if !clickable(&lock(&self.shared).state.menu, id) {
            return;
        }
        let _ = self.events.send(StatusItemEvent::Clicked {
            id,
            host: host.to_owned(),
        });
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, Layout)> {
        let shared = lock(&self.shared);
        Ok((
            shared.revision,
            layout(
                &shared.state.menu,
                parent_id,
                recursion_depth,
                &property_names,
            )?,
        ))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, MenuProperties)> {
        let shared = lock(&self.shared);
        let rows = &shared.state.menu;
        let mut out = Vec::new();
        let mut push = |id: i32| {
            if id == MENU_ROOT {
                out.push((id, filter_properties(root_properties(), &property_names)));
            } else if let Some(row) = find(rows, id) {
                out.push((id, filter_properties(row_properties(row), &property_names)));
            }
        };
        if ids.is_empty() {
            fn all(rows: &[MenuRow], ids: &mut Vec<i32>) {
                for row in rows {
                    ids.push(row.id());
                    all(row.children(), ids);
                }
            }
            let mut every = vec![MENU_ROOT];
            all(rows, &mut every);
            every.into_iter().for_each(&mut push);
        } else {
            ids.into_iter().for_each(&mut push);
        }
        out
    }

    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        let shared = lock(&self.shared);
        let properties = if id == MENU_ROOT {
            root_properties()
        } else {
            find(&shared.state.menu, id)
                .map(row_properties)
                .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("No menu row {id}")))?
        };
        properties
            .get(&name)
            .and_then(|value| value.try_clone().ok())
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("No property {name} on {id}")))
    }

    fn event(
        &self,
        id: i32,
        event_id: String,
        _data: OwnedValue,
        _timestamp: u32,
        #[zbus(header)] header: Header<'_>,
    ) {
        self.handle_event(id, &event_id, header.sender().map(|sender| sender.as_str()));
    }

    fn event_group(
        &self,
        events: Vec<(i32, String, OwnedValue, u32)>,
        #[zbus(header)] header: Header<'_>,
    ) -> Vec<i32> {
        let sender = header.sender().map(|sender| sender.as_str());
        for (id, event_id, _, _) in &events {
            self.handle_event(*id, event_id, sender);
        }
        Vec::new()
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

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

/// dbusmenu's `ItemsPropertiesUpdated`: the new properties of each row kept
/// under its id whose properties changed, and the names each such row lost.
type PropertyChanges = (Vec<(i32, MenuProperties)>, Vec<(i32, Vec<String>)>);

fn flatten<'a>(rows: &'a [MenuRow], out: &mut HashMap<i32, &'a MenuRow>) {
    for row in rows {
        out.insert(row.id(), row);
        flatten(row.children(), out);
    }
}

fn property_changes(old: &[MenuRow], new: &[MenuRow]) -> PropertyChanges {
    let (mut before, mut after) = (HashMap::new(), HashMap::new());
    flatten(old, &mut before);
    flatten(new, &mut after);
    let mut ids: Vec<i32> = after.keys().copied().collect();
    ids.sort_unstable();
    let mut updated = Vec::new();
    let mut removed = Vec::new();
    for id in ids {
        let Some(old) = before.get(&id) else {
            continue;
        };
        let (old, new) = (row_properties(old), row_properties(after[&id]));
        if old == new {
            continue;
        }
        let mut gone: Vec<String> = old
            .keys()
            .filter(|name| !new.contains_key(*name))
            .cloned()
            .collect();
        gone.sort();
        if !gone.is_empty() {
            removed.push((id, gone));
        }
        updated.push((id, new));
    }
    (updated, removed)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Changes {
    title: bool,
    icon: bool,
    tooltip: bool,
    status: bool,
    menu: bool,
}

impl Changes {
    fn between(old: &StatusItemState, new: &StatusItemState) -> Self {
        Self {
            title: old.title != new.title,
            icon: old.icon != new.icon,
            tooltip: old.tooltip_title != new.tooltip_title || old.tooltip_body != new.tooltip_body,
            status: old.status != new.status,
            menu: old.menu != new.menu || old.item_is_menu != new.item_is_menu,
        }
    }
}

pub struct StatusItem {
    connection: Connection,
    shared: SharedState,
    events: flume::Receiver<StatusItemEvent>,
    watch: Option<JoinHandle<()>>,
}

impl StatusItem {
    /// Serves the item on a new session bus connection and registers it with
    /// the StatusNotifier watcher, now and whenever a watcher appears later.
    /// No watcher is not an error: the item waits for one and says so with
    /// `HostChanged`.
    pub async fn open(id: &str, state: StatusItemState) -> Result<Self, String> {
        let (sender, receiver) = flume::unbounded();
        let shared = Arc::new(Mutex::new(Shared {
            state,
            revision: 1,
            hosts: Vec::new(),
        }));
        let item = Item {
            id: id.to_owned(),
            shared: shared.clone(),
            events: sender.clone(),
        };
        let menu = Menu {
            shared: shared.clone(),
            events: sender.clone(),
        };
        let builder = zbus::connection::Builder::session()
            .and_then(|builder| builder.serve_at(ITEM_PATH, item))
            .and_then(|builder| builder.serve_at(MENU_PATH, menu))
            .map_err(|error| format!("Could not prepare the tray: {error}"))?;
        let connection = tokio::time::timeout(OPERATION_TIMEOUT, builder.build())
            .await
            .map_err(|_| "Connecting the tray to the session bus timed out".to_string())?
            .map_err(|error| format!("Could not connect the tray to the session bus: {error}"))?;
        let watch = tokio::spawn(watch_hosts(connection.clone(), sender, shared.clone()));
        Ok(Self {
            connection,
            shared,
            events: receiver,
            watch: Some(watch),
        })
    }

    pub fn has_registered_host(&self, sender: &str) -> bool {
        lock(&self.shared).hosts.iter().any(|host| host == sender)
    }

    pub fn events(&self) -> flume::Receiver<StatusItemEvent> {
        self.events.clone()
    }

    /// Replaces what the item shows and tells the host what changed.
    pub async fn update(&self, state: StatusItemState) -> Result<(), String> {
        let (changes, revision, properties) = {
            let mut shared = lock(&self.shared);
            let changes = Changes::between(&shared.state, &state);
            let properties = property_changes(&shared.state.menu, &state.menu);
            if changes.menu {
                shared.revision = shared.revision.wrapping_add(1);
            }
            let status = state.status;
            shared.state = state;
            (changes, (shared.revision, status), properties)
        };
        self.announce(changes, revision.0, revision.1, properties)
            .await
    }

    async fn announce(
        &self,
        changes: Changes,
        revision: u32,
        status: ItemStatus,
        properties: PropertyChanges,
    ) -> Result<(), String> {
        let emit = |interface: &'static str, path: &'static str, name: &'static str| {
            let connection = self.connection.clone();
            async move {
                connection
                    .emit_signal(None::<zbus::names::BusName<'_>>, path, interface, name, &())
                    .await
            }
        };
        let result = async {
            if changes.title {
                emit(ITEM_INTERFACE, ITEM_PATH, "NewTitle").await?;
            }
            if changes.icon {
                emit(ITEM_INTERFACE, ITEM_PATH, "NewIcon").await?;
                emit(ITEM_INTERFACE, ITEM_PATH, "NewAttentionIcon").await?;
            }
            if changes.tooltip {
                emit(ITEM_INTERFACE, ITEM_PATH, "NewToolTip").await?;
            }
            if changes.status {
                self.connection
                    .emit_signal(
                        None::<zbus::names::BusName<'_>>,
                        ITEM_PATH,
                        ITEM_INTERFACE,
                        "NewStatus",
                        &(status.as_str(),),
                    )
                    .await?;
            }
            // GNOME's AppIndicator keeps a row it already has when the
            // layout changes, so a row whose label changed under the same id
            // (Pause to Resume, a mode's check mark) is told directly.
            if !properties.0.is_empty() || !properties.1.is_empty() {
                self.connection
                    .emit_signal(
                        None::<zbus::names::BusName<'_>>,
                        MENU_PATH,
                        MENU_INTERFACE,
                        "ItemsPropertiesUpdated",
                        &properties,
                    )
                    .await?;
            }
            if changes.menu {
                self.connection
                    .emit_signal(
                        None::<zbus::names::BusName<'_>>,
                        MENU_PATH,
                        MENU_INTERFACE,
                        "LayoutUpdated",
                        &(revision, MENU_ROOT),
                    )
                    .await?;
            }
            Ok::<_, zbus::Error>(())
        };
        tokio::time::timeout(OPERATION_TIMEOUT, result)
            .await
            .map_err(|_| "Updating the tray timed out".to_string())?
            .map_err(|error| format!("Could not update the tray: {error}"))
    }

    /// Leaves the bus, then waits (at most a second) until the watcher no
    /// longer lists the item, so a tray has dropped the icon before anything
    /// that follows registers its own.
    pub async fn close(mut self) -> Result<(), String> {
        if let Some(watch) = self.watch.take() {
            watch.abort();
        }
        let name = self.connection.unique_name().map(|name| name.to_string());
        tokio::time::timeout(OPERATION_TIMEOUT, self.connection.clone().close())
            .await
            .map_err(|_| "Closing the tray timed out".to_string())?
            .map_err(|error| format!("Could not close the tray: {error}"))?;
        if let Some(name) = name {
            let _ = tokio::time::timeout(UNLIST_TIMEOUT, wait_unlisted(&name)).await;
        }
        Ok(())
    }
}

const UNLIST_TIMEOUT: Duration = Duration::from_secs(1);

/// Returns once no item the watcher lists belongs to `name`, or no watcher
/// answers.
async fn wait_unlisted(name: &str) {
    let Ok(connection) = Connection::session().await else {
        return;
    };
    let Ok(watcher) = watcher_proxy(&connection).await else {
        return;
    };
    loop {
        let Ok(items) = watcher
            .get_property::<Vec<String>>("RegisteredStatusNotifierItems")
            .await
        else {
            return;
        };
        if !items.iter().any(|item| listed_for(item, name)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits, at most a second, until no item the watcher lists has the
/// StatusNotifierItem Id `id`, or no watcher answers. Closing an item's
/// connection returns before the watcher drops it, and an item that has left
/// the bus no longer answers for its Id, so an entry that does not answer
/// counts as still listed.
pub async fn wait_until_unlisted(id: &str) {
    let _ = tokio::time::timeout(UNLIST_TIMEOUT, async {
        let Ok(connection) = Connection::session().await else {
            return;
        };
        let Ok(watcher) = watcher_proxy(&connection).await else {
            return;
        };
        loop {
            let Ok(items) = watcher
                .get_property::<Vec<String>>("RegisteredStatusNotifierItems")
                .await
            else {
                return;
            };
            let mut listed = false;
            for item in &items {
                match listed_item_id(&connection, item).await.as_deref() {
                    Some(listed_id) if listed_id != id => {}
                    _ => {
                        listed = true;
                        break;
                    }
                }
            }
            if !listed {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
}

async fn listed_item_id(connection: &Connection, item: &str) -> Option<String> {
    let (name, path) = match item.split_once('@') {
        Some((name, path)) => (name.to_owned(), path.to_owned()),
        None => {
            let at = item.find('/')?;
            (item[..at].to_owned(), item[at..].to_owned())
        }
    };
    let proxy = zbus::proxy::Builder::<Proxy<'_>>::new(connection)
        .destination(name)
        .ok()?
        .path(path)
        .ok()?
        .interface(ITEM_INTERFACE)
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    tokio::time::timeout(
        Duration::from_millis(500),
        proxy.get_property::<String>("Id"),
    )
    .await
    .ok()?
    .ok()
}

/// Watchers list an item as "<bus name>/<path>" or "<bus name>@<path>".
fn listed_for(item: &str, name: &str) -> bool {
    item.strip_prefix(name)
        .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('@'))
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.abort();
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

/// Registers with the current watcher and reports whether a host shows it.
async fn register(connection: &Connection, shared: &SharedState) -> zbus::Result<bool> {
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    let name = zbus::names::BusName::try_from(WATCHER)?;
    let owner = bus.get_name_owner(name.clone()).await?;
    let hosts = panel_owners(connection, owner.as_str()).await?;
    let watcher = watcher_proxy(connection).await?;
    watcher
        .call::<_, _, ()>("RegisterStatusNotifierItem", &ITEM_PATH)
        .await?;
    let shown = watcher
        .get_property::<bool>("IsStatusNotifierHostRegistered")
        .await?;
    if bus.get_name_owner(name).await? != owner {
        return Ok(false);
    }
    if shown {
        lock(shared).hosts = hosts;
    }
    Ok(shown)
}

/// Follows the watcher for the item's life: registers when one appears
/// (a panel or extension started after Cap, or restarted), and reports when
/// a host starts showing the item or none can.
async fn watch_hosts(
    connection: Connection,
    events: flume::Sender<StatusItemEvent>,
    shared: SharedState,
) {
    let report = |host: TrayHost| {
        if host != TrayHost::Shown {
            lock(&shared).hosts.clear();
        }
        let owners = lock(&shared).hosts.clone();
        let _ = events.send(StatusItemEvent::HostChanged { host, owners });
    };
    let dbus = match zbus::fdo::DBusProxy::new(&connection).await {
        Ok(dbus) => dbus,
        Err(error) => {
            tracing::warn!("tray cannot follow the StatusNotifier watcher: {error}");
            report(TrayHost::NoWatcher);
            return;
        }
    };
    let owners = match dbus.receive_name_owner_changed().await {
        Ok(owners) => owners,
        Err(error) => {
            tracing::warn!("tray cannot follow the StatusNotifier watcher: {error}");
            report(TrayHost::NoWatcher);
            return;
        }
    };
    let hosts = match watcher_proxy(&connection).await {
        Ok(watcher) => watcher
            .receive_signal("StatusNotifierHostRegistered")
            .await
            .ok(),
        Err(_) => None,
    };
    futures::pin_mut!(owners);
    let mut hosts = hosts.map(|stream| stream.boxed());

    // Registers and says what came of it; a failed registration is "no
    // watcher" only when the watcher's name has no owner. A registration
    // that times out is tried again: the watcher may well have taken it.
    let attempt = |connection: Connection| {
        let shared = shared.clone();
        let dbus = dbus.clone();
        async move {
            for _ in 0..REGISTER_TRIES {
                match tokio::time::timeout(REGISTER_TIMEOUT, register(&connection, &shared)).await {
                    Ok(Ok(true)) => return TrayHost::Shown,
                    Ok(Ok(false)) => return TrayHost::NoHost,
                    Ok(Err(error)) => {
                        tracing::info!("no StatusNotifier watcher yet: {error}");
                        let owned = match zbus::names::BusName::try_from(WATCHER) {
                            Ok(name) => dbus.name_has_owner(name).await.unwrap_or(false),
                            Err(_) => false,
                        };
                        return if owned {
                            TrayHost::NoHost
                        } else {
                            TrayHost::NoWatcher
                        };
                    }
                    Err(_) => tracing::warn!("registering the tray timed out; trying again"),
                }
            }
            TrayHost::NoHost
        }
    };
    report(attempt(connection.clone()).await);

    loop {
        tokio::select! {
            changed = owners.next() => {
                let Some(changed) = changed else { break };
                let Ok(args) = changed.args() else { continue };
                if args.name().as_str() != WATCHER {
                    if host_service(args.name().as_str()) {
                        report(attempt(connection.clone()).await);
                    }
                    continue;
                }
                if args.new_owner().is_none() {
                    report(TrayHost::NoWatcher);
                    continue;
                }
                // A new watcher has its own host signal; follow that one.
                hosts = match watcher_proxy(&connection).await {
                    Ok(watcher) => watcher.receive_signal("StatusNotifierHostRegistered").await.ok().map(|stream| stream.boxed()),
                    Err(_) => None,
                };
                report(attempt(connection.clone()).await);
            }
            Some(_) = async {
                match hosts.as_mut() {
                    Some(stream) => stream.next().await,
                    None => std::future::pending().await,
                }
            } => {
                report(attempt(connection.clone()).await);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i32, label: &str) -> MenuRow {
        MenuRow::Item {
            id,
            label: label.into(),
            enabled: true,
            icon_png: None,
            shortcut: None,
            children: Vec::new(),
        }
    }

    fn state(menu: Vec<MenuRow>) -> StatusItemState {
        StatusItemState {
            title: "Cap".into(),
            tooltip_title: "Cap".into(),
            tooltip_body: String::new(),
            icon: vec![StatusIcon::from_rgba(1, 1, &[1, 2, 3, 4]).unwrap()],
            status: ItemStatus::Active,
            item_is_menu: true,
            menu,
        }
    }

    fn menu_for(rows: Vec<MenuRow>) -> (Menu, flume::Receiver<StatusItemEvent>) {
        let (events, receiver) = flume::unbounded();
        (
            Menu {
                shared: Arc::new(Mutex::new(Shared {
                    hosts: Vec::new(),
                    state: state(rows),
                    revision: 7,
                })),
                events,
            },
            receiver,
        )
    }

    fn node(value: &OwnedValue) -> Layout {
        Layout::try_from(Value::from(value.try_clone().unwrap())).unwrap()
    }

    fn label_of(properties: &MenuProperties) -> String {
        String::try_from(properties["label"].try_clone().unwrap()).unwrap()
    }

    #[test]
    fn icons_are_network_order_argb_of_any_size() {
        let icon = StatusIcon::from_rgba(2, 1, &[10, 20, 30, 40, 50, 60, 70, 80]).unwrap();
        assert_eq!(icon.argb, [40, 10, 20, 30, 80, 50, 60, 70]);
        assert!(StatusIcon::from_rgba(0, 0, &[]).is_err());
        assert!(StatusIcon::from_rgba(1, 1, &[0; 3]).is_err());
        assert!(StatusIcon::from_rgba(513, 1, &[0; 513 * 4]).is_err());
    }

    #[test]
    fn the_layout_nests_submenus_and_honours_depth() {
        let rows = vec![
            item(1, "Open main window"),
            MenuRow::Separator { id: 2 },
            MenuRow::Item {
                id: 3,
                label: "Select mode".into(),
                enabled: true,
                icon_png: None,
                shortcut: None,
                children: vec![item(4, "Studio"), item(5, "Instant")],
            },
        ];
        let (menu, _) = menu_for(rows);
        let (revision, (root, properties, children)) =
            menu.get_layout(MENU_ROOT, -1, Vec::new()).unwrap();
        assert_eq!((revision, root, children.len()), (7, MENU_ROOT, 3));
        assert!(properties.contains_key("children-display"));
        assert_eq!(children[0].value_signature().to_string(), "(ia{sv}av)");

        let (_, (_, _, shallow)) = menu.get_layout(MENU_ROOT, 1, Vec::new()).unwrap();
        let submenu = node(&shallow[2]);
        assert!(submenu.2.is_empty());

        let (_, (id, properties, children)) = menu.get_layout(3, -1, Vec::new()).unwrap();
        assert_eq!((id, children.len()), (3, 2));
        assert_eq!(label_of(&properties), "Select mode");
        let studio = node(&children[0]);
        assert_eq!((studio.0, label_of(&studio.1)), (4, "Studio".into()));
        assert!(menu.get_layout(99, -1, Vec::new()).is_err());
    }

    #[test]
    fn rows_carry_icons_shortcuts_and_literal_underscores() {
        let row = MenuRow::Item {
            id: 9,
            label: "my_file".into(),
            enabled: false,
            icon_png: Some(vec![137, 80]),
            shortcut: Some(vec!["Control".into(), "Shift".into(), "F9".into()]),
            children: Vec::new(),
        };
        let properties = row_properties(&row);
        assert_eq!(label_of(&properties), "my__file");
        assert!(!bool::try_from(properties["enabled"].try_clone().unwrap()).unwrap());
        assert_eq!(properties["icon-data"].value_signature().to_string(), "ay");
        assert_eq!(properties["shortcut"].value_signature().to_string(), "aas");
        assert!(!properties.contains_key("children-display"));
        let separator = row_properties(&MenuRow::Separator { id: 2 });
        assert_eq!(
            String::try_from(separator["type"].try_clone().unwrap()).unwrap(),
            "separator"
        );
    }

    #[test]
    fn status_notifier_host_names_distinguish_panels_from_items() {
        assert!(host_service("org.kde.StatusNotifierHost-42"));
        assert!(host_service("org.kde.StatusNotifierHost-42-0"));
        assert!(host_service("org.freedesktop.StatusNotifierHost-42"));
        for name in [
            ":1.42",
            WATCHER,
            "org.kde.StatusNotifierHost-",
            "org.kde.StatusNotifierItem-42",
            "other.org.kde.StatusNotifierHost-42",
        ] {
            assert!(!host_service(name));
        }
    }

    #[test]
    fn only_enabled_leaf_rows_reach_the_app() {
        let rows = vec![
            item(1, "Open main window"),
            MenuRow::Item {
                id: 2,
                label: "Cap v0.7.0".into(),
                enabled: false,
                icon_png: None,
                shortcut: None,
                children: Vec::new(),
            },
            MenuRow::Item {
                id: 3,
                label: "Select mode".into(),
                enabled: true,
                icon_png: None,
                shortcut: None,
                children: vec![item(4, "Studio")],
            },
            MenuRow::Separator { id: 5 },
        ];
        let (menu, receiver) = menu_for(rows);
        for id in [2, 3, 5, 99, MENU_ROOT] {
            menu.handle_event(id, "clicked", Some(":1.42"));
        }
        menu.handle_event(1, "hovered", Some(":1.42"));
        menu.handle_event(1, "clicked", None);
        assert!(receiver.is_empty());
        menu.handle_event(1, "clicked", Some(":1.42"));
        menu.handle_event(4, "clicked", Some(":1.42"));
        assert_eq!(
            receiver.drain().collect::<Vec<_>>(),
            [
                StatusItemEvent::Clicked {
                    id: 1,
                    host: ":1.42".into()
                },
                StatusItemEvent::Clicked {
                    id: 4,
                    host: ":1.42".into()
                },
            ]
        );
    }

    #[test]
    fn group_properties_cover_every_row_when_asked_for_none() {
        let (menu, _) = menu_for(vec![item(1, "a"), item(2, "b")]);
        let ids: Vec<i32> = menu
            .get_group_properties(Vec::new(), Vec::new())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, [MENU_ROOT, 1, 2]);
        let only = menu.get_group_properties(vec![2, 77], vec!["label".into()]);
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].1.keys().collect::<Vec<_>>(), ["label"]);
        assert!(menu.get_property(1, "label".into()).is_ok());
        assert!(menu.get_property(1, "nope".into()).is_err());
    }

    #[test]
    fn a_relabelled_row_is_sent_as_a_property_change() {
        let before = vec![item(1, "Stop recording"), item(2, "Pause recording")];
        let after = vec![item(1, "Stop recording"), item(2, "Resume recording")];
        let (updated, removed) = property_changes(&before, &after);
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].0, 2);
        assert_eq!(label_of(&updated[0].1), "Resume recording");
        assert!(removed.is_empty());
        let with_icon = vec![
            item(1, "Stop recording"),
            MenuRow::Item {
                id: 2,
                label: "Resume recording".into(),
                enabled: true,
                icon_png: Some(vec![1]),
                shortcut: None,
                children: Vec::new(),
            },
        ];
        let (_, removed) = property_changes(&with_icon, &after);
        assert_eq!(removed, vec![(2, vec!["icon-data".to_owned()])]);
        let (updated, removed) = property_changes(&after, &after);
        assert!(updated.is_empty() && removed.is_empty());
        // A row that is new is part of the layout, not a property change.
        let (updated, _) = property_changes(&after[..1], &after);
        assert!(updated.is_empty());
    }

    #[test]
    fn a_listed_item_is_matched_to_its_own_bus_name_only() {
        assert!(listed_for(":1.64/StatusNotifierItem", ":1.64"));
        assert!(listed_for(":1.64@/StatusNotifierItem", ":1.64"));
        assert!(!listed_for(":1.640/StatusNotifierItem", ":1.64"));
        assert!(!listed_for(":1.65/StatusNotifierItem", ":1.64"));
    }

    #[test]
    fn only_a_changed_menu_moves_the_layout_revision() {
        let before = state(vec![item(1, "a")]);
        let mut after = before.clone();
        after.tooltip_body = "Recording".into();
        assert_eq!(
            Changes::between(&before, &after),
            Changes {
                tooltip: true,
                ..Changes::default()
            }
        );
        after.menu = vec![item(1, "b")];
        after.status = ItemStatus::NeedsAttention;
        let changes = Changes::between(&before, &after);
        assert!(changes.menu && changes.status && !changes.icon);
    }
}
