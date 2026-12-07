use std::collections::HashMap;

use gpui::{App, Global};
use tray_icon::{
    Icon, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{
        self, CheckMenuItem, IconMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem,
        PredefinedMenuItem, Submenu,
    },
};

use super::{
    Entry, PreviousItem, TrayItem, current_menu_entries, handle_item, scan_previous, stop_recording,
};
use crate::{i18n::tr, main_window::Mode};

const TRAY_ID: &str = "cap-gpui-tray";
const DEFAULT_ICON: &[u8] = include_bytes!("../../assets/tray/tray-default-icon.png");
const STOP_ICON: &[u8] = include_bytes!("../../assets/tray/tray-stop-icon.png");

enum Event {
    Menu(MenuId),
    Click,
}

struct NativeMenu {
    menu: Menu,
    actions: HashMap<MenuId, TrayItem>,
}

struct Tray {
    icon: TrayIcon,
    native_menu: NativeMenu,
    mode: Mode,
    previous: Vec<PreviousItem>,
    recording: bool,
    /// A Notes meeting is recording: the icon shows it, as for Studio.
    notes_recording: bool,
    previous_generation: u64,
    /// The next meeting, shown in the tooltip the way macOS shows it beside
    /// the menu bar icon.
    meeting_title: Option<String>,
}

impl Global for Tray {}

pub fn init(cx: &mut App) {
    if cx.has_global::<Tray>() {
        return;
    }

    let mode = Mode::from_store();
    let entries = current_menu_entries(cx, mode);
    let tray = match create_tray(mode, &entries) {
        Ok(tray) => tray,
        Err(error) => {
            tracing::error!("failed to create the Windows tray: {error:#}");
            return;
        }
    };
    let (tx, rx) = flume::unbounded();
    let menu_tx = tx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        crate::screenshot_wiring::note_click_keys();
        let _ = menu_tx.send(Event::Menu(event.id));
    }));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if activates_tray(&event) {
            let _ = tx.send(Event::Click);
        }
    }));
    cx.set_global(tray);

    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv_async().await {
            cx.update(|cx| {
                if !cx.has_global::<Tray>() {
                    return;
                }
                match event {
                    Event::Menu(id) => {
                        let item = cx.global::<Tray>().native_menu.actions.get(&id).cloned();
                        if let Some(item) = item {
                            handle_item(item, cx);
                        }
                    }
                    Event::Click => {
                        if cx.global::<Tray>().recording {
                            stop_recording(cx);
                        }
                    }
                }
            });
        }
    })
    .detach();

    refresh_previous(cx);
}

fn create_tray(mode: Mode, entries: &[Entry]) -> anyhow::Result<Tray> {
    let native_menu = build_native_menu(entries)?;
    let icon = TrayIconBuilder::new()
        .with_id(TRAY_ID)
        .with_tooltip("Cap")
        .with_icon(decode_tray_icon(DEFAULT_ICON)?)
        .with_menu(Box::new(native_menu.menu.clone()))
        .build()?;

    Ok(Tray {
        icon,
        native_menu,
        mode,
        previous: Vec::new(),
        recording: false,
        notes_recording: false,
        previous_generation: 0,
        meeting_title: None,
    })
}

fn activates_tray(event: &TrayIconEvent) -> bool {
    matches!(
        event,
        TrayIconEvent::Click {
            id,
            button_state: MouseButtonState::Up,
            ..
        } if id.as_ref() == TRAY_ID
    )
}

fn decode_tray_icon(bytes: &[u8]) -> anyhow::Result<Icon> {
    let image = image::load_from_memory(bytes)?.into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

fn decode_menu_icon(bytes: &[u8]) -> anyhow::Result<menu::Icon> {
    let image = image::load_from_memory(bytes)?.into_rgba8();
    let (width, height) = image.dimensions();
    Ok(menu::Icon::from_rgba(image.into_raw(), width, height)?)
}

fn menu_text(title: &str) -> String {
    title.replace('&', "&&")
}

fn build_native_menu(entries: &[Entry]) -> anyhow::Result<NativeMenu> {
    let menu = Menu::new();
    let mut actions = HashMap::new();
    for entry in entries {
        let item = build_native_item(entry, &mut actions)?;
        menu.append(item.as_ref())?;
    }
    // One menu item per entry, so an entry's index is its item's position.
    for (position, entry) in entries.iter().enumerate() {
        if matches!(entry, Entry::SectionHeader { .. }) {
            embolden(&menu, position as u32);
        }
    }
    Ok(NativeMenu { menu, actions })
}

/// A section header is a disabled row, which Windows draws in its grey text
/// colour. Marked as a default item it is drawn bold too, so it reads as a
/// heading; it stays disabled, so it never highlights or runs anything.
fn embolden(menu: &Menu, position: u32) {
    use tray_icon::menu::ContextMenu as _;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MENUITEMINFOW, MFS_DEFAULT, MFS_DISABLED, MIIM_STATE, SetMenuItemInfoW,
    };

    // SAFETY: the handle is the live popup menu `menu` owns, the struct is
    // zeroed apart from its size, mask and state, and only the state is set.
    let set = unsafe {
        let mut info: MENUITEMINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
        info.fMask = MIIM_STATE;
        info.fState = MFS_DISABLED | MFS_DEFAULT;
        SetMenuItemInfoW(menu.hpopupmenu() as _, position, 1, &info)
    };
    if set == 0 {
        tracing::warn!(position, "could not draw a tray section header bold");
    }
}

fn build_native_item(
    entry: &Entry,
    actions: &mut HashMap<MenuId, TrayItem>,
) -> anyhow::Result<Box<dyn IsMenuItem>> {
    match entry {
        Entry::Separator => Ok(Box::new(PredefinedMenuItem::separator())),
        Entry::ModePicker { mode } => build_native_item(&super::mode_submenu(*mode), actions),
        Entry::Item {
            title,
            item,
            enabled,
            icon,
            accelerator,
            ..
        } => {
            let icon = icon
                .as_deref()
                .and_then(|bytes| match decode_menu_icon(bytes) {
                    Ok(icon) => Some(icon),
                    Err(error) => {
                        tracing::warn!("failed to load a Windows tray thumbnail: {error:#}");
                        None
                    }
                });
            let enabled = *enabled && item.is_some();
            let accelerator = accelerator.map(|accelerator| {
                menu::accelerator::Accelerator::new(Some(accelerator.modifiers), accelerator.code)
            });
            let native_item: Box<dyn IsMenuItem> = match icon {
                _ if *item == Some(TrayItem::StreamingMode) => Box::new(CheckMenuItem::new(
                    menu_text(title),
                    enabled,
                    crate::streaming_mode::enabled(),
                    accelerator,
                )),
                Some(icon) => Box::new(IconMenuItem::new(
                    menu_text(title),
                    enabled,
                    Some(icon),
                    accelerator,
                )),
                None => Box::new(MenuItem::new(menu_text(title), enabled, accelerator)),
            };
            if enabled && let Some(item) = item {
                let _ = actions.insert(native_item.id().clone(), item.clone());
            }
            Ok(native_item)
        }
        Entry::SectionHeader { title } => {
            Ok(Box::new(MenuItem::new(menu_text(title), false, None)))
        }
        Entry::Submenu {
            title,
            enabled,
            items,
            ..
        } => {
            let submenu = Submenu::new(menu_text(title), *enabled);
            for entry in items {
                let item = build_native_item(entry, actions)?;
                submenu.append(item.as_ref())?;
            }
            Ok(Box::new(submenu))
        }
    }
}

pub fn set_recording(recording: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.recording = recording;
    if recording {
        tray.icon.set_menu(None);
    } else {
        tray.icon
            .set_menu(Some(Box::new(tray.native_menu.menu.clone())));
    }
    apply_icon(tray);
    apply_tooltip(tray);
}

/// Shows a Notes recording on the icon and tooltip (the menu stays).
pub fn set_notes_recording(on: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() || cx.global::<Tray>().notes_recording == on {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.notes_recording = on;
    apply_icon(tray);
    apply_tooltip(tray);
}

fn apply_icon(tray: &Tray) {
    let recording = tray.recording || tray.notes_recording;
    let bytes = if recording { STOP_ICON } else { DEFAULT_ICON };
    tracing::info!(recording, "tray icon set");
    match decode_tray_icon(bytes) {
        Ok(icon) => {
            if let Err(error) = tray.icon.set_icon(Some(icon)) {
                tracing::warn!("failed to update the Windows tray icon: {error}");
            }
        }
        Err(error) => tracing::warn!("failed to decode the Windows tray icon: {error:#}"),
    }
}

fn apply_tooltip(tray: &Tray) {
    let tooltip = match (&tray.meeting_title, tray.recording || tray.notes_recording) {
        (_, true) => tr::tray::tooltip_recording().to_string(),
        (Some(title), false) => format!("Cap · {title}"),
        (None, false) => "Cap".to_string(),
    };
    if let Err(error) = tray.icon.set_tooltip(Some(tooltip)) {
        tracing::warn!("failed to update the Windows tray tooltip: {error}");
    }
}

/// The next meeting ("Standup in 5 min"), or none.
pub fn set_meeting_title(title: Option<&str>, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    if tray.meeting_title.as_deref() == title {
        return;
    }
    tray.meeting_title = title.map(str::to_owned);
    apply_tooltip(tray);
}

pub fn mode_changed(mode: Mode, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    cx.global_mut::<Tray>().mode = mode;
    refresh_menu(cx);
}

pub fn refresh_previous(cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.previous_generation = tray.previous_generation.wrapping_add(1);
    let generation = tray.previous_generation;
    cx.spawn(async move |cx| {
        let (previous, recent) = cx
            .background_executor()
            .spawn(async { (scan_previous(true), super::screenshots::scan_recent()) })
            .await;
        cx.update(|cx| {
            if !cx.has_global::<Tray>() || cx.global::<Tray>().previous_generation != generation {
                return;
            }
            cx.global_mut::<Tray>().previous = previous;
            super::screenshots::set_recent(recent, cx);
            refresh_menu(cx);
        });
    })
    .detach();
}

pub fn previous_items(cx: &App) -> Vec<PreviousItem> {
    if !cx.has_global::<Tray>() {
        return Vec::new();
    }
    cx.global::<Tray>().previous.clone()
}

pub fn menu_snapshot(cx: &App) -> Vec<Entry> {
    if !cx.has_global::<Tray>() {
        return Vec::new();
    }
    let tray = cx.global::<Tray>();
    current_menu_entries(cx, tray.mode)
}

pub fn refresh_menu(cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let entries = menu_snapshot(cx);
    let native_menu = match build_native_menu(&entries) {
        Ok(menu) => menu,
        Err(error) => {
            tracing::warn!("failed to rebuild the Windows tray menu: {error:#}");
            return;
        }
    };
    let tray = cx.global_mut::<Tray>();
    if !tray.recording {
        tray.icon.set_menu(Some(Box::new(native_menu.menu.clone())));
    }
    tray.native_menu = native_menu;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::{MouseButton, Rect};

    #[test]
    fn menu_titles_preserve_literal_ampersands() {
        assert_eq!(
            menu_text("Research & Development"),
            "Research && Development"
        );
        assert_eq!(menu_text("Studio"), "Studio");
    }

    #[test]
    fn recording_stop_uses_one_click_event_for_this_tray() {
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            let event = |id: &str, button_state| TrayIconEvent::Click {
                id: id.into(),
                position: Default::default(),
                rect: Rect::default(),
                button,
                button_state,
            };
            assert!(activates_tray(&event(TRAY_ID, MouseButtonState::Up)));
            assert!(!activates_tray(&event(TRAY_ID, MouseButtonState::Down)));
            assert!(!activates_tray(&event(
                "another-tray",
                MouseButtonState::Up
            )));
        }
        assert!(!activates_tray(&TrayIconEvent::DoubleClick {
            id: TRAY_ID.into(),
            position: Default::default(),
            rect: Rect::default(),
            button: MouseButton::Left,
        }));
    }
}
