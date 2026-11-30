use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, point,
    prelude::FluentBuilder, px, svg,
};

use super::{Pane, PaneAction};
use crate::{
    i18n::tr,
    meetings::share::{self, ShareError, ShareLink, ShareState},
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

const SHARE_MENU: &str = "documents-share-menu";
/// How long after the last edit the open note is compared with its link.
pub(super) const CHECK_AFTER: Duration = Duration::from_millis(1200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShareOp {
    Create,
    Update,
    Transcript(bool),
    Stop,
}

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
        ShareError::Failed if stopping => tr::documents::share::error_stop_failed().into(),
        ShareError::Failed => tr::documents::share::error_failed().into(),
    }
}

/// The shared note's menu. An edit not sent yet leads it, quietly.
pub(super) fn share_entries(
    state: &ShareState,
    changed: bool,
    has_transcript: bool,
    trashed: bool,
) -> Vec<Entry<PaneAction>> {
    let mut entries = Vec::new();
    if changed && !trashed {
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
    if has_transcript && !trashed {
        entries.push(Entry::separator());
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
    fn share_op(&self) -> Option<ShareOp> {
        let id = &self.doc.as_ref()?.id;
        self.share_tasks.get(id).map(|(op, _)| *op)
    }

    fn share_differs(&self) -> bool {
        self.share.link.is_some() && (self.share_changed.0 || self.share_changed.1)
    }

    /// Takes the open note's share state from its meta. A link that
    /// appeared without this window asking was made after a meeting.
    pub(super) fn sync_share(&mut self, cx: &mut Context<Self>) {
        let Some(meta) = self.doc.as_ref() else {
            self.share = ShareState::default();
            return;
        };
        let state = ShareState::of(meta);
        let made_elsewhere = self.share.link.is_none()
            && state.link.is_some()
            && !self.share_tasks.contains_key(&meta.id);
        self.share = state;
        if made_elsewhere && let Some(link) = self.share.link.clone() {
            let copy: ToastAction = Rc::new(move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(link.url.clone()));
            });
            self.root
                .update(cx, |root, cx| {
                    root.show_toast(
                        tr::documents::share::link_created(),
                        Some((tr::documents::share::copy_link().into(), copy)),
                        None,
                        cx,
                    )
                })
                .ok();
        }
    }

    /// The Share control and its shortcut: one press makes the link, and a
    /// note that has one opens its menu.
    pub fn share_action(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(meta) = self.doc.as_ref() else {
            return;
        };
        if self.share_op().is_some() {
            return;
        }
        if self.share.link.is_some() {
            self.open_share_menu(cx);
        } else if !meta.is_trashed() {
            self.share_now(ShareOp::Create, true, cx);
        }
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
            meta.kind == cap_meetings::library::DocKind::Meeting && self.has_transcript(cx),
            meta.is_trashed(),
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
            PaneAction::ShareTranscript(on) => self.share_now(ShareOp::Transcript(*on), true, cx),
            PaneAction::ShareStop => self.stop_sharing(window, cx),
            _ => {}
        }
    }

    fn share_now(&mut self, op: ShareOp, may_sign_in: bool, cx: &mut Context<Self>) {
        let Some(id) = self.doc_id() else {
            return;
        };
        if self.share_tasks.contains_key(&id) {
            return;
        }
        let include = match op {
            ShareOp::Transcript(on) => on,
            _ => self.share.include_transcript,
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
        let Some(library) = self.library(cx) else {
            return;
        };
        self.flush_saves(cx);
        let transcript = (include && self.is_meeting()).then(|| commands::load_transcript(&id, cx));
        let doc = id.clone();
        let task = cx.spawn(async move |this, cx| {
            let transcript = match transcript {
                Some(task) => task.await,
                None => None,
            };
            let result = share::send(library, doc.clone(), transcript, cx).await;
            this.update(cx, |this, cx| {
                this.finish_share(doc, op, include, result, cx)
            })
            .ok();
        });
        self.share_tasks.insert(id, (op, task));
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

    /// Signing in from the Share control finishes what it started.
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

    fn finish_share(
        &mut self,
        id: String,
        op: ShareOp,
        include: bool,
        result: Result<(ShareLink, bool), ShareError>,
        cx: &mut Context<Self>,
    ) {
        self.share_tasks.remove(&id);
        cx.notify();
        let (link, created) = match result {
            Ok(sent) => sent,
            Err(error) => {
                match &error {
                    ShareError::NotSignedIn => {
                        self.share_signed_out(id, op, include, true, cx);
                        return;
                    }
                    ShareError::RateLimited { retry_after_secs } => {
                        self.share_retry_at =
                            Some(Instant::now() + Duration::from_secs(*retry_after_secs));
                    }
                    _ => {}
                }
                self.toast(share_error_text(&error, include, false), cx);
                return;
            }
        };
        let before = self
            .store
            .read(cx)
            .get(&id)
            .map(ShareState::of)
            .unwrap_or_default();
        let state = before.shared(link.clone(), include);
        if let Some(doc) = self.doc.as_mut().filter(|doc| doc.id == id) {
            state.store(doc);
            self.share = state.clone();
            self.share_changed = (false, false);
        }
        self.store.update(cx, |store, cx| {
            store.update_meta(&id, move |meta| state.store(meta), cx)
        });
        let new_link = before.link.is_none() || created;
        if !new_link {
            self.toast(tr::documents::share::updated(), cx);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(link.url.clone()));
        let message = if before.link.is_some() {
            tr::documents::share::new_link()
        } else {
            tr::documents::share::link_copied()
        };
        let url = link.url;
        let open: ToastAction = Rc::new(move |_, cx| commands::open_link(&url, cx));
        self.root
            .update(cx, |root, cx| {
                root.show_toast(
                    message,
                    Some((tr::documents::share::open_link().into(), open)),
                    None,
                    cx,
                )
            })
            .ok();
    }

    fn stop_sharing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.doc_id() else {
            return;
        };
        if self.share.link.is_none() || self.share_tasks.contains_key(&id) {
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
            let result = if answer.await.ok() == Some(0) {
                let request = share::unpublish(share::document_id(&doc));
                Some(
                    gpui_tokio::Tokio::spawn(cx, request)
                        .await
                        .unwrap_or(Err(ShareError::Failed)),
                )
            } else {
                None
            };
            this.update(cx, |this, cx| this.finish_stop(doc, result, cx))
                .ok();
        });
        self.share_tasks.insert(id, (ShareOp::Stop, task));
        cx.notify();
    }

    fn finish_stop(
        &mut self,
        id: String,
        result: Option<Result<bool, ShareError>>,
        cx: &mut Context<Self>,
    ) {
        self.share_tasks.remove(&id);
        cx.notify();
        match result {
            None => {}
            Some(Ok(_)) => {
                let state = self
                    .store
                    .read(cx)
                    .get(&id)
                    .map(ShareState::of)
                    .unwrap_or_default()
                    .stopped();
                if let Some(doc) = self.doc.as_mut().filter(|doc| doc.id == id) {
                    state.store(doc);
                    self.share = state.clone();
                    self.share_changed = (false, false);
                }
                self.store.update(cx, |store, cx| {
                    store.update_meta(&id, move |meta| state.store(meta), cx)
                });
                self.toast(tr::documents::share::stopped(), cx);
            }
            Some(Err(error)) => self.toast(share_error_text(&error, false, true), cx),
        }
    }

    /// Compares the open note with what its link holds, off the main thread
    /// and only for a note that has a link. The transcript is read again
    /// only when asked, never for an edit to the text.
    pub(super) fn check_share(&mut self, transcript: bool, wait: Duration, cx: &mut Context<Self>) {
        if self.share.link.is_none() {
            self.share_changed = (false, false);
            self.share_check = None;
            self.share_check_transcript = false;
            return;
        }
        let (Some(id), Some(library)) = (self.doc_id(), self.library(cx)) else {
            return;
        };
        self.share_check_transcript |= transcript && self.share.include_transcript;
        self.share_check = Some(cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let Ok(load) = this.update(cx, |this, cx| {
                std::mem::take(&mut this.share_check_transcript)
                    .then(|| commands::load_transcript(&id, cx))
            }) else {
                return;
            };
            let with_transcript = load.is_some();
            let transcript = match load {
                Some(task) => task.await,
                None => None,
            };
            let doc = id.clone();
            let prints = after_queued_saves(move || {
                share::fingerprints(&library, &doc, transcript.as_ref())
            })
            .await
            .flatten();
            this.update(cx, |this, cx| {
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

    pub(super) fn render_share(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let meta = self.doc.as_ref()?;
        let shared = self.share.link.is_some();
        if meta.is_trashed() && !shared {
            return None;
        }
        let palette = self.palette;
        let capsule = glass::Capsule::new(&palette);
        let op = self.share_op();
        let busy = op.is_some();
        let changed = self.share_differs() && !busy;
        let label = match op {
            Some(ShareOp::Create) => tr::documents::share::creating(),
            Some(ShareOp::Update | ShareOp::Transcript(_)) => tr::documents::share::updating(),
            _ if shared => tr::documents::share::shared(),
            _ => tr::documents::share::share(),
        };
        let menu_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.id == SHARE_MENU);
        let anchor = self.share_anchor.clone();
        let probe = gpui::canvas(
            move |bounds, _, _| {
                anchor.set(Some(point(bounds.left(), bounds.bottom() + px(6.))));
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
    /// Whether the open note has a link, and whether it differs from it.
    pub fn share_status(&self) -> (bool, bool) {
        (self.share.link.is_some(), self.share_differs())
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
            labels(&share_entries(&state, false, true, false)),
            [
                "Copy link",
                "Open in browser",
                "-",
                "Include transcript",
                "-",
                "Stop sharing"
            ]
        );
        let changed = share_entries(&state, true, false, false);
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
        let off = share_entries(&ShareState::default(), false, true, false);
        assert!(!off[3].checked);
        assert_eq!(off[3].action, Some(PaneAction::ShareTranscript(true)));
        let on = ShareState {
            include_transcript: true,
            link: None,
        };
        let on = share_entries(&on, false, true, false);
        assert!(on[3].checked);
        assert_eq!(on[3].action, Some(PaneAction::ShareTranscript(false)));
    }

    #[test]
    fn a_trashed_note_can_only_reach_or_end_its_link() {
        assert_eq!(
            labels(&share_entries(&ShareState::default(), true, true, true)),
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
            text(ShareError::Failed),
            "The note couldn't be shared. Try again."
        );
        assert_eq!(
            share_error_text(&ShareError::Failed, false, true),
            "Sharing couldn't be stopped. Try again."
        );
    }
}
