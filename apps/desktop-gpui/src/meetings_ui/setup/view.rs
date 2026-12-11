use std::time::{Duration, Instant};

use cap_meetings::settings::Engine;
use chrono::Utc;
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px, svg,
};

use super::{LinkForm, Mark, SetupWindow, Step};
use crate::{
    doodle::{self, Doodle},
    i18n::tr,
    meetings::{CalendarSource, Meetings, SourceConfig, SyncErrorKind},
    meetings_ui::{
        doodles,
        settings::{
            accounts::{self, Phase},
            shared::{self, Access, CloudState, ModelState, Palette, SourcePhase},
        },
    },
    onboarding_window::{Paper, close_dot, pager, paper_card, paper_heading, primary_pill},
    theme::LocaleFont as _,
    ui,
};

const HEADER_H: f32 = crate::onboarding_window::ONBOARDING_HEADER_HEIGHT;

fn card_slot(card: impl IntoElement + 'static) -> AnyElement {
    div()
        .w_full()
        .flex_1()
        .flex()
        .flex_col()
        .child(card)
        .into_any_element()
}

fn glyph(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

fn text(content: impl Into<SharedString>, size: f32, line: f32, color: Hsla) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(FontWeight::NORMAL)
        .text_color(color)
        .child(content.into())
}

/// A compact ink pill for actions inside cards; `primary` fills it.
fn small_button(
    paper: &Paper,
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
) -> gpui::Stateful<Div> {
    let paper = *paper;
    let (bg, fg, border) = if !enabled {
        (paper.bg, paper.soft, paper.track)
    } else if primary {
        (paper.ink, paper.bg, paper.ink)
    } else {
        (gpui::transparent_black(), paper.ink, paper.track)
    };
    div()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .when(paper.keyboard && enabled, crate::ui::keyboard_nav::stop)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(14.))
        .rounded_full()
        .border(px(1.5))
        .border_color(border)
        .bg(bg)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .child(label)
        .when(enabled, |button| {
            button.cursor_pointer().hover(move |button| {
                if primary {
                    button.opacity(0.88)
                } else {
                    button.border_color(paper.soft)
                }
            })
        })
}

fn quiet_link(
    paper: &Paper,
    id: impl Into<gpui::ElementId>,
    label: &'static str,
) -> gpui::Stateful<Div> {
    let paper = *paper;
    div()
        .id(id.into())
        .role(gpui::Role::Link)
        .aria_label(label)
        .when(paper.keyboard, crate::ui::keyboard_nav::stop)
        .text_size(px(13.))
        .text_color(paper.soft)
        .cursor_pointer()
        .hover(move |el| el.text_color(paper.ink))
        .child(label)
}

impl SetupWindow {
    fn paper(&self) -> Paper {
        Paper {
            keyboard: self.keyboard,
            ..Paper::new(&self.theme)
        }
    }

    fn doodle(
        &self,
        art: &'static Doodle,
        delay: u64,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let paper = self.paper();
        div().flex_none().child(doodle::doodle(
            art,
            paper.palette(),
            self.step_at + Duration::from_millis(delay),
            self.still(cx),
            width,
            height,
        ))
    }

    fn mark(&self, mark: Mark, at: Instant, size: f32, cx: &Context<Self>) -> impl IntoElement {
        doodle::doodle(
            mark.doodle(),
            self.paper().palette(),
            at,
            self.still(cx),
            size,
            size,
        )
    }

    pub(super) fn step_offset(&self, elapsed: Duration, cx: &Context<Self>) -> f32 {
        if self.step_revision == 0 || self.still(cx) {
            return 0.;
        }
        let remaining = (1. - elapsed.as_secs_f32() / 0.22).max(0.);
        self.direction * 12. * remaining.powi(3)
    }

    fn heading(&self, title: &'static str, subtitle: &'static str, cx: &Context<Self>) -> Div {
        paper_heading(
            &self.paper(),
            title,
            Some(subtitle.into()),
            self.step_at,
            self.still(cx),
        )
    }

    fn page(&self) -> Div {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(48.))
            .py(px(24.))
            .gap(px(32.))
    }

    fn engine_footer_local(
        &self,
        notes: &shared::NotesModel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let paper = self.paper();
        let column = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .w_full()
            .when(notes.choices.len() > 1, |column| {
                column.child(text(notes.label(), 12., 16., paper.ink).text_center())
            })
            .children(
                notes
                    .ready_note()
                    .map(|note| text(note, 12., 16., paper.green).text_center()),
            );
        let revision = self.step_revision;
        let name = notes.model.name;
        let state = notes.state.clone();
        let size = notes.model.size;
        let note = match notes.why {
            shared::NotesModelWhy::Tuned | shared::NotesModelWhy::Slow => None,
            shared::NotesModelWhy::NeedsAppleSilicon => {
                Some(tr::meeting_setup::transcription::intel_note())
            }
            shared::NotesModelWhy::Language => {
                Some(tr::meeting_setup::transcription::language_note())
            }
        };
        let control: AnyElement = match state {
            ModelState::Downloading(progress) => div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(7.))
                .w_full()
                .child(
                    div()
                        .h(px(6.))
                        .w_full()
                        .max_w(px(200.))
                        .rounded_full()
                        .bg(paper.track)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(((progress / 100.) as f32).clamp(0.02, 1.)))
                                .rounded_full()
                                .bg(paper.accent),
                        ),
                )
                .child(text(
                    tr::settings::meetings::transcription::downloading(progress.round() as u32),
                    12.,
                    16.,
                    paper.ink,
                ))
                .child(
                    text(
                        tr::meeting_setup::transcription::continue_note(),
                        12.,
                        16.,
                        paper.soft,
                    )
                    .text_center(),
                )
                .into_any_element(),
            ModelState::Ready => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(self.mark(Mark::Granted, self.step_at, 20., cx))
                .child(text(
                    tr::meeting_setup::transcription::ready(),
                    13.,
                    18.,
                    paper.green,
                ))
                .into_any_element(),
            ModelState::Failed => div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(text(
                    tr::meeting_setup::transcription::failed(),
                    12.,
                    16.,
                    paper.red,
                ))
                .child(
                    small_button(
                        &paper,
                        "meeting-setup-retry-download",
                        tr::meeting_setup::transcription::retry(),
                        true,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if this.accepts_transcription_action(revision) && this.local_setup {
                            this.download(name, window, cx);
                        }
                    })),
                )
                .children(
                    notes
                        .choices
                        .iter()
                        .position(|model| model.name != name)
                        .and_then(|index| notes.preference(index))
                        .map(|preference| {
                            quiet_link(
                                &paper,
                                "meeting-setup-other-model",
                                tr::transcription::download::try_other(),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if !this.accepts_transcription_action(revision)
                                        || !this.local_setup
                                    {
                                        return;
                                    }
                                    this.update_settings(cx, |s| {
                                        s.transcription.engine = Engine::Local;
                                        s.transcription.local_model = preference.into();
                                    });
                                },
                            ))
                        }),
                )
                .into_any_element(),
            _ => div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .when(!self.local_details, |el| {
                    el.child(
                        text(
                            tr::meeting_setup::transcription::download_note(shared::mega_size(
                                size,
                            )),
                            12.,
                            16.,
                            paper.soft,
                        )
                        .text_center(),
                    )
                })
                .child(
                    small_button(
                        &paper,
                        "meeting-setup-download",
                        tr::meeting_setup::transcription::download(),
                        true,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if this.accepts_transcription_action(revision) && this.local_setup {
                            this.download(name, window, cx);
                        }
                    })),
                )
                .into_any_element(),
        };
        column
            .child(control)
            .children(note.map(|note| text(note, 12., 17., paper.soft).text_center()))
            .into_any_element()
    }

    fn engine_footer_cloud(&self, cx: &mut Context<Self>) -> AnyElement {
        use shared::CloudAction;
        let paper = self.paper();
        let pending = crate::sign_in::SignIn::global(cx).read(cx).is_pending();
        let (note, action) = match self.cloud {
            CloudState::Available if self.settings.transcription.engine == Engine::Cloud => {
                return div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(self.mark(Mark::Granted, self.step_at, 20., cx))
                    .child(text(
                        tr::meeting_setup::transcription::cloud_ready(),
                        13.,
                        18.,
                        paper.green,
                    ))
                    .into_any_element();
            }
            CloudState::Available => (None, Some(CloudAction::UseCloud)),
            CloudState::SignedOut => (
                pending.then(tr::main::sign_in::waiting),
                Some(CloudAction::SignIn),
            ),
            CloudState::Free => (None, Some(CloudAction::Upgrade)),
            CloudState::Checking => (
                Some(tr::settings::meetings::transcription::cloud_checking()),
                None,
            ),
            CloudState::Unavailable => (
                Some(tr::settings::meetings::transcription::cloud_unavailable()),
                None,
            ),
            CloudState::Offline => (
                Some(tr::settings::meetings::transcription::cloud_offline()),
                None,
            ),
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(9.))
            .children(note.map(|note| text(note, 13., 18., paper.soft).text_center()))
            .children(action.map(|action| {
                let label = match action {
                    CloudAction::SignIn if pending => tr::main::sign_in::open_browser_again(),
                    CloudAction::SignIn => tr::meeting_setup::transcription::sign_in(),
                    _ => action.label(),
                };
                let revision = self.step_revision;
                let id = match action {
                    CloudAction::SignIn => "meeting-setup-sign-in",
                    CloudAction::UseCloud => "meeting-setup-use-cloud",
                    CloudAction::Upgrade => "meeting-setup-upgrade",
                };
                small_button(&paper, (id, revision), label, true, true)
                    .debug_selector(|| "meeting-setup-cloud-action".into())
                    .h(px(40.))
                    .px(px(22.))
                    .text_size(px(14.))
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            if !this.accepts_transcription_action(revision)
                                || this.local_setup
                                || event.click_count() != 1
                                || shared::cloud_action(this.cloud) != Some(action)
                            {
                                return;
                            }
                            this.run_cloud_action(action, cx);
                            if action == CloudAction::UseCloud
                                && this.accepts_transcription_action(revision)
                                && this.settings.transcription.engine == Engine::Cloud
                            {
                                this.next(window, cx);
                            }
                        }),
                    )
            }))
            .when(self.cloud == CloudState::Offline, |el| {
                el.child(
                    small_button(
                        &paper,
                        "meeting-setup-cloud-retry",
                        tr::settings::meetings::transcription::retry(),
                        false,
                        true,
                    )
                    .on_click(cx.listener(|_, _, _, cx| shared::retry_capabilities(cx))),
                )
            })
            .into_any_element()
    }

    pub(crate) fn run_cloud_action(&mut self, action: shared::CloudAction, cx: &mut Context<Self>) {
        match action {
            shared::CloudAction::SignIn => cx.defer(shared::sign_in),
            shared::CloudAction::Upgrade => cx.defer(|cx| {
                crate::meetings_ui::cap_ai::open_upgrade(
                    None,
                    crate::meetings_ui::cap_ai::Host::Window,
                    cx,
                )
            }),
            shared::CloudAction::UseCloud if self.cloud.selectable() => {
                self.local_setup = false;
                self.update_settings(cx, |s| s.transcription.engine = Engine::Cloud)
            }
            shared::CloudAction::UseCloud => {}
        }
    }

    fn local_disclosure(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let paper = self.paper();
        let (label, icon) = if self.local_details {
            (
                tr::meeting_setup::transcription::show_less(),
                "icons/chevron-up.svg",
            )
        } else {
            (
                tr::meeting_setup::transcription::learn_more(),
                "icons/chevron-down.svg",
            )
        };
        div()
            .id("meeting-local-info")
            .debug_selector(|| "meeting-local-info".into())
            .role(gpui::Role::Button)
            .aria_label(label)
            .aria_expanded(self.local_details)
            .when(paper.keyboard, crate::ui::keyboard_nav::stop)
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .py(px(8.))
            .rounded_full()
            .text_size(px(13.))
            .text_color(paper.soft)
            .cursor_pointer()
            .hover(move |el| el.text_color(paper.ink).bg(paper.card))
            .child(label)
            .child(glyph(icon, 12., paper.soft))
            .on_click(cx.listener(|this, _, _, cx| {
                this.local_details = !this.local_details;
                cx.notify();
            }))
    }

    fn local_explanation(&self, notes: &shared::NotesModel) -> gpui::Stateful<Div> {
        let paper = self.paper();
        let size = shared::mega_size(notes.model.size);
        let rows: [(&str, SharedString); 3] = [
            (
                "icons/download.svg",
                tr::meeting_setup::transcription::local_download(size).into(),
            ),
            (
                "icons/lock.svg",
                tr::meeting_setup::transcription::local_device().into(),
            ),
            (
                "icons/cloud-upload.svg",
                tr::meeting_setup::transcription::local_ai().into(),
            ),
        ];
        div()
            .id("meeting-local-explanation")
            .debug_selector(|| "meeting-local-explanation".into())
            .role(gpui::Role::Group)
            .aria_label(shared::local_label())
            .aria_description(format!("{} {} {}", rows[0].1, rows[1].1, rows[2].1))
            .aria_live(gpui::Live::Polite)
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .pt(px(6.))
            .children(rows.into_iter().map(|(icon, body)| {
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .pt(px(2.))
                            .child(glyph(icon, 16., paper.soft)),
                    )
                    .child(
                        text(body, 13., 19., paper.ink)
                            .font_weight(FontWeight::NORMAL)
                            .flex_1()
                            .min_w_0(),
                    )
            }))
    }

    fn render_transcription(
        &self,
        local_model: Option<&shared::NotesModel>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let paper = self.paper();
        let (art, title, body, footer, switch_label, switch_icon) =
            if let Some(notes) = local_model.filter(|_| self.local_setup) {
                (
                    &doodles::LAPTOP,
                    shared::local_label(),
                    tr::meeting_setup::transcription::local_body(),
                    self.engine_footer_local(notes, cx),
                    tr::settings::meetings::transcription::cloud(),
                    "icons/cloud.svg",
                )
            } else {
                (
                    &doodles::CLOUD,
                    tr::settings::meetings::transcription::cloud(),
                    tr::meeting_setup::transcription::cloud_body(),
                    self.engine_footer_cloud(cx),
                    tr::meeting_setup::transcription::use_local(),
                    "icons/laptop.svg",
                )
            };
        let card = paper_card(&paper)
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .px(px(28.))
            .py(px(22.))
            .when(!self.local_details, |el| {
                el.child(self.doodle(art, 0, 100., 84., cx))
            })
            .child(
                div()
                    .text_size(px(18.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(paper.ink)
                    .child(if self.local_details {
                        shared::local_label()
                    } else {
                        title
                    }),
            )
            .when_some(local_model.filter(|_| self.local_details), |el, notes| {
                el.child(self.local_explanation(notes))
            })
            .when(!self.local_details, |el| {
                el.child(
                    text(body, 14., 20., paper.soft)
                        .max_w(px(368.))
                        .text_center(),
                )
            })
            .when(
                self.local_setup
                    && !self.local_details
                    && self.cloud != CloudState::SignedOut
                    && self.settings.notes.auto_generate,
                |el| {
                    el.child(
                        text(
                            tr::meeting_setup::transcription::local_summary(),
                            13.,
                            18.,
                            paper.soft,
                        )
                        .max_w(px(356.))
                        .text_center(),
                    )
                },
            )
            .when(self.local_setup, |el| el.child(self.local_disclosure(cx)))
            .when(self.local_setup || !self.local_details, |el| {
                el.child(
                    div()
                        .mt(px(8.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(footer),
                )
            });
        let revision = self.step_revision;
        let was_local = self.local_setup;
        let switch = div()
            .id("meeting-setup-switch-engine")
            .debug_selector(|| "meeting-setup-switch-engine".into())
            .role(gpui::Role::Button)
            .aria_label(switch_label)
            .when(paper.keyboard, crate::ui::keyboard_nav::stop)
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(12.))
            .py(px(8.))
            .rounded_full()
            .text_size(px(13.))
            .text_color(paper.ink)
            .cursor_pointer()
            .hover(move |el| el.bg(paper.card))
            .child(glyph(switch_icon, 15., paper.soft))
            .child(switch_label)
            .when(self.local_setup, |el| {
                el.child(glyph("icons/chevron-right.svg", 12., paper.soft))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.accepts_transcription_action(revision) || was_local != this.local_setup {
                    return;
                }
                if this.local_setup {
                    this.local_setup = false;
                    this.local_details = false;
                    cx.notify();
                } else {
                    this.choose_local(cx);
                }
            }));
        self.page()
            .id(("meeting-setup-transcription", revision))
            .gap(px(24.))
            .child(self.heading(
                tr::meeting_setup::transcription::title(),
                tr::meeting_setup::transcription::subtitle(),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .max_w(px(474.))
                    .child(card_slot(card))
                    .when(crate::meetings::device::slow(), |el| {
                        let note = if self.local_setup {
                            tr::settings::meetings::transcription::slow_model()
                        } else {
                            tr::settings::meetings::transcription::slow_device()
                        };
                        el.child(text(note, 12., 17., paper.soft).text_center())
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_center()
                            .child(switch)
                            .when(!self.local_setup, |el| {
                                el.child(div().w(px(1.)).h(px(13.)).bg(paper.track))
                                    .child(self.local_disclosure(cx))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn calendar_row(
        &self,
        first: bool,
        icon: &'static str,
        title: SharedString,
        detail: SharedString,
        detail_color: Hsla,
        trailing: AnyElement,
    ) -> gpui::Stateful<Div> {
        let paper = self.paper();
        div()
            .id(SharedString::from(format!(
                "meeting-setup-calendar-row-{icon}"
            )))
            .role(gpui::Role::Group)
            .aria_label(title.clone())
            .aria_description(detail.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.))
            .px(px(18.))
            .py(px(14.))
            .when(!first, |el| el.border_t(px(1.5)).border_color(paper.track))
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border(px(1.5))
                    .border_color(paper.track)
                    .child(shared::calendar_icon(icon, 17., paper.ink)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(19.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(paper.ink)
                            .truncate()
                            .child(title),
                    )
                    .child(text(detail, 12., 16., detail_color)),
            )
            .child(div().flex_none().child(trailing))
    }

    fn connected_mark(&self, cx: &Context<Self>) -> AnyElement {
        let paper = self.paper();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .child(self.mark(Mark::Granted, self.step_at, 22., cx))
            .child(text(
                tr::meeting_setup::calendar::connected(),
                13.,
                18.,
                paper.green,
            ))
            .into_any_element()
    }

    fn calendar_link_form(&self, cx: &mut Context<Self>) -> Div {
        let paper = self.paper();
        self.url_input.update(cx, |i, _| {
            i.set_placeholder(tr::settings::meetings::calendars::link_placeholder())
        });

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .child(text(
                tr::meeting_setup::calendar::link_body(),
                12.,
                17.,
                paper.soft,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(ui::TextInput::settings(
                        &self.theme,
                        "meeting-setup-link",
                        &self.url_input,
                    )))
                    .child({
                        let enabled = !self.url_draft.trim().is_empty();
                        small_button(
                            &paper,
                            "meeting-setup-link-connect",
                            tr::settings::meetings::calendars::connect(),
                            true,
                            enabled,
                        )
                        .debug_selector(|| "meeting-setup-link-connect".into())
                        .when(enabled, |el| {
                            el.on_click(
                                cx.listener(|this, _, window, cx| this.add_link(window, cx)),
                            )
                        })
                    }),
            )
            .children(
                self.add_error
                    .as_ref()
                    .map(|error| text(shared::add_error_text(error), 12., 16., paper.red)),
            )
    }

    fn render_account_picker(&self, source: &CalendarSource, cx: &mut Context<Self>) -> AnyElement {
        let paper = self.paper();
        let palette = Palette {
            text: paper.ink,
            muted: paper.soft,
            border: paper.track,
            inverse: paper.bg,
            ..Palette::new(&self.theme)
        };
        let SourceConfig::Account { provider, .. } = source.config else {
            return div().into_any_element();
        };
        let meetings = Meetings::global(cx);
        let m = meetings.read(cx);
        let phase = shared::source_phase(source, m.calendar_syncing());
        let busy = m.calendar_connect_state().busy() == Some(provider);
        let id = source.id.clone();
        let disconnect = quiet_link(
            &paper,
            "meeting-setup-account-disconnect",
            tr::settings::meetings::calendars::disconnect(),
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            Meetings::global(cx).update(cx, |m, cx| {
                if let Err(error) = m.remove_calendar(&id, cx) {
                    tracing::warn!(%error, "could not disconnect the calendar account");
                }
            });
        }));
        let header = self.calendar_row(
            true,
            accounts::icon(provider),
            accounts::name(provider).into(),
            shared::source_title(source).into(),
            paper.soft,
            disconnect.into_any_element(),
        );
        let body = if phase == SourcePhase::Synced && !source.status.calendars.is_empty() {
            self.pickers.render(
                source,
                palette,
                paper.keyboard.then_some(self.focus_handle()),
                |this| &mut this.pickers,
                cx,
            )
        } else {
            let retry_sign_in = phase == SourcePhase::Failed(SyncErrorKind::AccessDenied);
            let (message, color) = match phase {
                _ if busy => (tr::settings::meetings::accounts::waiting(), paper.soft),
                SourcePhase::Syncing => (tr::settings::meetings::calendars::syncing(), paper.soft),
                SourcePhase::Failed(SyncErrorKind::AccessDenied) => {
                    (tr::settings::meetings::accounts::sign_in_again(), paper.red)
                }
                SourcePhase::Failed(SyncErrorKind::Unsupported) => (
                    tr::settings::meetings::accounts::error_not_configured(),
                    paper.red,
                ),
                SourcePhase::Failed(kind) => (shared::sync_error_text(kind), paper.red),
                SourcePhase::Synced => (tr::settings::meetings::accounts::none_found(), paper.soft),
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(message, 13., 18., color))
                .when(phase != SourcePhase::Syncing, |el| {
                    let label = if busy {
                        tr::common::cancel()
                    } else if retry_sign_in {
                        tr::settings::meetings::accounts::reconnect()
                    } else {
                        tr::settings::meetings::calendars::retry()
                    };
                    el.child(
                        small_button(&paper, "meeting-setup-account-retry", label, false, true)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if busy {
                                    accounts::cancel(cx);
                                } else if retry_sign_in {
                                    accounts::connect(provider, cx);
                                } else {
                                    Meetings::global(cx).update(cx, |m, cx| m.sync_calendars(cx));
                                }
                            })),
                    )
                })
        };
        self.page()
            .gap(px(20.))
            .child(self.heading(
                tr::meeting_setup::calendar::title(),
                tr::settings::meetings::accounts::choose_body(),
                cx,
            ))
            .child(
                div().w_full().max_w(px(504.)).child(
                    paper_card(&paper)
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(header)
                        .child(
                            body.border_t_1()
                                .border_color(paper.track)
                                .pt(px(10.))
                                .mx(px(18.))
                                .pb(px(16.)),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_calendar(&self, cx: &mut Context<Self>) -> AnyElement {
        let paper = self.paper();
        let meetings = Meetings::global(cx);
        if let Some(source) = meetings
            .read(cx)
            .calendar_sources()
            .iter()
            .find(|s| s.needs_calendar_selection())
            .cloned()
        {
            return self.render_account_picker(&source, cx);
        }
        let (links, syncing, total, has_system) = {
            let m = meetings.read(cx);
            let syncing = m.calendar_syncing();
            let links: Vec<_> = m
                .calendar_sources()
                .iter()
                .filter(|s| matches!(s.config, SourceConfig::Ics { .. }))
                .map(|s| {
                    (
                        shared::source_title(s),
                        shared::source_phase(s, syncing),
                        m.upcoming_count(&s.id),
                    )
                })
                .collect();
            let total = m
                .upcoming_events(Utc::now(), chrono::Duration::days(14))
                .len();
            let has_system = m
                .calendar_sources()
                .iter()
                .any(|s| matches!(s.config, SourceConfig::System));
            (links, syncing, total, has_system)
        };
        let account_rows = accounts::rows(cx);
        let mut rows = Vec::new();
        for row in account_rows {
            let provider = row.provider;
            let detail = accounts::detail(&row);
            let detail_color = match &row.phase {
                Phase::Failed(_) => paper.red,
                Phase::Waiting | Phase::Finishing => paper.accent,
                _ => paper.soft,
            };
            let trailing: AnyElement = match accounts::action(&row.phase) {
                None => self.connected_mark(cx),
                Some(action) => small_button(
                    &paper,
                    gpui::ElementId::Name(
                        format!("meeting-setup-account-{}", accounts::slug(provider)).into(),
                    ),
                    accounts::action_label(action),
                    matches!(
                        action,
                        accounts::Action::Connect | accounts::Action::TryAgain
                    ),
                    row.phase.action_enabled(),
                )
                .aria_label(format!(
                    "{}, {}",
                    accounts::name(provider),
                    accounts::action_label(action)
                ))
                .when(!row.phase.action_enabled(), |button| {
                    button.role(gpui::Role::Status).aria_label(detail.clone())
                })
                .debug_selector(move || {
                    format!("meeting-setup-account-{}", accounts::slug(provider))
                })
                .when(row.phase.action_enabled(), |el| {
                    el.on_click(cx.listener(move |this, _, window, cx| {
                        if this.link_form != LinkForm::Closed {
                            this.close_link(window, cx);
                        }
                        accounts::run(action, provider, cx);
                    }))
                })
                .into_any_element(),
            };
            rows.push(self.calendar_row(
                rows.is_empty(),
                accounts::icon(provider),
                accounts::name(provider).into(),
                detail.into(),
                detail_color,
                trailing,
            ));
        }
        if cfg!(target_os = "macos") {
            let (detail, color): (&'static str, Hsla) = if self.calendar_requesting {
                (tr::meeting_setup::calendar::system_waiting(), paper.accent)
            } else if self.calendar == Access::Denied && !has_system {
                (tr::settings::meetings::calendars::error_access(), paper.red)
            } else {
                (
                    tr::meeting_setup::calendar::system_description(),
                    paper.soft,
                )
            };
            let trailing: AnyElement = if has_system {
                self.connected_mark(cx)
            } else if self.calendar_requesting {
                div().into_any_element()
            } else if self.calendar == Access::Denied {
                small_button(
                    &paper,
                    "meeting-setup-calendar-settings",
                    tr::settings::meetings::calendars::open_settings(),
                    false,
                    true,
                )
                .on_click(cx.listener(|_, _, _, _| shared::open_calendar_settings()))
                .into_any_element()
            } else {
                small_button(
                    &paper,
                    "meeting-setup-calendar-connect",
                    tr::meeting_setup::calendar::connect(),
                    true,
                    true,
                )
                .aria_label(format!(
                    "{}, {}",
                    tr::settings::meetings::calendars::system(),
                    tr::meeting_setup::calendar::connect()
                ))
                .on_click(cx.listener(|this, _, window, cx| this.connect_system(window, cx)))
                .into_any_element()
            };
            rows.push(self.calendar_row(
                rows.is_empty(),
                "icons/calendar.svg",
                tr::settings::meetings::calendars::system().into(),
                detail.into(),
                color,
                trailing,
            ));
        }

        let link_toggle = quiet_link(
            &paper,
            "meeting-setup-link-toggle",
            tr::meeting_setup::calendar::link_toggle(),
        )
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(glyph(
            if self.link_form == LinkForm::Other {
                "icons/chevron-down.svg"
            } else {
                "icons/chevron-right.svg"
            },
            12.,
            paper.soft,
        ))
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_link(LinkForm::Other, window, cx);
        }));
        let link_form = (self.link_form == LinkForm::Other).then(|| self.calendar_link_form(cx));

        let links_list = (!links.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .w_full()
                .children(links.into_iter().map(|(title, phase, upcoming)| {
                    let (status, color) = match phase {
                        SourcePhase::Syncing => (
                            tr::settings::meetings::calendars::syncing().to_string(),
                            paper.soft,
                        ),
                        SourcePhase::Failed(kind) => {
                            (shared::sync_error_text(kind).to_string(), paper.red)
                        }
                        SourcePhase::Synced => (
                            tr::settings::meetings::calendars::upcoming(upcoming),
                            paper.soft,
                        ),
                    };
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(self.mark(
                            if matches!(phase, SourcePhase::Synced) {
                                Mark::Granted
                            } else {
                                Mark::Pending
                            },
                            self.step_at,
                            20.,
                            cx,
                        ))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(paper.ink)
                                .truncate()
                                .child(title),
                        )
                        .child(text(status, 12., 16., color).truncate())
                }))
        });

        let summary: Div = if Meetings::global(cx).read(cx).calendar_sources().is_empty() {
            text(
                tr::meeting_setup::calendar::skip_note(),
                13.,
                18.,
                paper.soft,
            )
            .text_center()
        } else if syncing {
            text(
                tr::settings::meetings::calendars::syncing(),
                13.,
                18.,
                paper.soft,
            )
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(self.doodle(&doodles::CALENDAR, 200, 46., 40., cx))
                .child(text(
                    tr::settings::meetings::calendars::found(total),
                    13.,
                    18.,
                    paper.ink,
                ))
        };

        self.page()
            .gap(px(22.))
            .child(self.heading(
                tr::meeting_setup::calendar::title(),
                tr::meeting_setup::calendar::subtitle(),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(16.))
                    .w_full()
                    .max_w(px(540.))
                    .child(card_slot(
                        paper_card(&paper)
                            .w_full()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .children(rows),
                    ))
                    .children(links_list)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(10.))
                            .w_full()
                            .px(px(4.))
                            .child(link_toggle)
                            .children(link_form),
                    )
                    .child(div().pt(px(4.)).child(summary)),
            )
            .into_any_element()
    }

    fn render_navigation(
        &self,
        local_model: Option<&shared::NotesModel>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let paper = self.paper();
        let steps = self.steps();
        let current = steps
            .iter()
            .position(|step| *step == self.step)
            .unwrap_or(0);
        let disabled = !self.can_continue();
        let mic_only = self.step == Step::Permissions
            && !disabled
            && !self.audio.ready()
            && self.audio != Access::Unsupported;
        let selecting_calendars = self.selecting_calendars(cx);
        let skip = match self.step {
            Step::Calendar => {
                let meetings = Meetings::global(cx);
                let sources = meetings.read(cx).calendar_sources();
                sources.is_empty() || selecting_calendars
            }
            Step::Transcription => self.skipping_transcription(local_model),
            _ => false,
        };
        let (label, icon): (&'static str, &'static str) = match self.step {
            Step::Transcription if skip => (
                tr::meeting_setup::nav::later_transcription(),
                "icons/move-right.svg",
            ),
            _ if skip => (tr::meeting_setup::nav::skip(), "icons/move-right.svg"),
            Step::Calendar => (tr::meeting_setup::nav::done(), "icons/check.svg"),
            Step::Permissions if self.confirming_recording() => {
                use crate::meetings::StartSource;
                let label = match self.recording {
                    Some(
                        StartSource::Resume(_)
                        | StartSource::Into {
                            new_plain_note: false,
                            ..
                        },
                    ) => tr::documents::bar::record_more(),
                    _ => tr::documents::home::start_notes(),
                };
                (label, "icons/microphone.svg")
            }
            Step::Permissions if mic_only => {
                (tr::meeting_setup::nav::mic_only(), "icons/move-right.svg")
            }
            _ => (tr::meeting_setup::nav::next(), "icons/move-right.svg"),
        };
        let hint: &'static str = if self.step == Step::Permissions && !self.mic.ready() {
            tr::meeting_setup::nav::mic_needed()
        } else if self.step == Step::Permissions
            && !self.audio.ready()
            && self.audio != Access::Unsupported
        {
            tr::meeting_setup::nav::audio_missing()
        } else if self.confirming_recording()
            || self.local_details
            || selecting_calendars
            || (self.step == Step::Transcription && skip)
        {
            ""
        } else {
            tr::onboarding::nav::keyboard_hint()
        };
        let revision = self.step_revision;
        let advance_id = ("meeting-setup-continue", revision);
        let quiet = skip || (mic_only && !self.confirming_recording());
        let advance = if quiet {
            quiet_link(&paper, advance_id, label)
                .h(px(46.))
                .flex()
                .items_center()
        } else {
            primary_pill(&paper, advance_id, label, icon, disabled)
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .px(px(36.))
            .pb(px(18.))
            .pt(px(8.))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .child(div().flex_1().when(current > 0, |el| {
                        el.child(
                            quiet_link(&paper, "meeting-setup-back", tr::onboarding::nav::back())
                                .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                        )
                    }))
                    .child(pager(&paper, steps.len(), current))
                    .child(div().flex_1().h(px(46.)).flex().justify_end().when(
                        !self.previewing_local(),
                        |el| {
                            el.child(
                                advance
                                    .debug_selector(|| "meeting-setup-continue".into())
                                    .when(!disabled, |el| {
                                        el.on_click(cx.listener(
                                            move |this, event: &gpui::ClickEvent, window, cx| {
                                                if this
                                                    .accepts_advance(revision, event.click_count())
                                                {
                                                    this.next(window, cx);
                                                }
                                            },
                                        ))
                                    }),
                            )
                        },
                    )),
            )
            .child(text(hint, 11., 14., paper.soft))
            .into_any_element()
    }
}

impl Render for SetupWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keyboard = crate::ui::keyboard_nav::active(window, cx);
        #[cfg(not(test))]
        self.theme.refresh(window, cx, true);
        #[cfg(target_os = "windows")]
        let theme = self.theme;
        let paper = self.paper();
        let local_model = (self.step == Step::Transcription
            && (self.local_setup || self.local_details))
            .then(|| shared::notes_model(&self.settings));
        let content = match self.step {
            Step::Permissions => self.render_permissions(cx),
            Step::Transcription => self.render_transcription(local_model.as_ref(), cx),
            Step::Calendar => self.render_calendar(cx),
        };
        let offset = self.step_offset(self.step_at.elapsed(), cx);
        if offset != 0. {
            window.request_animation_frame();
        }
        let content = div()
            .relative()
            .left(px(offset))
            .min_h_full()
            .w_full()
            .child(content);
        let header = div()
            .id("meeting-setup-header")
            .h(px(HEADER_H))
            .flex_shrink_0()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .bg(paper.bg)
            .window_control_area(gpui::WindowControlArea::Drag);
        #[cfg(target_os = "windows")]
        let header = header.justify_end().child(ui::windows_caption_controls(
            theme,
            window.is_window_active(),
            false,
            true,
            false,
        ));
        #[cfg(not(target_os = "windows"))]
        let header = header
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.start_window_move()
            })
            .child(
                close_dot("meeting-setup-close")
                    .on_click(cx.listener(|_, _, _, cx| cx.defer(super::close))),
            );
        div()
            .id("meeting-setup")
            .track_focus(self.focus_handle())
            .child(crate::ui::keyboard_nav::pointer_watcher())
            .key_context("MeetingSetup")
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.))
            .bg(paper.bg)
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .font_weight(FontWeight::MEDIUM)
            .text_color(paper.ink)
            .child(header)
            .child(
                div()
                    .id(("meeting-setup-scroll", self.step.index()))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(self.render_navigation(local_model.as_ref(), cx))
    }
}
