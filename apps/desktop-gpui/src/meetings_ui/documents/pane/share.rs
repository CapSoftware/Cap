use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, ClipboardItem, Context, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    point, prelude::FluentBuilder, px, svg,
};

use super::{Pane, PaneAction};
use crate::{
    i18n::tr,
    meetings::share::{self, Outcome, ShareError, ShareOp, ShareState, Sharing, SharingEvent},
    meetings_ui::{
        cap_ai,
        documents::{
            after_queued_saves, commands, glass,
            menu::{Entry, OpenMenu},
            window::ToastAction,
        },
    },
    sign_in::{SignInEvent, SignInOutcome},
    theme::{Appearance, Theme},
};

pub(super) const SHARE_MENU: &str = "documents-share-menu";
pub(super) const CHECK_AFTER: Duration = Duration::from_millis(1200);

pub(super) fn share_error_text(
    error: &ShareError,
    with_transcript: bool,
    stopping: bool,
) -> SharedString {
    match error {
        ShareError::NotSignedIn => tr::documents::share::error_sign_in().into(),
        ShareError::RateLimited { retry_after_secs } => {
            if *retry_after_secs < 90 {
                tr::documents::notes::error_rate_limited_soon().into()
            } else {
                tr::documents::notes::error_rate_limited_minutes(
                    retry_after_secs.div_ceil(60) as usize
                )
                .into()
            }
        }
        ShareError::TooLong {
            fits_without_transcript: true,
        } => tr::documents::share::error_too_long_transcript().into(),
        ShareError::TooLong { .. } if with_transcript => {
            tr::documents::share::error_too_long_even().into()
        }
        ShareError::TooLong { .. } => tr::documents::share::error_too_long().into(),
        ShareError::NoOrganization => tr::documents::share::error_no_organization().into(),
        ShareError::Conflict => tr::documents::share::error_conflict().into(),
        ShareError::Unavailable => tr::documents::share::error_unavailable().into(),
        ShareError::Offline => tr::documents::notes::error_offline().into(),
        ShareError::NothingToShare => tr::documents::share::nothing().into(),
        ShareError::TranscriptUnreadable => tr::documents::share::error_transcript().into(),
        ShareError::Failed if stopping => tr::documents::share::error_stop_failed().into(),
        ShareError::Failed => tr::documents::share::error_failed().into(),
    }
}

pub(super) fn share_entries(
    state: &ShareState,
    changed: bool,
    has_my_notes: bool,
    has_transcript: bool,
    read_only: bool,
) -> Vec<Entry<PaneAction>> {
    let mut entries = Vec::new();
    if changed && !read_only {
        entries.push(Entry::disabled(tr::documents::share::changed()));
        entries.push(Entry::new(
            tr::documents::share::update(),
            PaneAction::ShareUpdate,
        ));
        entries.push(Entry::separator());
    }
    entries.push(Entry::new(
        tr::documents::share::copy_link(),
        PaneAction::ShareCopy,
    ));
    entries.push(Entry::new(
        tr::documents::share::open(),
        PaneAction::ShareOpen,
    ));
    if !read_only && (has_my_notes || has_transcript) {
        entries.push(Entry::separator());
    }
    if has_my_notes && !read_only {
        entries.push(
            Entry::new(
                tr::documents::share::include_my_notes(),
                PaneAction::ShareMyNotes(!state.include_my_notes),
            )
            .checked(state.include_my_notes),
        );
    }
    if has_transcript && !read_only {
        entries.push(
            Entry::new(
                tr::documents::share::include_transcript(),
                PaneAction::ShareTranscript(!state.include_transcript),
            )
            .checked(state.include_transcript),
        );
    }
    entries.push(Entry::separator());
    entries.push(Entry::new(tr::documents::share::stop(), PaneAction::ShareStop).danger());
    entries
}

impl Pane {
    fn share_op(&self, cx: &App) -> Option<ShareOp> {
        let id = &self.doc.as_ref()?.id;
        if self.share_asking.as_ref().is_some_and(|(doc, _)| doc == id) {
            return Some(ShareOp::Stop);
        }
        Sharing::try_global(cx)?.read(cx).running(id)
    }

    fn share_differs(&self) -> bool {
        self.share.link.is_some() && (self.share_changed.0 || self.share_changed.1)
    }

    pub(super) fn sync_share(&mut self) {
        self.share = self.doc.as_ref().map(ShareState::of).unwrap_or_default();
    }

    pub fn share_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(meta) = self.doc.as_ref() else {
            return;
        };
        if self.share_op(cx).is_some() {
            return;
        }
        if self.share.link.is_some() {
            self.open_share_menu(cx);
        } else if !meta.is_trashed() && share::available(cx) {
            if self.is_meeting() && self.notes_typed(cx) {
                self.choose_meeting_content(meta.id.clone(), window, cx);
            } else {
                self.share_now(ShareOp::Create, true, cx);
            }
        }
    }

    fn choose_meeting_content(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let has_summary = self.has_enhanced();
        let mut buttons = Vec::new();
        if has_summary {
            buttons.push(gpui::PromptButton::ok(tr::documents::share::share_summary()));
        }
        buttons.push(gpui::PromptButton::new(if has_summary {
            tr::documents::share::share_both()
        } else {
            tr::documents::share::share_my_notes()
        }));
        buttons.push(gpui::PromptButton::cancel(tr::common::cancel()));
        let answer = window.prompt(
            gpui::PromptLevel::Info,
            tr::documents::share::choose_content(),
            Some(if has_summary {
                tr::documents::share::review_summary()
            } else {
                tr::documents::share::no_summary()
            }),
            &buttons,
            cx,
        );
        let doc = id.clone();
        let task = cx.spawn(async move |this, cx| {
            let choice = answer.await.ok();
            this.update(cx, |this, cx| {
                this.share_asking = None;
                if this.doc_id().as_deref() == Some(&doc)
                    && this.share.link.is_none()
                    && !this.is_trashed()
                {
                    match (has_summary, choice) {
                        (true, Some(0)) => this.share_now(ShareOp::Create, true, cx),
                        (true, Some(1)) | (false, Some(0)) => {
                            this.share_now(ShareOp::MyNotes(true), true, cx)
                        }
                        _ => {}
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.share_asking = Some((id, task));
        cx.notify();
    }

    fn open_share_menu(&mut self, cx: &mut Context<Self>) {
        let Some(meta) = self.doc.as_ref() else {
            return;
        };
        let Some(anchor) = self.share_anchor.get() else {
            return;
        };
        let entries = share_entries(
            &self.share,
            self.share_differs(),
            self.is_meeting() && (self.notes_typed(cx) || self.share.include_my_notes),
            self.is_meeting() && (self.has_transcript(cx) || self.share.include_transcript),
            meta.is_trashed() || !share::available(cx),
        );
        self.menu = Some(OpenMenu {
            id: SHARE_MENU,
            position: anchor,
            entries,
        });
        cx.notify();
    }

    pub(super) fn run_share(
        &mut self,
        action: &PaneAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.share.link.clone() else {
            return;
        };
        match action {
            PaneAction::ShareCopy => {
                cx.write_to_clipboard(ClipboardItem::new_string(link.url));
                self.toast(tr::documents::share::link_copied(), cx);
            }
            PaneAction::ShareOpen => commands::open_link(&link.url, cx),
            PaneAction::ShareUpdate => self.share_now(ShareOp::Update, true, cx),
            PaneAction::ShareMyNotes(false) if !self.has_enhanced() => {
                self.stop_sharing(window, cx)
            }
            PaneAction::ShareMyNotes(on) => self.share_now(ShareOp::MyNotes(*on), true, cx),
            PaneAction::ShareTranscript(on) => self.share_now(ShareOp::Transcript(*on), true, cx),
            PaneAction::ShareStop => self.stop_sharing(window, cx),
            _ => {}
        }
    }

    fn share_now(&mut self, op: ShareOp, may_sign_in: bool, cx: &mut Context<Self>) {
        let Some(id) = self.doc_id() else {
            return;
        };
        if self.share_op(cx).is_some() {
            return;
        }
        let include = match op {
            ShareOp::Transcript(on) => on,
            ShareOp::Stop | ShareOp::Create => false,
            _ => self.share.link.is_some() && self.share.include_transcript,
        };
        if !crate::store::auth_snapshot().signed_in() {
            self.share_signed_out(id, op, include, may_sign_in, cx);
            return;
        }
        if let Some(at) = self.share_retry_at {
            let left = at.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                let error = ShareError::RateLimited {
                    retry_after_secs: left.as_secs().max(1),
                };
                self.toast(share_error_text(&error, include, false), cx);
                return;
            }
            self.share_retry_at = None;
        }
        self.share_signed_in = (!may_sign_in).then(|| id.clone());
        self.request_share(id, op, include, cx);
    }

    pub(in crate::meetings_ui::documents) fn request_share(
        &mut self,
        id: String,
        op: ShareOp,
        include_transcript: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(library) = self.library(cx) else {
            return;
        };
        self.flush_saves(cx);
        Sharing::global(cx).update(cx, |sharing, cx| {
            sharing.request(library, id, op, include_transcript, cx)
        });
        cx.notify();
    }

    fn share_signed_out(
        &mut self,
        id: String,
        op: ShareOp,
        include: bool,
        may_sign_in: bool,
        cx: &mut Context<Self>,
    ) {
        self.toast(
            share_error_text(&ShareError::NotSignedIn, include, false),
            cx,
        );
        if may_sign_in {
            self.share_after_sign_in = Some((id, op));
            cx.defer(cap_ai::sign_in);
        }
    }

    pub(super) fn on_sign_in(&mut self, event: &SignInEvent, cx: &mut Context<Self>) {
        let SignInEvent::Finished { outcome, .. } = event else {
            return;
        };
        let Some((id, op)) = self.share_after_sign_in.take() else {
            return;
        };
        if *outcome == SignInOutcome::SignedIn && self.doc_id().as_deref() == Some(id.as_str()) {
            self.share_now(op, false, cx);
        }
    }

    pub(super) fn on_sharing(&mut self, event: &SharingEvent, cx: &mut Context<Self>) {
        let SharingEvent::Finished { doc_id, op, result } = event else {
            cx.notify();
            return;
        };
        cx.notify();
        let after_sign_in = self
            .share_signed_in
            .take_if(|sent| *sent == *doc_id)
            .is_some();
        let open = self.doc_id().as_deref() == Some(doc_id.as_str());
        if open && let Some(state) = result.as_ref().ok().and_then(|outcome| outcome.state()) {
            if let Some(doc) = self.doc.as_mut() {
                state.store(doc);
            }
            self.share = state.clone();
            self.share_changed = (false, false);
            self.check_share(true, Duration::ZERO, cx);
        }
        match (op, result) {
            (ShareOp::Auto, Ok(Outcome::Shared { state, .. })) if open => {
                let Some(url) = state.link.as_ref().map(|link| link.url.clone()) else {
                    return;
                };
                let copy: ToastAction = Rc::new(move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                });
                self.show_toast(
                    tr::documents::share::link_created(),
                    Some((tr::documents::share::copy_link().into(), copy)),
                    cx,
                );
            }
            (ShareOp::Auto, _) => {}
            (ShareOp::Stop, Ok(_)) => self.toast(tr::documents::share::stopped(), cx),
            (ShareOp::Stop, Err(ShareError::NotSignedIn)) => {
                self.share_signed_out(doc_id.clone(), ShareOp::Stop, false, !after_sign_in, cx);
            }
            (ShareOp::Stop, Err(error)) => self.toast(share_error_text(error, false, true), cx),
            (
                _,
                Ok(Outcome::Shared {
                    state,
                    new_link,
                    replaced,
                }),
            ) => {
                let Some(url) = state.link.as_ref().map(|link| link.url.clone()) else {
                    return;
                };
                if !new_link {
                    self.toast(tr::documents::share::updated(), cx);
                    return;
                }
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                let message = if *replaced {
                    tr::documents::share::new_link()
                } else {
                    tr::documents::share::link_copied()
                };
                let open: ToastAction = Rc::new(move |_, cx| commands::open_link(&url, cx));
                self.show_toast(
                    message,
                    Some((tr::documents::share::open_link().into(), open)),
                    cx,
                );
            }
            (_, Ok(_)) => {}
            (op, Err(error)) => {
                let include = match op {
                    ShareOp::Transcript(on) => *on,
                    _ => self.share.include_transcript,
                };
                match error {
                    ShareError::NotSignedIn => {
                        // Signed in a moment ago and still refused: say so, and
                        // do not open the browser again.
                        self.share_signed_out(doc_id.clone(), *op, include, !after_sign_in, cx);
                        return;
                    }
                    ShareError::RateLimited { retry_after_secs } => {
                        self.share_retry_at =
                            Some(Instant::now() + Duration::from_secs(*retry_after_secs));
                    }
                    _ => {}
                }
                self.toast(share_error_text(error, include, false), cx);
            }
        }
    }

    fn show_toast(
        &self,
        message: impl Into<SharedString>,
        action: Option<(SharedString, ToastAction)>,
        cx: &mut Context<Self>,
    ) {
        let message = message.into();
        self.root
            .update(cx, |root, cx| root.show_toast(message, action, None, cx))
            .ok();
    }

    pub(in crate::meetings_ui::documents) fn stop_sharing(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.doc_id() else {
            return;
        };
        if self.share.link.is_none() || self.share_op(cx).is_some() {
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            tr::documents::share::confirm_stop(),
            Some(tr::documents::share::confirm_stop_detail()),
            &[
                gpui::PromptButton::ok(tr::documents::share::stop()),
                gpui::PromptButton::cancel(tr::common::cancel()),
            ],
            cx,
        );
        let doc = id.clone();
        let task = cx.spawn(async move |this, cx| {
            let confirmed = answer.await.ok() == Some(0);
            this.update(cx, |this, cx| {
                this.share_asking = None;
                if confirmed {
                    if crate::store::auth_snapshot().signed_in() {
                        this.request_share(doc, ShareOp::Stop, false, cx);
                    } else {
                        this.share_signed_out(doc, ShareOp::Stop, false, true, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.share_asking = Some((id, task));
        cx.notify();
    }

    pub(in crate::meetings_ui::documents) fn check_share(
        &mut self,
        transcript: bool,
        wait: Duration,
        cx: &mut Context<Self>,
    ) {
        if self.share.link.is_none() {
            self.share_changed = (false, false);
            self.share_check = None;
            self.share_check_transcript = false;
            return;
        }
        let (Some(id), Some(library)) = (self.doc_id(), self.library(cx)) else {
            return;
        };
        self.share_check_transcript =
            self.share.include_transcript && (transcript || self.share_check_transcript);
        let with_transcript = self.share_check_transcript;
        let include_my_notes = self.share.include_my_notes;
        self.share_check = Some(cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let transcript = if with_transcript {
                let Ok(load) = this.update(cx, |_, cx| commands::load_transcript(&id, cx)) else {
                    return;
                };
                load.await
            } else {
                None
            };
            let doc = id.clone();
            let prints = after_queued_saves(move || {
                share::fingerprints(&library, &doc, include_my_notes, transcript.as_deref())
            })
            .await
            .flatten();
            this.update(cx, |this, cx| {
                if with_transcript {
                    this.share_check_transcript = false;
                }
                if this.doc_id().as_deref() != Some(id.as_str()) {
                    return;
                }
                let Some(link) = this.share.link.as_ref() else {
                    return;
                };
                let changed = match prints {
                    Some((text, transcript)) => (
                        link.fingerprint != text,
                        if with_transcript {
                            link.transcript_fingerprint != transcript
                        } else {
                            this.share_changed.1
                        },
                    ),
                    None => (true, this.share_changed.1),
                };
                if changed != this.share_changed {
                    this.share_changed = changed;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub(in crate::meetings_ui::documents) fn render_share(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let meta = self.doc.as_ref()?;
        let shared = self.share.link.is_some();
        if !shared && (meta.is_trashed() || !share::available(cx)) {
            return None;
        }
        let palette = self.palette;
        let capsule = glass::Capsule::new(&palette);
        let op = self.share_op(cx);
        let busy = op.is_some();
        let changed = self.share_differs() && !busy;
        let label = match op {
            Some(ShareOp::Create | ShareOp::Auto) => tr::documents::share::creating(),
            Some(ShareOp::MyNotes(_)) if !shared => tr::documents::share::creating(),
            Some(ShareOp::Update | ShareOp::Transcript(_) | ShareOp::MyNotes(_)) => {
                tr::documents::share::updating()
            }
            _ if shared => tr::documents::share::shared(),
            _ => tr::documents::share::share(),
        };
        let menu_open = self.menu.as_ref().is_some_and(|menu| menu.id == SHARE_MENU);
        let anchor = self.share_anchor.clone();
        let probe = gpui::canvas(
            move |bounds, _, _| {
                anchor.set(Some(point(bounds.right(), bounds.bottom())));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        Some(
            div()
                .id("toolbar-share")
                .role(gpui::Role::Button)
                .when(palette.keyboard, crate::ui::keyboard_nav::stop)
                .aria_label(label)
                .when(changed, |el| {
                    el.aria_description(tr::documents::share::changed())
                })
                .when(changed && !menu_open, |el| {
                    el.tooltip(|_, cx| {
                        crate::ui::Tooltip::new(
                            &Theme::new(Appearance::Dark),
                            tr::documents::share::changed(),
                        )
                        .view(cx)
                    })
                })
                .relative()
                .h(px(30.))
                .pl(px(9.))
                .pr(px(11.))
                .mr(px(2.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .rounded_full()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(capsule.ink)
                .when(busy, |el| el.opacity(0.55).cursor_default())
                .when(!busy, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(palette.hover).text_color(capsule.hover_ink))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    svg()
                        .path("icons/link.svg")
                        .size(px(14.))
                        .flex_shrink_0()
                        .text_color(if shared {
                            palette.accent
                        } else {
                            palette.muted
                        }),
                )
                .child(div().whitespace_nowrap().child(label))
                .when(changed, |el| {
                    el.child(
                        div()
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(palette.warning),
                    )
                })
                .child(probe)
                .on_click(cx.listener(|this, _, window, cx| this.share_action(window, cx)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
impl Pane {
    pub fn share_status(&self) -> (bool, bool) {
        (self.share.link.is_some(), self.share_differs())
    }

    pub fn asks_to_sign_in(&self) -> bool {
        self.share_after_sign_in.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(entries: &[Entry<PaneAction>]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| {
                if entry.separator {
                    "-".to_string()
                } else {
                    entry.label.to_string()
                }
            })
            .collect()
    }

    #[test]
    fn the_shared_menu_leads_with_an_edit_not_sent_yet() {
        let state = ShareState::default();
        assert_eq!(
            labels(&share_entries(&state, false, false, true, false)),
            [
                "Copy link",
                "Open in browser",
                "-",
                "Include transcript",
                "-",
                "Stop sharing"
            ]
        );
        let changed = share_entries(&state, true, false, false, false);
        assert_eq!(
            labels(&changed),
            [
                "Changes not shared yet",
                "Update shared copy",
                "-",
                "Copy link",
                "Open in browser",
                "-",
                "Stop sharing"
            ]
        );
        assert_eq!(changed[0].action, None);
        assert_eq!(changed[1].action, Some(PaneAction::ShareUpdate));
        assert!(changed.last().unwrap().danger);
    }

    #[test]
    fn the_transcript_choice_shows_its_state_and_asks_for_the_other() {
        let off = share_entries(&ShareState::default(), false, false, true, false);
        assert!(!off[3].checked);
        assert_eq!(off[3].action, Some(PaneAction::ShareTranscript(true)));
        let on = ShareState {
            include_transcript: true,
            ..ShareState::default()
        };
        let on = share_entries(&on, false, false, true, false);
        assert!(on[3].checked);
        assert_eq!(on[3].action, Some(PaneAction::ShareTranscript(false)));
    }

    #[test]
    fn personal_notes_and_transcript_have_separate_choices() {
        let state = ShareState {
            include_transcript: true,
            ..ShareState::default()
        };
        let menu = share_entries(&state, false, true, true, false);
        assert_eq!(menu[3].label, "Include my notes");
        assert!(!menu[3].checked);
        assert_eq!(menu[3].action, Some(PaneAction::ShareMyNotes(true)));
        assert!(menu[4].checked);
        assert_eq!(menu[4].action, Some(PaneAction::ShareTranscript(false)));
    }

    #[test]
    fn a_trashed_note_can_only_reach_or_end_its_link() {
        assert_eq!(
            labels(&share_entries(
                &ShareState::default(),
                true,
                true,
                true,
                true
            )),
            ["Copy link", "Open in browser", "-", "Stop sharing"]
        );
    }

    #[test]
    fn every_failure_has_its_own_short_line() {
        let text = |error| share_error_text(&error, false, false).to_string();
        assert_eq!(
            text(ShareError::NotSignedIn),
            "Sign in to Cap to share this note."
        );
        assert_eq!(
            text(ShareError::RateLimited {
                retry_after_secs: 30
            }),
            "Too many requests. Try again in a minute."
        );
        assert_eq!(
            text(ShareError::RateLimited {
                retry_after_secs: 600
            }),
            "Too many requests. Try again in 10 minutes."
        );
        assert_eq!(
            text(ShareError::TooLong {
                fits_without_transcript: true
            }),
            "Too long to share with its transcript. It fits without it."
        );
        assert_eq!(
            text(ShareError::TooLong {
                fits_without_transcript: false
            }),
            "This note is too long to share."
        );
        assert_eq!(
            share_error_text(
                &ShareError::TooLong {
                    fits_without_transcript: false
                },
                true,
                false
            ),
            "This note is too long to share, even without its transcript."
        );
        assert_eq!(
            text(ShareError::NoOrganization),
            "Your account has no organization to share to."
        );
        assert_eq!(
            text(ShareError::Conflict),
            "This link now belongs to another account."
        );
        assert_eq!(
            text(ShareError::Unavailable),
            "Sharing notes isn't available on this server yet."
        );
        assert_eq!(
            text(ShareError::Offline),
            "Cap can't be reached. Check your connection."
        );
        assert_eq!(text(ShareError::NothingToShare), "Nothing to share yet");
        assert_eq!(
            text(ShareError::TranscriptUnreadable),
            "The transcript couldn't be read, so nothing was shared."
        );
        assert_eq!(
            text(ShareError::Failed),
            "The note couldn't be shared. Try again."
        );
        assert_eq!(
            share_error_text(&ShareError::Failed, false, true),
            "Sharing couldn't be stopped. Try again."
        );
    }
}
