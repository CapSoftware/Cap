use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::{Ask, SetupWindow};
use crate::{
    doodle::Doodle,
    i18n::tr,
    meetings_ui::settings::shared::{self, Access, glyph},
    onboarding_doodles as art,
    onboarding_window::{Paper, paper_card, paper_heading},
    permissions::OSPermission,
    ui::keyboard_nav,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Perm {
    Microphone,
    Audio,
}

impl Perm {
    pub(crate) const ALL: [Self; 2] = [Self::Microphone, Self::Audio];

    pub(crate) fn index(self) -> usize {
        self as usize
    }

    fn slug(self) -> &'static str {
        match self {
            Self::Microphone => "mic",
            Self::Audio => "audio",
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|perm| perm.slug() == slug)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Microphone => tr::meeting_setup::permissions::mic(),
            Self::Audio => tr::meeting_setup::permissions::audio(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Microphone => "icons/microphone.svg",
            Self::Audio => "icons/volume-2.svg",
        }
    }

    fn description(self, access: Access, ask: Ask) -> &'static str {
        match (self, access, ask) {
            (Self::Audio, Access::Unsupported, _) if cfg!(target_os = "linux") => {
                tr::meeting_setup::permissions::audio_linux()
            }
            (Self::Audio, Access::Unsupported, _) => {
                tr::meeting_setup::permissions::audio_old_macos()
            }
            (_, _, Ask::Waiting) => tr::meeting_setup::permissions::prompt_body(),
            (_, _, Ask::NoAnswer) => tr::meeting_setup::permissions::no_answer(),
            (Self::Microphone, _, Ask::InSettings) => {
                tr::meeting_setup::permissions::mic_settings()
            }
            (Self::Audio, _, Ask::InSettings) => tr::meeting_setup::permissions::audio_settings(),
            (Self::Microphone, Access::Denied, _) => tr::meeting_setup::permissions::mic_denied(),
            (Self::Audio, Access::Denied, _) => tr::meeting_setup::permissions::audio_denied(),
            (Self::Microphone, _, _) => tr::meeting_setup::permissions::mic_body(),
            (Self::Audio, _, _) => tr::meeting_setup::permissions::audio_body(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Pending,
    Granted,
}

impl Mark {
    pub(crate) fn doodle(self) -> &'static Doodle {
        match self {
            Self::Pending => &art::MARK_PENDING,
            Self::Granted => &art::MARK_GRANTED,
        }
    }
}

pub(super) fn sweep() -> (Access, Access) {
    (shared::audio_access(), shared::calendar_access())
}

impl SetupWindow {
    fn access(&self, perm: Perm) -> Access {
        match perm {
            Perm::Microphone => self.mic,
            Perm::Audio => self.audio,
        }
    }

    pub(super) fn reconcile_requests(&mut self) {
        for perm in Perm::ALL {
            let access = self.access(perm);
            if access.ready()
                || access == Access::Unsupported
                || (access == Access::Denied && self.asks[perm.index()] == Ask::NoAnswer)
            {
                self.asks[perm.index()] = Ask::Idle;
            }
        }
    }

    fn prompt(&self, cx: &App) -> Option<Perm> {
        let mic_requesting = crate::media_access::MediaAccess::global(cx)
            .read(cx)
            .requesting(OSPermission::Microphone);
        Perm::ALL.into_iter().find(|&perm| {
            !self.access(perm).ready()
                && (self.asks[perm.index()] == Ask::Waiting
                    || (perm == Perm::Microphone && mic_requesting))
        })
    }

    pub(super) fn render_permissions(&self, cx: &mut Context<Self>) -> AnyElement {
        let paper = Paper {
            keyboard: self.keyboard,
            ..Paper::new(&self.theme)
        };
        let prompt = self.prompt(cx);
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(36.))
            .py(px(24.))
            .gap(px(24.))
            .child(paper_heading(
                &paper,
                tr::meeting_setup::permissions::title(),
                None,
                self.step_at,
                true,
            ))
            .child(
                paper_card(&paper)
                    .w(px(504.))
                    .max_w_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .children(
                        Perm::ALL
                            .into_iter()
                            .map(|perm| self.permission_row(paper, perm, prompt, cx)),
                    ),
            )
            .into_any_element()
    }

    fn permission_row(
        &self,
        paper: Paper,
        perm: Perm,
        prompt: Option<Perm>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let access = self.access(perm);
        let ask = if access.ready() {
            Ask::Idle
        } else if prompt == Some(perm) {
            Ask::Waiting
        } else {
            self.asks[perm.index()]
        };
        let body = perm.description(access, ask);
        let status = match access {
            Access::Granted => Some(tr::meeting_setup::permissions::allowed()),
            Access::NotNeeded => Some(tr::meeting_setup::permissions::ready()),
            Access::Unsupported => Some(tr::meeting_setup::permissions::unavailable()),
            _ if ask == Ask::Waiting => Some(tr::meeting_setup::permissions::waiting()),
            _ => None,
        };
        div()
            .id(SharedString::from(format!(
                "meeting-perm-row-{}",
                perm.slug()
            )))
            .debug_selector(move || format!("meeting-perm-row-{}", perm.slug()))
            .role(gpui::Role::Group)
            .aria_label(perm.name())
            .aria_description(body)
            .w_full()
            .flex_none()
            .min_h(px(96.))
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(18.))
            .py(px(18.))
            .when(perm == Perm::Audio, |el| {
                el.border_t_1().border_color(paper.track)
            })
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(paper.track)
                    .child(glyph(perm.icon(), 17., paper.ink)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(19.))
                            .text_color(paper.ink)
                            .child(perm.name()),
                    )
                    .child(
                        div()
                            .debug_selector(move || {
                                format!("meeting-perm-description-{}", perm.slug())
                            })
                            .w_full()
                            .flex_none()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(paper.soft)
                            .child(body),
                    )
                    .when(
                        cfg!(target_os = "macos") && perm == Perm::Audio && ask == Ask::InSettings,
                        |el| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(paper.soft)
                                    .child(tr::meeting_setup::permissions::audio_restart()),
                            )
                        },
                    )
                    .when(perm == Perm::Audio && ask == Ask::NoAnswer, |el| {
                        el.child(
                            div()
                                .id("meeting-perm-settings-audio")
                                .debug_selector(|| "meeting-perm-settings-audio".into())
                                .role(gpui::Role::Button)
                                .aria_label(tr::meeting_setup::permissions::open_settings())
                                .when(paper.keyboard, keyboard_nav::stop)
                                .self_start()
                                .py(px(3.))
                                .text_size(px(12.))
                                .text_color(paper.ink)
                                .cursor_pointer()
                                .hover(|el| el.underline())
                                .child(tr::documents::health::open_settings())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.open_audio_settings(cx)),
                                ),
                        )
                    }),
            )
            .child(if let Some(label) = status {
                div()
                    .id(SharedString::from(format!(
                        "meeting-perm-status-{}",
                        perm.slug()
                    )))
                    .debug_selector(move || format!("meeting-perm-status-{}", perm.slug()))
                    .role(gpui::Role::Status)
                    .aria_live(gpui::Live::Polite)
                    .aria_label(label)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .max_w(px(142.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(if access.ready() {
                        paper.ink
                    } else {
                        paper.soft
                    })
                    .when(access.ready(), |el| {
                        el.child(glyph("icons/circle-check.svg", 17., paper.green))
                    })
                    .child(label)
            } else {
                let (label, accessible) = if ask == Ask::InSettings || access == Access::Denied {
                    (
                        tr::documents::health::open_settings(),
                        tr::meeting_setup::permissions::open_settings(),
                    )
                } else if ask == Ask::NoAnswer {
                    (
                        tr::meeting_setup::permissions::try_again(),
                        tr::meeting_setup::permissions::try_again(),
                    )
                } else {
                    let name = match perm {
                        Perm::Microphone => tr::meeting_setup::permissions::allow_mic(),
                        Perm::Audio => tr::meeting_setup::permissions::allow_audio(),
                    };
                    (tr::documents::health::allow(), name)
                };
                div()
                    .id(SharedString::from(format!(
                        "meeting-perm-action-{}",
                        perm.slug()
                    )))
                    .debug_selector(move || format!("meeting-perm-action-{}", perm.slug()))
                    .role(gpui::Role::Button)
                    .aria_label(accessible)
                    .aria_description(body)
                    .when(paper.keyboard && prompt.is_none(), keyboard_nav::stop)
                    .flex_none()
                    .min_w(px(80.))
                    .max_w(px(158.))
                    .py(px(8.))
                    .px(px(15.))
                    .text_center()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .rounded_full()
                    .text_color(paper.soft)
                    .bg(paper.bg)
                    .when(prompt.is_none(), |el| {
                        el.bg(paper.ink)
                            .text_color(paper.bg)
                            .cursor_pointer()
                            .hover(|el| el.opacity(0.88))
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.act(perm, window, cx)),
                            )
                    })
                    .child(label)
            })
    }

    fn act(&mut self, perm: Perm, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt(cx).is_some() || self.access(perm).ready() {
            return;
        }
        match perm {
            Perm::Microphone => self.request_microphone(cx),
            Perm::Audio if self.asks[perm.index()] == Ask::InSettings => {
                self.open_audio_settings(cx)
            }
            Perm::Audio => self.request_audio(window, cx),
        }
    }
}
