use std::collections::HashMap;

use gpui::{App, Global};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{
        self, CheckMenuItem, IconMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem,
        PredefinedMenuItem, Submenu,
    },
};

use super::{
    Entry, IconState, PreviousItem, TrayItem, current_menu_entries, handle_item, icon_state,
    scan_previous, tooltip,
};
use crate::main_window::Mode;

const TRAY_ID: &str = "cap-gpui-tray";
const DEFAULT_ICON: &[u8] = include_bytes!("../../assets/tray/tray-default-icon.png");
const RECORDING_ICON: &[u8] = include_bytes!("../../assets/tray/tray-icon-windows-recording.png");
const PAUSED_ICON: &[u8] = include_bytes!("../../assets/tray/tray-icon-windows-paused.png");

fn icon_png(state: IconState) -> &'static [u8] {
    match state {
        IconState::Idle => DEFAULT_ICON,
        IconState::Recording => RECORDING_ICON,
        IconState::Paused => PAUSED_ICON,
    }
}

struct NativeMenu {
    menu: Menu,
    actions: HashMap<MenuId, TrayItem>,
}

struct Tray {
    /// None while Settings hides the icon. Explorer re-adds every registered
    /// icon when it restarts, so a hidden icon must not exist at all.
    icon: Option<TrayIcon>,
    native_menu: NativeMenu,
    mode: Mode,
    previous: Vec<PreviousItem>,
    recording: bool,
    paused: bool,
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
    let (tx, rx) = flume::unbounded::<MenuId>();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        crate::screenshot_wiring::note_click_keys();
        let _ = tx.send(event.id);
    }));
    cx.set_global(tray);
    set_visible(
        !crate::store::GeneralSettings::load().hide_menu_bar_icon,
        cx,
    );

    cx.spawn(async move |cx| {
        while let Ok(id) = rx.recv_async().await {
            cx.update(|cx| {
                if !cx.has_global::<Tray>() {
                    return;
                }
                let item = cx.global::<Tray>().native_menu.actions.get(&id).cloned();
                if let Some(item) = item {
                    handle_item(item, cx);
                }
            });
        }
    })
    .detach();

    refresh_previous(cx);
}

fn create_tray(mode: Mode, entries: &[Entry]) -> anyhow::Result<Tray> {
    let native_menu = build_native_menu(entries)?;
    Ok(Tray {
        icon: None,
        native_menu,
        mode,
        previous: Vec::new(),
        recording: false,
        paused: false,
        notes_recording: false,
        previous_generation: 0,
        meeting_title: None,
    })
}

fn build_icon(tray: &Tray) -> anyhow::Result<TrayIcon> {
    let state = icon_state(tray.recording, tray.paused, tray.notes_recording);
    Ok(TrayIconBuilder::new()
        .with_id(TRAY_ID)
        .with_icon(decode_tray_icon(icon_png(state))?)
        .with_tooltip(tooltip_text(tray))
        .with_menu(Box::new(tray.native_menu.menu.clone()))
        .build()?)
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
    if !recording {
        tray.paused = false;
    }
    apply_icon(tray);
    apply_tooltip(tray);
    refresh_menu(cx);
}

pub fn set_visible(visible: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    if !visible {
        if tray.icon.take().is_some() {
            tracing::info!("tray icon removed");
        }
        return;
    }
    if tray.icon.is_some() {
        return;
    }
    match build_icon(tray) {
        Ok(icon) => {
            tray.icon = Some(icon);
            let state = icon_state(tray.recording, tray.paused, tray.notes_recording);
            tracing::info!(?state, "tray icon created");
        }
        Err(error) => tracing::error!("failed to create the Windows tray: {error:#}"),
    }
}

pub fn set_paused(paused: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() || cx.global::<Tray>().paused == paused {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.paused = paused;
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
    let Some(tray_icon) = &tray.icon else {
        return;
    };
    let state = icon_state(tray.recording, tray.paused, tray.notes_recording);
    tracing::info!(?state, "tray icon set");
    match decode_tray_icon(icon_png(state)) {
        Ok(icon) => {
            if let Err(error) = tray_icon.set_icon(Some(icon)) {
                tracing::warn!("failed to update the Windows tray icon: {error}");
            }
        }
        Err(error) => tracing::warn!("failed to decode the Windows tray icon: {error:#}"),
    }
}

fn tooltip_text(tray: &Tray) -> String {
    let state = icon_state(tray.recording, tray.paused, tray.notes_recording);
    tooltip(tray.mode, state, tray.meeting_title.as_deref())
}

fn apply_tooltip(tray: &Tray) {
    let Some(tray_icon) = &tray.icon else {
        return;
    };
    if let Err(error) = tray_icon.set_tooltip(Some(tooltip_text(tray))) {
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
    apply_tooltip(cx.global::<Tray>());
    refresh_menu(cx);
}

pub fn refresh_previous(cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.previous_generation = tray.previous_generation.wrapping_add(1);
    let generation = tray.previous_generation;
    let prior = super::screenshots::recent(cx);
    cx.spawn(async move |cx| {
        let (previous, recent) = cx
            .background_executor()
            .spawn(async move { (scan_previous(true), super::screenshots::scan_recent(&prior)) })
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
    if let Some(icon) = &tray.icon {
        icon.set_menu(Some(Box::new(native_menu.menu.clone())));
    }
    tray.native_menu = native_menu;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_titles_preserve_literal_ampersands() {
        assert_eq!(
            menu_text("Research & Development"),
            "Research && Development"
        );
        assert_eq!(menu_text("Studio"), "Studio");
    }
}
