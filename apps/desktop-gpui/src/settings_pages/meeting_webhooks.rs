use super::*;
use crate::automation::meeting::endpoint;
use cap_automation::MeetingField;

pub(super) fn change_trigger(rule: &mut AutomationRule, trigger: Trigger) {
    if rule.trigger == trigger {
        return;
    }
    if trigger.is_meeting()
        && matches!(
            rule.actions.as_slice(),
            [Action::CopyToClipboard {
                source: ClipboardSource::Raw
            }]
        )
    {
        rule.actions[0] = default_action(ActionType::Webhook);
    }
    for action in &mut rule.actions {
        if let Action::Webhook {
            url,
            meeting_fields,
            headers,
            ..
        } = action
        {
            if trigger.is_meeting() != rule.trigger.is_meeting() {
                if !url.is_empty() {
                    rule.enabled = false;
                }
                headers.remove("Authorization");
                meeting_fields.clear();
            }
            meeting_fields.retain(|field| trigger.meeting_fields().contains(field));
        }
    }
    rule.trigger = trigger;
}

pub(super) fn compatible(rule: &AutomationRule) -> bool {
    !rule.actions.is_empty()
        && rule
            .actions
            .iter()
            .all(|action| matches!(action, Action::Webhook { url, .. } if endpoint(url).is_some()))
        && rule.conditions.iter().all(|condition| {
            condition_applies_to_trigger(condition_type_of(condition), rule.trigger)
        })
}

fn label(field: MeetingField) -> &'static str {
    match field {
        MeetingField::Title => tr::settings::automations::meeting::title(),
        MeetingField::Date => tr::settings::automations::meeting::date(),
        MeetingField::Duration => tr::settings::automations::meeting::duration(),
        MeetingField::Attendees => tr::settings::automations::meeting::attendees(),
        MeetingField::Transcript => tr::settings::automations::meeting::transcript(),
        MeetingField::Summary => tr::settings::automations::meeting::summary(),
        MeetingField::ActionItems => tr::settings::automations::meeting::action_items(),
    }
}

fn bearer(text: &str) -> Option<String> {
    let token = text.trim();
    let token = token.strip_prefix("Bearer ").unwrap_or(token).trim();
    (!token.is_empty()
        && token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~+/=".contains(&c)))
    .then(|| format!("Bearer {token}"))
}

impl SettingsWindow {
    pub(super) fn action_choices(&self, rule: usize) -> &'static [ActionType] {
        if self.rule_at(rule).is_some_and(|r| r.trigger.is_meeting()) {
            &[ActionType::Webhook]
        } else {
            &ALL_ACTION_TYPES
        }
    }

    pub(super) fn condition_choices(&self, rule: usize) -> &'static [ConditionType] {
        if self.rule_at(rule).is_some_and(|r| r.trigger.is_meeting()) {
            &[
                ConditionType::DurationAtLeast,
                ConditionType::DurationAtMost,
            ]
        } else {
            &ALL_CONDITION_TYPES
        }
    }

    pub(super) fn meeting_webhook_fields(
        &self,
        (rule, index): (usize, usize),
        trigger: Trigger,
        url: &str,
        has_token: bool,
        selected: &[MeetingField],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let valid = endpoint(url).is_some();
        let token_button = self.button(
            SharedString::from(format!("meeting-token-{rule}-{index}")),
            (ui::ButtonVariant::Gray, None),
            if has_token {
                tr::settings::automations::meeting::remove_token()
            } else {
                tr::settings::automations::meeting::paste_token()
            },
            !valid && !has_token,
            cx,
            move |this, window, cx| {
                let value = if has_token {
                    None
                } else {
                    let Some(value) = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .and_then(|text| bearer(&text))
                    else {
                        this.pages.invalid_token = Some((rule, index));
                        cx.notify();
                        return;
                    };
                    Some(value)
                };
                this.automation_mutate(rule, false, window, cx, |rule| {
                    if let Some(Action::Webhook { headers, .. }) = rule.actions.get_mut(index) {
                        match value {
                            Some(value) => {
                                headers.insert("Authorization".into(), value);
                            }
                            None => {
                                headers.remove("Authorization");
                            }
                        }
                    }
                });
            },
        );
        let test_button = self.button(
            SharedString::from(format!("meeting-test-{rule}-{index}")),
            (ui::ButtonVariant::Gray, None),
            tr::settings::automations::meeting::send_test(),
            !valid || self.pages.testing_webhook,
            cx,
            move |this, window, cx| {
                let Some(action) = this
                    .rule_at(rule)
                    .and_then(|r| r.actions.get(index))
                    .cloned()
                else {
                    return;
                };
                this.pages.testing_webhook = true;
                cx.notify();
                this.spawn_tokio(
                    window,
                    cx,
                    crate::automation::meeting::send_test(trigger, action),
                    |this, ok, window, cx| {
                        this.pages.testing_webhook = false;
                        this.info_dialog(
                            if ok {
                                tr::settings::automations::meeting::test_ok()
                            } else {
                                tr::settings::automations::meeting::test_failed()
                            },
                            window,
                            cx,
                        );
                    },
                );
            },
        );
        let choices = trigger.meeting_fields().iter().copied().map(|field| {
            let checked = selected.contains(&field);
            let text = label(field);
            div()
                .id(SharedString::from(format!(
                    "meeting-field-{rule}-{index}-{field:?}"
                )))
                .map(ui::keyboard_nav::stop)
                .debug_selector(move || format!("meeting-field-{rule}-{index}-{field:?}"))
                .role(gpui::Role::CheckBox)
                .aria_label(text)
                .aria_toggled(if checked {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .flex()
                .items_center()
                .gap(px(7.))
                .py(px(4.))
                .px(px(5.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(move |row| row.bg(theme.settings_fill()))
                .child(
                    div()
                        .size(px(15.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .when(checked, |icon| {
                            icon.bg(Hsla::from(theme.blue_9)).child(
                                svg()
                                    .path("icons/check.svg")
                                    .size(px(11.))
                                    .text_color(gpui::white()),
                            )
                        })
                        .when(!checked, |icon| {
                            icon.border_1()
                                .border_color(theme.settings_border())
                                .bg(theme.settings_fill())
                        }),
                )
                .child(text)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.automation_mutate(rule, false, window, cx, |rule| {
                        if let Some(Action::Webhook { meeting_fields, .. }) =
                            rule.actions.get_mut(index)
                        {
                            if meeting_fields.contains(&field) {
                                meeting_fields.retain(|f| *f != field);
                            } else {
                                meeting_fields.push(field);
                            }
                        }
                    });
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(theme.settings_text())
            .child(self.editor_field(
                tr::settings::automations::meeting::url(),
                self.render_editor_input(AutoField::ActionUrl(index)),
            ))
            .when(!valid && !url.is_empty(), |row| {
                row.child(
                    div()
                        .text_color(Hsla::from(theme.amber_11))
                        .child(tr::settings::automations::meeting::invalid_url()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(token_button)
                    .child(test_button)
                    .when(self.pages.invalid_token == Some((rule, index)), |row| {
                        row.child(
                            div()
                                .text_color(Hsla::from(theme.amber_11))
                                .child(tr::settings::automations::meeting::invalid_token()),
                        )
                    }),
            )
            .child(
                div()
                    .text_color(theme.settings_muted())
                    .line_height(px(17.))
                    .child(tr::settings::automations::meeting::description()),
            )
            .child(div().flex().flex_wrap().gap_x(px(8.)).children(choices))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, VisualTestContext, size};

    #[test]
    fn changing_the_trigger_clears_unavailable_fields_and_disconnects_unrelated_rules() {
        assert_eq!(
            bearer("  Bearer sample-token "),
            Some("Bearer sample-token".into())
        );
        assert_eq!(bearer("sample-token"), Some("Bearer sample-token".into()));
        assert!(bearer("two\nlines").is_none());
        let mut rule = create_empty_rule();
        change_trigger(&mut rule, Trigger::MeetingSummaryReady);
        assert!(!compatible(&rule));
        let Action::Webhook {
            url,
            meeting_fields,
            headers,
            ..
        } = &mut rule.actions[0]
        else {
            panic!()
        };
        *url = "https://example.com/hook".into();
        headers.insert("Authorization".into(), "Bearer sample".into());
        meeting_fields.extend([MeetingField::Title, MeetingField::Summary]);
        assert!(compatible(&rule));
        change_trigger(&mut rule, Trigger::MeetingStarted);
        assert!(
            matches!(&rule.actions[0], Action::Webhook { meeting_fields, .. } if meeting_fields == &[MeetingField::Title])
        );
        change_trigger(&mut rule, Trigger::ScreenshotTaken);
        assert!(!rule.enabled);
        assert!(
            matches!(&rule.actions[0], Action::Webhook { meeting_fields, headers, .. } if meeting_fields.is_empty() && headers.is_empty())
        );
    }

    #[gpui::test]
    fn summary_checkboxes_save_and_reopen_in_both_themes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(crate::sign_in::SignIn::init);
        for (index, theme) in [Theme::light(), Theme::dark()].into_iter().enumerate() {
            store::set_test_tauri_store_path(Some(dir.path().join(format!("store-{index}"))));
            let window = cx.open_window(
                size(px(crate::settings_window::SETTINGS_MIN_WIDTH), px(1070.)),
                |window, cx| SettingsWindow::new_with_theme(Page::Automations, theme, window, cx),
            );
            let settings = window.entity(cx).unwrap();
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            settings.update_in(&mut visual, |this, window, cx| {
                this.set_page(Page::Automations, window, cx);
                this.automation_add_rule(create_empty_rule(), window, cx);
                let i = ALL_TRIGGERS
                    .iter()
                    .position(|t| *t == Trigger::MeetingSummaryReady)
                    .unwrap();
                this.pages_choose(MenuKind::AutomationTrigger(0), i, window, cx);
                assert_eq!(this.action_choices(0), &[ActionType::Webhook]);
                let input = this.rule_editor_input(AutoField::ActionUrl(0)).unwrap();
                input.update(cx, |input, cx| {
                    input.set_text("https://example.com/notes", cx)
                });
                this.rule_editor_event(
                    AutoField::ActionUrl(0),
                    input,
                    &ui::TextInputEvent::Changed,
                    cx,
                );
            });
            for selector in ["meeting-field-0-0-Summary", "meeting-field-0-0-ActionItems"] {
                visual.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear();
                });
                let bounds = visual
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{selector} not visible"));
                assert!(bounds.right() <= px(crate::settings_window::SETTINGS_MIN_WIDTH));
                visual.simulate_click(bounds.center(), Modifiers::none());
            }
            settings.update_in(&mut visual, |this, window, cx| {
                this.set_page(Page::Automations, window, cx);
                this.automation_toggle_expand(0, window, cx);
            });
            let saved = settings.read_with(&visual, |this, _| this.pages.automations.clone());
            assert!(compatible(&saved.rules[0]));
            assert!(
                matches!(&saved.rules[0].actions[0], Action::Webhook { meeting_fields, .. } if meeting_fields == &[MeetingField::Summary, MeetingField::ActionItems])
            );
        }
        store::set_test_tauri_store_path(None);
    }
}
