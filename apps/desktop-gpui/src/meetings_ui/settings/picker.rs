use std::collections::{HashMap, HashSet};

use gpui::{
    App, ClickEvent, Context, Div, ElementId, FocusHandle, FontWeight, InteractiveElement,
    ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::shared::{Palette, glyph};
use crate::{
    i18n::tr,
    meetings::{CalendarSource, Meetings, calendar::SubCalendar},
    ui,
};

const PAGE_SIZE: usize = 5;

#[derive(Default)]
pub(crate) struct Pickers {
    drafts: HashMap<String, Draft>,
}

#[derive(Default)]
struct Draft {
    pending: bool,
    selection: Option<HashSet<String>>,
    page: usize,
    page_focus: Option<FocusHandle>,
    save_failed: bool,
}

impl Draft {
    fn selected(&self, calendar: &SubCalendar) -> bool {
        self.selection
            .as_ref()
            .map_or(calendar.subscribed, |ids| ids.contains(&calendar.id))
    }
}

enum Action {
    Set(String, bool),
    All(bool),
    Page(usize),
    Save(Vec<String>),
}

impl Pickers {
    pub(crate) fn reconcile(&mut self, sources: &[CalendarSource]) {
        self.drafts.retain(|id, draft| {
            sources
                .iter()
                .any(|s| &s.id == id && s.needs_calendar_selection() == draft.pending)
        });
    }

    pub(crate) fn expanded(&self, source: &CalendarSource) -> bool {
        source.needs_calendar_selection() || self.drafts.contains_key(&source.id)
    }

    pub(crate) fn toggle(&mut self, id: &str) {
        if self.drafts.remove(id).is_none() {
            self.drafts.insert(id.to_owned(), Draft::default());
        }
    }

    fn apply(&mut self, id: &str, action: &Action, cx: &mut App) {
        let meetings = Meetings::global(cx);
        let Some(source) = meetings
            .read(cx)
            .calendar_sources()
            .iter()
            .find(|s| s.id == id)
        else {
            self.drafts.remove(id);
            return;
        };
        let calendars = &source.status.calendars;
        if !self.expanded(source) || calendars.is_empty() {
            return;
        }
        let draft = self.drafts.entry(id.to_owned()).or_insert_with(|| Draft {
            pending: source.needs_calendar_selection(),
            ..Draft::default()
        });
        let selection = draft.selection.get_or_insert_with(|| {
            calendars
                .iter()
                .filter(|calendar| calendar.subscribed)
                .map(|calendar| calendar.id.clone())
                .collect()
        });
        match action {
            Action::Set(calendar, true) => {
                selection.insert(calendar.clone());
            }
            Action::Set(calendar, false) => {
                selection.remove(calendar);
            }
            Action::All(true) => {
                *selection = calendars.iter().map(|cal| cal.id.clone()).collect();
            }
            Action::All(false) => selection.clear(),
            Action::Page(page) => draft.page = *page,
            Action::Save(ids) => {
                if meetings
                    .update(cx, |m, cx| m.set_account_calendars(id, ids.clone(), cx))
                    .is_ok()
                {
                    self.drafts.remove(id);
                } else {
                    draft.save_failed = true;
                }
            }
        }
    }

    pub(crate) fn render<T: 'static>(
        &self,
        source: &CalendarSource,
        palette: Palette,
        keyboard_root: Option<&FocusHandle>,
        pickers: fn(&mut T) -> &mut Self,
        cx: &mut Context<T>,
    ) -> Div {
        let calendars = &source.status.calendars;
        let defaults = Draft::default();
        let draft = self.drafts.get(&source.id).unwrap_or(&defaults);
        let count = calendars.len();
        let selected_ids: Vec<_> = calendars
            .iter()
            .filter(|cal| draft.selected(cal))
            .map(|cal| cal.id.clone())
            .collect();
        let selected = selected_ids.len();
        let page = draft.page.min(count.saturating_sub(1) / PAGE_SIZE);
        let start = page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(count);
        let activate = |action: Action| {
            let id = source.id.clone();
            let root = keyboard_root.cloned();
            cx.listener(move |this, event: &ClickEvent, window, cx| {
                let pickers = pickers(this);
                pickers.apply(&id, &action, cx);
                if let Some(root) = &root
                    && matches!(event, ClickEvent::Keyboard(_))
                {
                    match (&action, pickers.drafts.get_mut(&id)) {
                        (Action::Page(_), Some(draft)) => {
                            let focus = draft
                                .page_focus
                                .get_or_insert_with(|| cx.focus_handle().tab_stop(true));
                            window.focus(focus, cx);
                        }
                        (Action::Save(_), None) => window.focus(root, cx),
                        _ => {}
                    }
                }
                cx.notify();
            })
        };
        let control = |name: &str, label: &'static str, action: Action| {
            let selector = format!("calendar-picker-{}-{name}", source.id);
            let primary = matches!(action, Action::Save(_));
            div()
                .id(ElementId::Name(selector.into()))
                .when(keyboard_root.is_some(), ui::keyboard_nav::stop)
                .debug_selector(|| format!("calendar-picker-{name}"))
                .role(gpui::Role::Button)
                .aria_label(label)
                .cursor_pointer()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_full()
                .h(px(28.))
                .text_size(px(12.))
                .text_color(palette.text)
                .hover(move |el| {
                    if primary {
                        el.bg(palette.text).opacity(0.85)
                    } else {
                        el.bg(palette.hover)
                    }
                })
                .on_click(activate(action))
        };
        let arrow = |name: &str, label: &'static str, icon: &'static str, target: Option<usize>| {
            let button = match target {
                Some(page) => control(name, label, Action::Page(page)),
                None => div()
                    .id(ElementId::Name(
                        format!("calendar-picker-{}-inactive-{name}", source.id).into(),
                    ))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.36),
            };
            button
                .size(px(30.))
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .child(glyph(icon, 15., palette.text))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(format!(
                        "{} · {selected}/{count}",
                        tr::settings::meetings::accounts::choose()
                    ))
                    .child({
                        let all = selected == count;
                        let label = if all {
                            tr::settings::meetings::accounts::clear_all()
                        } else {
                            tr::settings::meetings::accounts::select_all()
                        };
                        control("all", label, Action::All(!all))
                            .px(px(8.))
                            .mr(px(-8.))
                            .child(label)
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .children((start..end).map(|index| {
                        let cal = &calendars[index];
                        let checked = draft.selected(cal);
                        let title = crate::streaming_mode::contact(&cal.title).into_owned();
                        let selector = format!("calendar-picker-{}-item-{index}", source.id);
                        let action = Action::Set(cal.id.clone(), !checked);
                        div()
                            .id(ElementId::Name(selector.into()))
                            .when(keyboard_root.is_some(), |el| {
                                ui::keyboard_nav::stop(el).when_some(
                                    draft.page_focus.as_ref().filter(|_| index == start),
                                    |el, focus| el.track_focus(focus),
                                )
                            })
                            .debug_selector(|| format!("calendar-picker-item-{index}"))
                            .role(gpui::Role::CheckBox)
                            .aria_label(title.clone())
                            .aria_position_in_set(index + 1)
                            .aria_size_of_set(count)
                            .aria_toggled(if checked {
                                gpui::Toggled::True
                            } else {
                                gpui::Toggled::False
                            })
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .rounded(px(7.))
                            .px(px(8.))
                            .h(px(32.))
                            .cursor_pointer()
                            .hover(move |el| el.bg(palette.hover))
                            .child(
                                div()
                                    .size(px(15.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(if checked {
                                        palette.text
                                    } else {
                                        palette.muted
                                    })
                                    .when(checked, |el| {
                                        el.bg(palette.text).child(glyph(
                                            "icons/check.svg",
                                            12.,
                                            palette.inverse,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(palette.text)
                                    .child(title),
                            )
                            .on_click(activate(action))
                    })),
            )
            .when(draft.save_failed, |el| {
                el.child(
                    div()
                        .text_color(palette.red)
                        .text_size(px(12.))
                        .child(tr::settings::meetings::accounts::save_failed()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .when(count > PAGE_SIZE, |el| {
                                el.gap(px(8.))
                                    .child(arrow(
                                        "prev",
                                        tr::settings::meetings::accounts::previous_page(),
                                        "icons/chevron-left.svg",
                                        page.checked_sub(1),
                                    ))
                                    .child(
                                        div()
                                            .min_w(px(60.))
                                            .text_center()
                                            .whitespace_nowrap()
                                            .child(format!("{}–{end} / {count}", start + 1)),
                                    )
                                    .child(arrow(
                                        "next",
                                        tr::settings::meetings::accounts::next_page(),
                                        "icons/chevron-right.svg",
                                        (end < count).then_some(page + 1),
                                    ))
                            }),
                    )
                    .child(
                        control(
                            "save",
                            tr::settings::meetings::accounts::save_calendars(),
                            Action::Save(selected_ids),
                        )
                        .bg(palette.text)
                        .text_color(palette.inverse)
                        .font_weight(FontWeight::MEDIUM)
                        .px(px(13.))
                        .h(px(31.))
                        .child(tr::settings::meetings::accounts::save_calendars()),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::Palette;
    use crate::theme::{Theme, relative_luminance};

    #[test]
    fn calendar_checkmarks_and_save_labels_have_opaque_contrast() {
        for theme in [Theme::light(), Theme::dark()] {
            let paper = crate::onboarding_window::Paper::new(&theme);
            let palette = Palette::new(&theme);
            for (fill, label) in [(palette.text, palette.inverse), (paper.ink, paper.bg)] {
                assert_eq!(label.a, 1.);
                let background = relative_luminance(fill.into());
                let text = relative_luminance(label.into());
                let ratio = (background.max(text) + 0.05) / (background.min(text) + 0.05);
                assert!(ratio >= 7., "{label:?} at {ratio:.2} on {fill:?}");
            }
        }
    }
}
