use super::*;
use cli_install::mcp::ManualConfig;

const LOCAL: [Access; 3] = [Access::All, Access::Capture, Access::Edit];
const MANUAL: [Access; 4] = [Access::Cloud, Access::All, Access::Capture, Access::Edit];

fn access_label(access: Access) -> &'static str {
    match access {
        Access::All => tr::settings::mcp::both(),
        Access::Capture => tr::settings::mcp::capture(),
        Access::Edit => tr::settings::mcp::edit(),
        Access::Cloud => tr::settings::mcp::cloud(),
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Format {
    #[default]
    Json,
    Toml,
    Fields,
}

#[derive(Default)]
enum Probe {
    #[default]
    Idle,
    Running,
    Passed,
    Failed(String),
}

#[derive(Default)]
pub(super) struct Connections {
    preferred: [Option<Access>; AgentTarget::ALL.len()],
    expanded: bool,
    manual: Access,
    config: Option<Result<ManualConfig, String>>,
    format: Format,
    copied: Option<&'static str>,
    reset: Option<gpui::Task<()>>,
    probe: Probe,
    generation: u64,
}

impl Connections {
    pub(super) fn remember(&mut self, index: usize, access: Option<Access>) {
        if let Some(access @ (Access::All | Access::Capture | Access::Edit)) = access {
            self.preferred[index] = Some(access);
        }
    }

    fn selected(&self, agent: Option<usize>) -> Access {
        match agent {
            Some(index) => self.preferred[index].unwrap_or(Access::All),
            None => self.manual,
        }
    }

    fn reset_manual(&mut self, access: Access) -> u64 {
        self.manual = access;
        self.config = None;
        self.copied = None;
        self.probe = Probe::Idle;
        self.generation += 1;
        self.generation
    }
}

impl SettingsWindow {
    pub(super) fn agent_tools_menu(&self, agent: Option<usize>) -> Vec<ui::MenuItem> {
        let selection = self.pages.connections.selected(agent);
        let options: &[Access] = if agent.is_some() { &LOCAL } else { &MANUAL };
        options
            .iter()
            .map(|access| ui::MenuItem::new(access_label(*access), *access == selection))
            .collect()
    }

    pub(super) fn choose_agent_tools(
        &mut self,
        agent: Option<usize>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(agent) = agent {
            let Some(&access) = LOCAL.get(index) else {
                return;
            };
            match self.pages.agent_access[agent] {
                AgentAccess::Ready(None | Some(Access::Cloud)) => {
                    self.pages.connections.remember(agent, Some(access));
                    cx.notify();
                }
                AgentAccess::Ready(Some(_)) => {
                    self.agent_run(agent, AgentAction::Set(access), window, cx)
                }
                _ => {}
            }
        } else if let Some(&access) = MANUAL.get(index) {
            self.load_manual_config(access, window, cx);
        }
    }

    fn load_manual_config(&mut self, access: Access, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.pages.connections.reset_manual(access);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let config = cx
                .background_executor()
                .spawn(async move { ManualConfig::bundled(access) })
                .await;
            this.update(cx, |this, cx| {
                if this.pages.connections.generation == generation {
                    this.pages.connections.config = Some(config);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn test_agent_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.pages.connections;
        if matches!(state.probe, Probe::Running) {
            return;
        }
        let access = state.manual;
        let generation = state.generation;
        state.probe = Probe::Running;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { access.test_server() })
                .await;
            this.update(cx, |this, cx| {
                if this.pages.connections.generation == generation {
                    this.pages.connections.probe = match result {
                        Ok(()) => Probe::Passed,
                        Err(error) => Probe::Failed(error),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy_agent_value(
        &self,
        id: &'static str,
        label: &'static str,
        text: String,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> ui::Button {
        let copied = self.pages.connections.copied == Some(id);
        let variant = if primary {
            ui::ButtonVariant::Dark
        } else {
            ui::ButtonVariant::Gray
        };
        self.button(
            id,
            (
                variant,
                Some(if copied {
                    "icons/check.svg"
                } else {
                    "icons/copy.svg"
                }),
            ),
            if copied { tr::common::copied() } else { label },
            false,
            cx,
            move |this, window, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                this.pages.connections.copied = Some(id);
                this.pages.connections.reset = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1600))
                        .await;
                    this.update(cx, |this, cx| {
                        this.pages.connections.copied = None;
                        cx.notify();
                    })
                    .ok();
                }));
                cx.notify();
            },
        )
    }

    fn agent_mark(&self, target: Option<AgentTarget>) -> gpui::Div {
        let theme = self.theme;
        let (icon, tint) = match target {
            Some(AgentTarget::Codex) => (
                "icons/agent-codex.svg",
                if theme.is_dark() {
                    rgb(0x73bcff).into()
                } else {
                    rgb(0x0866da).into()
                },
            ),
            Some(AgentTarget::Claude) => ("icons/agent-claude.svg", rgb(0xd97757).into()),
            Some(AgentTarget::Cursor) => ("icons/agent-cursor.svg", theme.settings_text()),
            None => ("icons/agent-mcp.svg", theme.settings_muted()),
        };
        div()
            .size(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(theme.settings_border())
            .rounded(px(9.))
            .bg(theme.settings_content_bg())
            .child(svg().path(icon).size(px(21.)).text_color(tint))
    }

    fn agent_row(
        &self,
        target: Option<AgentTarget>,
        subtitle: Option<String>,
        controls: gpui::AnyElement,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let title = target
            .map(AgentTarget::name)
            .unwrap_or_else(tr::settings::mcp::other_agent);
        div()
            .flex()
            .items_center()
            .gap(px(11.))
            .px(px(14.))
            .py(px(12.))
            .min_h(px(58.))
            .child(self.agent_mark(target))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_color(theme.settings_text())
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .when_some(subtitle, |row, text| {
                        row.child(
                            div()
                                .text_color(theme.settings_muted())
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .child(text),
                        )
                    }),
            )
            .child(controls)
            .into_any_element()
    }

    fn render_agent_row(&self, index: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let target = AgentTarget::ALL[index];
        let preference = self.pages.connections.selected(Some(index));
        let (subtitle, controls) = match &self.pages.agent_access[index] {
            AgentAccess::Unchecked | AgentAccess::Pending(_) => {
                let progress = match self.pages.agent_access[index] {
                    AgentAccess::Pending(AgentAction::Set(Access::Cloud)) => {
                        tr::settings::mcp::disabling()
                    }
                    AgentAccess::Pending(AgentAction::Set(_)) => tr::settings::mcp::enabling(),
                    _ => tr::settings::mcp::checking(),
                };
                (Some(progress.to_owned()), div().into_any_element())
            }
            AgentAccess::Ready(access) => {
                let active = access.is_some_and(|a| a != Access::Cloud);
                let next = if active { Access::Cloud } else { preference };
                let action = if active {
                    tr::settings::mcp::disable()
                } else {
                    tr::settings::mcp::enable()
                };
                let toggle = ui::Toggle::settings(&self.theme, ("agent-access", index), active)
                    .label(format!("{action} {}", target.name()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.agent_run(index, AgentAction::Set(next), window, cx)
                    }));
                let controls = div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(self.select(
                        ("agent-tools", index),
                        access_label(preference),
                        MenuKind::AgentTools(Some(index)),
                        cx,
                    ))
                    .child(toggle);
                (
                    access.map(|a| {
                        if a == Access::Cloud {
                            tr::settings::mcp::cloud()
                        } else {
                            tr::settings::mcp::enabled()
                        }
                        .to_owned()
                    }),
                    controls.into_any_element(),
                )
            }
            AgentAccess::Failed(error) => {
                let message = if error == cli_install::mcp::CONFLICT {
                    tr::settings::mcp::conflict().to_owned()
                } else {
                    tr::settings::mcp::failed(crate::i18n::messages::localize(error))
                };
                let retry = self.button(
                    ("agent-retry", index),
                    (ui::ButtonVariant::Gray, None),
                    tr::settings::cli::retry(),
                    false,
                    cx,
                    move |this, window, cx| this.agent_run(index, AgentAction::Check, window, cx),
                );
                (Some(message), retry.into_any_element())
            }
        };
        self.agent_row(Some(target), subtitle, controls)
    }

    fn render_manual_config(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let state = &self.pages.connections;
        let theme = self.theme;
        let formats = [
            (Format::Json, "JSON"),
            (Format::Toml, "TOML"),
            (Format::Fields, tr::settings::mcp::fields()),
        ];
        let format = ui::SegmentedControl::settings(
            &theme,
            "agent-config-format",
            formats
                .iter()
                .map(|(f, label)| ui::SegmentOption::new(*label, *f == state.format))
                .collect(),
        )
        .on_select(cx.listener(move |this, index: &usize, _, cx| {
            if let Some(&(format, _)) = formats.get(*index) {
                this.pages.connections.format = format;
                this.pages.connections.copied = None;
                cx.notify();
            }
        }));
        let mut body = div()
            .flex()
            .flex_col()
            .px(px(14.))
            .py(px(14.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_between()
                    .items_center()
                    .child(format)
                    .child(self.select(
                        "agent-manual-access",
                        access_label(state.manual),
                        MenuKind::AgentTools(None),
                        cx,
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.settings_muted())
                    .line_height(px(17.))
                    .child(tr::settings::mcp::instructions()),
            );
        let config = match &state.config {
            Some(Ok(config)) => config,
            Some(Err(error)) => {
                return body
                    .child(
                        div()
                            .text_color(theme.red_11)
                            .child(crate::i18n::messages::localize(error)),
                    )
                    .into_any_element();
            }
            None => return body.child(tr::settings::mcp::checking()).into_any_element(),
        };
        let mut footer = div().flex().items_center().gap(px(8.)).justify_between();
        let running = matches!(state.probe, Probe::Running);
        footer = footer.child(self.button(
            "agent-test",
            (ui::ButtonVariant::Gray, None),
            if running {
                tr::settings::mcp::testing()
            } else {
                tr::settings::mcp::test()
            },
            running,
            cx,
            |this, window, cx| this.test_agent_server(window, cx),
        ));
        let code = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(px(8.))
            .bg(theme.settings_fill())
            .p(px(10.))
            .text_size(px(11.))
            .line_height(px(16.))
            .text_color(theme.settings_text())
            .font_family(MONO_FONT);
        match state.format {
            Format::Fields => {
                let mut fields = code;
                for (key, label, value) in [
                    (
                        "agent-copy-command",
                        tr::settings::cli::command(),
                        config.command.clone(),
                    ),
                    (
                        "agent-copy-args",
                        tr::settings::mcp::arguments(),
                        config.args.join(" "),
                    ),
                ] {
                    fields = fields.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_color(theme.settings_muted()).child(label))
                                    .child(div().truncate().child(value.clone())),
                            )
                            .child(self.copy_agent_value(
                                key,
                                tr::settings::cli::copy(),
                                value,
                                false,
                                cx,
                            )),
                    );
                }
                body = body.child(fields);
            }
            Format::Json | Format::Toml => {
                let text = if state.format == Format::Json {
                    &config.json
                } else {
                    &config.toml
                };
                body = body.child(
                    code.children(
                        text.lines()
                            .map(|line| div().truncate().child(line.to_owned())),
                    ),
                );
                footer = footer.child(self.copy_agent_value(
                    "agent-copy-config",
                    tr::settings::mcp::copy_config(),
                    text.clone(),
                    true,
                    cx,
                ));
            }
        }
        body = body.child(footer);
        match &state.probe {
            Probe::Passed => {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(theme.settings_text())
                        .child(
                            svg()
                                .path("icons/circle-check.svg")
                                .size(px(14.))
                                .text_color(rgb(0x219968)),
                        )
                        .child(tr::settings::mcp::passed()),
                )
            }
            Probe::Failed(error) => {
                body = body.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.red_11)
                        .child(crate::i18n::messages::localize(error)),
                )
            }
            _ => {}
        }
        body.into_any_element()
    }

    pub(super) fn render_agents(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let mut rows: Vec<_> = (0..AgentTarget::ALL.len())
            .map(|index| self.render_agent_row(index, cx))
            .collect();
        let expanded = self.pages.connections.expanded;
        let custom = self.button(
            "agent-custom",
            (
                ui::ButtonVariant::Gray,
                Some(if expanded {
                    "icons/chevron-up.svg"
                } else {
                    "icons/chevron-down.svg"
                }),
            ),
            if expanded {
                tr::settings::mcp::hide()
            } else {
                tr::settings::mcp::setup()
            },
            false,
            cx,
            |this, window, cx| {
                let state = &mut this.pages.connections;
                state.expanded = !state.expanded;
                let access = state.manual;
                if state.expanded {
                    this.load_manual_config(access, window, cx);
                } else {
                    cx.notify();
                }
            },
        );
        rows.push(self.agent_row(
            None,
            Some(tr::settings::mcp::custom().to_owned()),
            custom.into_any_element(),
        ));
        if expanded {
            rows.push(self.render_manual_config(cx));
        }
        self.section(
            tr::settings::mcp::title(),
            Some(tr::settings::mcp::description()),
            None,
            vec![
                self.rows(rows).into_any_element(),
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(theme.settings_muted())
                    .child(tr::settings::mcp::restart())
                    .into_any_element(),
            ],
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_access_remembers_the_selected_scope_without_granting_it() {
        let mut connections = Connections::default();
        assert_eq!(connections.selected(None), Access::Cloud);
        assert_eq!(connections.selected(Some(0)), Access::All);
        connections.remember(0, Some(Access::Edit));
        connections.remember(0, Some(Access::Cloud));
        assert_eq!(connections.selected(Some(0)), Access::Edit);
        assert_eq!(connections.selected(Some(1)), Access::All);
    }

    #[test]
    fn changing_access_invalidates_an_old_connection_test_and_copy_feedback() {
        let mut connections = Connections {
            probe: Probe::Passed,
            copied: Some("copied"),
            ..Default::default()
        };
        let previous = connections.generation;
        let generation = connections.reset_manual(Access::Capture);
        assert_ne!(previous, generation);
        assert!(matches!(connections.probe, Probe::Idle));
        assert_eq!(connections.copied, None);
    }
}
