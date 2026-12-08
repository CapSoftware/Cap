//! "Ask for name after every capture": a small window right after each
//! capture with the file name, OK and Discard. OK keeps the capture under
//! that name for every later Save and Copy; Discard deletes it.

use std::path::PathBuf;

use gpui::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled, Task, Window, WindowBounds, WindowKind, WindowOptions,
    div, px, size,
};

use super::{CaptureInfo, OutputSettings};
use crate::i18n::tr;
use crate::theme::Theme;
use crate::ui;

pub const WIDTH: f32 = 380.;
pub const HEIGHT: f32 = 132.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Keep(String),
    Discard,
}

/// Asks for a name when the setting is on. Resolves to the capture when it is
/// kept (named or not) and to `None` once it is discarded and deleted.
pub fn ask(png: PathBuf, cx: &mut App) -> Task<Option<PathBuf>> {
    let settings = OutputSettings::load();
    if !settings.ask_for_name {
        return Task::ready(Some(png));
    }
    let Some(bundle) = png.parent().map(PathBuf::from) else {
        return Task::ready(Some(png));
    };
    let info = CaptureInfo::load(&bundle);
    let suggested = super::template_stem(&settings, &info);
    let offered = suggested.clone();
    let (sender, receiver) = flume::bounded::<Answer>(1);

    let bounds = gpui::Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    let opened = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(tr::screenshot_output::name_prompt::title().into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        {
            let sender = sender.clone();
            move |window, cx| cx.new(|cx| NamePrompt::new(suggested, sender, window, cx))
        },
    );
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("the name prompt failed to open: {error:#}");
            return Task::ready(Some(png));
        }
    };
    // Above the main window (`MAIN_WINDOW_LEVEL`), which a capture can bring
    // back in front of everything else.
    handle
        .update(cx, |_, window, _| {
            crate::platform::apply_panel_behavior(
                window,
                crate::platform::PanelBehavior {
                    level: crate::platform::MAIN_WINDOW_LEVEL + 1,
                    join_all_spaces: true,
                    shadow: true,
                },
            );
        })
        .ok();
    cx.activate(true);

    cx.spawn(async move |cx| {
        let answer = receiver
            .recv_async()
            .await
            .unwrap_or(Answer::Keep(String::new()));
        match answer {
            Answer::Keep(typed) => {
                let name = kept_name(&typed, &offered).unwrap_or_default();
                if let Err(error) = store_name(&bundle, &name) {
                    tracing::warn!("could not keep the typed name: {error}");
                }
                Some(png)
            }
            Answer::Discard => {
                let deleted = cx
                    .background_executor()
                    .spawn(async move { crate::library::delete_screenshot(&bundle) })
                    .await;
                if let Err(error) = deleted {
                    tracing::warn!("could not delete the discarded capture: {error}");
                }
                None
            }
        }
    })
}

/// The name to keep for a capture, or `None` to keep using the template. A
/// suggestion accepted unchanged stays on the template, so `%i` and `%r`
/// still advance when the file is saved instead of freezing at the values
/// shown in the prompt.
pub fn kept_name(typed: &str, suggested: &str) -> Option<String> {
    let typed = typed.trim();
    (!typed.is_empty() && typed != suggested.trim()).then(|| typed.to_string())
}

/// Writes the name into the bundle's capture details. An empty name keeps
/// the template.
pub fn store_name(bundle: &std::path::Path, name: &str) -> Result<(), String> {
    let mut info: CaptureInfo = std::fs::read(bundle.join(super::CAPTURE_INFO_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let name = name.trim();
    info.name = (!name.is_empty()).then(|| name.to_string());
    let bytes = serde_json::to_vec_pretty(&info).map_err(|error| error.to_string())?;
    std::fs::write(bundle.join(super::CAPTURE_INFO_FILE), bytes).map_err(|error| error.to_string())
}

pub struct NamePrompt {
    theme: Theme,
    input: Entity<ui::TextInputState>,
    sender: flume::Sender<Answer>,
    answered: bool,
    _events: gpui::Subscription,
}

impl NamePrompt {
    fn new(
        suggested: String,
        sender: flume::Sender<Answer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_text(suggested, cx);
            input.focus_and_select_all(window, cx);
            input
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, ui::TextInputEvent::Confirmed) {
                this.answer(true, window, cx);
            }
        });
        window.on_window_should_close(cx, {
            let sender = sender.clone();
            move |_, _| {
                let _ = sender.try_send(Answer::Keep(String::new()));
                true
            }
        });
        Self {
            theme: Theme::for_window(window, cx, false),
            input,
            sender,
            answered: false,
            _events: events,
        }
    }

    fn answer(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.answered {
            return;
        }
        self.answered = true;
        let answer = if keep {
            Answer::Keep(self.input.read(cx).text().to_string())
        } else {
            Answer::Discard
        };
        let _ = self.sender.try_send(answer);
        window.remove_window();
    }
}

impl Render for NamePrompt {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id("name-prompt")
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(16.))
            .px(px(20.))
            .pt(px(34.))
            .pb(px(16.))
            .bg(gpui::Hsla::from(theme.gray_2))
            .text_color(theme.settings_text())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr::screenshot_output::name_prompt::label()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(ui::TextInput::settings(&theme, "name-prompt-input", &self.input)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(11.))
                    .child(
                        ui::Button::settings(&theme, "name-prompt-discard", ui::ButtonVariant::Gray, ui::ButtonSize::Sm)
                            .label(tr::screenshot_output::name_prompt::discard())
                            .height(px(24.))
                            .on_click(cx.listener(|this, _, window, cx| this.answer(false, window, cx))),
                    )
                    .child(
                        ui::Button::settings(&theme, "name-prompt-ok", ui::ButtonVariant::Blue, ui::ButtonSize::Sm)
                            .label(tr::common::ok())
                            .height(px(24.))
                            .on_click(cx.listener(|this, _, window, cx| this.answer(true, window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_suggestion_stays_on_the_template() {
        assert_eq!(kept_name("Shot 1", "Shot 1"), None);
        assert_eq!(kept_name("  Shot 1 ", "Shot 1"), None);
        assert_eq!(kept_name("", "Shot 1"), None);
        assert_eq!(kept_name("Launch hero", "Shot 1"), Some("Launch hero".into()));
    }

    #[test]
    fn a_kept_name_lands_in_the_capture_details_and_blank_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(super::super::CAPTURE_INFO_FILE),
            serde_json::to_vec(&CaptureInfo {
                app_name: Some("Mail".into()),
                ..CaptureInfo::default()
            })
            .unwrap(),
        )
        .unwrap();
        store_name(dir.path(), "  Launch hero  ").unwrap();
        let info = CaptureInfo::load(dir.path());
        assert_eq!(info.name.as_deref(), Some("Launch hero"));
        assert_eq!(info.app_name.as_deref(), Some("Mail"));
        store_name(dir.path(), "   ").unwrap();
        assert_eq!(CaptureInfo::load(dir.path()).name, None);
    }
}
