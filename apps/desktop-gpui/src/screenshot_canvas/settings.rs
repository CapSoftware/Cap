
use gpui::{AnyElement, Context, IntoElement as _};
use serde_json::{Map, Value};

use crate::{i18n::tr, settings_window::SettingsWindow};

pub const SECTION: &str = "screenshot_editor_canvas";

const REMEMBER_BACKGROUND_TOOL: &str = "rememberBackgroundTool";
const BACKGROUND_TOOL_OPEN: &str = "backgroundToolOpen";
const AUTO_EXPAND_CANVAS: &str = "autoExpandCanvas";
const ALWAYS_ON_TOP: &str = "alwaysOnTop";
const SHOW_DOCK_ICON: &str = "showDockIcon";
const SNAP_TO_EDGES: &str = "snapToEdges";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorSettings {
    pub remember_background_tool: bool,
    pub background_tool_open: bool,
    pub auto_expand_canvas: bool,
    pub always_on_top: bool,
    pub show_dock_icon: bool,
    pub snap_to_edges: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            remember_background_tool: false,
            background_tool_open: false,
            auto_expand_canvas: false,
            always_on_top: false,
            show_dock_icon: true,
            snap_to_edges: true,
        }
    }
}

impl EditorSettings {
    pub fn from_section(section: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        let flag = |key: &str, default: bool| section.get(key).and_then(Value::as_bool).unwrap_or(default);
        Self {
            remember_background_tool: flag(REMEMBER_BACKGROUND_TOOL, defaults.remember_background_tool),
            background_tool_open: flag(BACKGROUND_TOOL_OPEN, defaults.background_tool_open),
            auto_expand_canvas: flag(AUTO_EXPAND_CANVAS, defaults.auto_expand_canvas),
            always_on_top: flag(ALWAYS_ON_TOP, defaults.always_on_top),
            show_dock_icon: flag(SHOW_DOCK_ICON, defaults.show_dock_icon),
            snap_to_edges: flag(SNAP_TO_EDGES, defaults.snap_to_edges),
        }
    }

    pub fn write_section(&self, section: &mut Map<String, Value>) {
        for (key, value) in [
            (REMEMBER_BACKGROUND_TOOL, self.remember_background_tool),
            (BACKGROUND_TOOL_OPEN, self.background_tool_open),
            (AUTO_EXPAND_CANVAS, self.auto_expand_canvas),
            (ALWAYS_ON_TOP, self.always_on_top),
            (SHOW_DOCK_ICON, self.show_dock_icon),
            (SNAP_TO_EDGES, self.snap_to_edges),
        ] {
            section.insert(key.into(), Value::Bool(value));
        }
    }

    pub fn load() -> Self {
        Self::from_section(&crate::store::store_section(SECTION))
    }

    pub fn save(self) {
        crate::store::update_store_section(SECTION, move |section| {
            self.write_section(section);
            true
        });
    }

    pub fn opens_background_tool(&self) -> bool {
        self.remember_background_tool && self.background_tool_open
    }
}

pub fn update(change: impl FnOnce(&mut EditorSettings) + Send + 'static, cx: &gpui::App) {
    cx.background_executor()
        .spawn(async move {
            let mut settings = EditorSettings::load();
            change(&mut settings);
            settings.save();
        })
        .detach();
}

#[derive(Clone, Copy)]
enum Field {
    RememberBackgroundTool,
    AutoExpandCanvas,
    AlwaysOnTop,
    ShowDockIcon,
}

impl Field {
    fn get(self, settings: &EditorSettings) -> bool {
        match self {
            Self::RememberBackgroundTool => settings.remember_background_tool,
            Self::AutoExpandCanvas => settings.auto_expand_canvas,
            Self::AlwaysOnTop => settings.always_on_top,
            Self::ShowDockIcon => settings.show_dock_icon,
        }
    }

    fn flip(self, settings: &mut EditorSettings) {
        match self {
            Self::RememberBackgroundTool => {
                settings.remember_background_tool = !settings.remember_background_tool
            }
            Self::AutoExpandCanvas => settings.auto_expand_canvas = !settings.auto_expand_canvas,
            Self::AlwaysOnTop => settings.always_on_top = !settings.always_on_top,
            Self::ShowDockIcon => settings.show_dock_icon = !settings.show_dock_icon,
        }
    }
}

fn toggle_row(
    view: &SettingsWindow,
    id: &'static str,
    label: &'static str,
    description: Option<&'static str>,
    field: Field,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let current = EditorSettings::load();
    view.setting_row(
        label,
        description,
        view.toggle(id, label, field.get(&current), cx, move |_, cx| {
            let mut next = EditorSettings::load();
            field.flip(&mut next);
            next.save();
            crate::screenshot_canvas::window::apply_window_settings(next, cx);
            cx.notify();
        })
        .into_any_element(),
    )
}

/// "Remember if background tool was opened": an Annotate row, after
/// "Smooth drawing" in the reference.
pub fn remember_background_row(view: &SettingsWindow, cx: &mut Context<SettingsWindow>) -> AnyElement {
    toggle_row(
        view,
        "screenshot-editor-remember-background",
        tr::screenshot_canvas::settings::remember_background(),
        None,
        Field::RememberBackgroundTool,
        cx,
    )
}

/// "Automatically expand canvas": an Annotate row, after "Draw shadow on
/// objects" in the reference.
pub fn auto_expand_row(view: &SettingsWindow, cx: &mut Context<SettingsWindow>) -> AnyElement {
    toggle_row(
        view,
        "screenshot-editor-auto-expand",
        tr::screenshot_canvas::settings::auto_expand(),
        Some(tr::screenshot_canvas::settings::auto_expand_help()),
        Field::AutoExpandCanvas,
        cx,
    )
}

/// Whether "Always on top" can work here. Wayland gives a window no way to
/// keep itself above others, so the row is not shown there.
pub fn always_on_top_offered(wayland: bool) -> bool {
    !(cfg!(target_os = "linux") && wayland)
}

/// The reference's "Window" section: Always on top, and the Dock icon on macOS.
pub fn section(view: &SettingsWindow, cx: &mut Context<SettingsWindow>) -> Option<AnyElement> {
    #[cfg(target_os = "linux")]
    let wayland = crate::app_windows::uses_wayland();
    #[cfg(not(target_os = "linux"))]
    let wayland = false;
    let mut rows = Vec::new();
    if always_on_top_offered(wayland) {
        rows.push(toggle_row(
            view,
            "screenshot-editor-always-on-top",
            tr::screenshot_canvas::settings::always_on_top(),
            None,
            Field::AlwaysOnTop,
            cx,
        ));
    }
    if cfg!(target_os = "macos") {
        rows.push(toggle_row(
            view,
            "screenshot-editor-dock-icon",
            tr::screenshot_canvas::settings::dock_icon(),
            None,
            Field::ShowDockIcon,
            cx,
        ));
    }
    if rows.is_empty() {
        return None;
    }
    Some(
        view.section(
            tr::screenshot_canvas::settings::title(),
            None,
            None,
            vec![view.rows(rows).into_any_element()],
        )
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_reference() {
        let settings = EditorSettings::default();
        assert!(!settings.remember_background_tool);
        assert!(!settings.auto_expand_canvas);
        assert!(!settings.always_on_top);
        assert!(settings.show_dock_icon);
        assert!(settings.snap_to_edges);
        assert!(!settings.opens_background_tool());
    }

    #[test]
    fn an_empty_or_foreign_section_reads_as_the_defaults() {
        assert_eq!(EditorSettings::from_section(&Map::new()), EditorSettings::default());
        let mut section = Map::new();
        section.insert(ALWAYS_ON_TOP.into(), Value::String("yes".into()));
        assert_eq!(EditorSettings::from_section(&section), EditorSettings::default());
    }

    #[test]
    fn settings_round_trip() {
        let settings = EditorSettings {
            remember_background_tool: true,
            background_tool_open: true,
            auto_expand_canvas: true,
            always_on_top: true,
            show_dock_icon: false,
            snap_to_edges: false,
        };
        let mut section = Map::new();
        settings.write_section(&mut section);
        assert_eq!(EditorSettings::from_section(&section), settings);
        assert!(settings.opens_background_tool());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn always_on_top_is_offered_on_x11_but_not_wayland() {
        assert!(always_on_top_offered(false));
        assert!(!always_on_top_offered(true));
    }
}
