//! The permissions step: one permission at a time on the right, the checklist
//! on the left, in the paper-and-ink look of Cap's Chrome extension pages.
//!
//! Only presentation and focus live here. Requests, polling and the
//! grant/denied classification are still `OnboardingWindow::act`, the poll
//! task and [`PermissionsState`](crate::permissions_ui::PermissionsState).

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgb,
    rgba,
};

use super::OnboardingWindow;
use crate::doodle::{self, Doodle, Palette};
use crate::i18n::tr;
use crate::onboarding_doodles as art;
use crate::permissions::{self, OSPermission, OSPermissionStatus, PERMISSION_COUNT};
use crate::permissions_ui::RowAction;
use crate::theme::Theme;

/// How long a freshly granted permission stays on stage, check drawn, before
/// the next one slides in.
const ADVANCE_AFTER: Duration = Duration::from_millis(1400);
const LIST_W: f32 = 296.;
const STAGE_W: f32 = 420.;

#[derive(Clone, Copy)]
pub struct Paper {
    pub bg: Hsla,
    pub card: Hsla,
    pub ink: Hsla,
    pub soft: Hsla,
    pub accent: Hsla,
    pub red: Hsla,
    pub green: Hsla,
    pub track: Hsla,
    /// Keyboard mode (Tab was pressed): buttons drawn from this paper are
    /// tab stops with a focus ring. Off for the mouse.
    pub keyboard: bool,
}

impl Paper {
    pub fn new(theme: &Theme) -> Self {
        if theme.is_dark() {
            Self {
                bg: rgb(0x18181b).into(),
                card: rgba(0xffffff0d).into(),
                ink: rgb(0xf2f2f3).into(),
                soft: rgb(0xa2a2ac).into(),
                accent: rgb(0x4d8dff).into(),
                red: rgb(0xff6369).into(),
                green: rgb(0x3dd68c).into(),
                track: rgb(0x3a3a40).into(),
                keyboard: false,
            }
        } else {
            Self {
                bg: rgb(0xfbfaf7).into(),
                card: rgba(0xffffffa6).into(),
                ink: rgb(0x20242c).into(),
                soft: rgb(0x656974).into(),
                accent: rgb(0x4785ff).into(),
                red: rgb(0xe5484d).into(),
                green: rgb(0x2f9e69).into(),
                track: rgb(0xdcdcd4).into(),
                keyboard: false,
            }
        }
    }

    pub fn palette(&self) -> Palette {
        Palette {
            ink: self.ink,
            soft: self.soft,
            accent: self.accent,
            red: self.red,
            green: self.green,
            track: self.track,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Permission(OSPermission),
    AllSet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Pending,
    Active,
    Granted,
    Skipped,
}

pub(super) struct StageState {
    /// Pinned by a row click, or by a grant landing on the permission on
    /// stage (held for [`ADVANCE_AFTER`]). `None` follows the first
    /// permission still to do.
    focused: Option<OSPermission>,
    skipped: Vec<OSPermission>,
    pub(super) waiting_on: Option<OSPermission>,
    shown: Option<(Stage, bool)>,
    shown_at: Instant,
    marks: [(Mark, Instant); PERMISSION_COUNT],
    granted: [bool; PERMISSION_COUNT],
    page_at: Instant,
    keys_at_launch: bool,
    advance: Option<gpui::Task<()>>,
}

impl StageState {
    pub(super) fn new(granted: [bool; PERMISSION_COUNT]) -> Self {
        let now = Instant::now();
        Self {
            focused: None,
            skipped: Vec::new(),
            waiting_on: None,
            shown: None,
            shown_at: now,
            marks: [(Mark::Pending, now); PERMISSION_COUNT],
            granted,
            page_at: now,
            keys_at_launch: granted[index(OSPermission::InputMonitoring)]
                && permissions::note_launch_grants(),
            advance: None,
        }
    }
}

fn index(permission: OSPermission) -> usize {
    OSPermission::ALL
        .iter()
        .position(|&candidate| candidate == permission)
        .unwrap_or(0)
}

struct Copy {
    title: &'static str,
    body: &'static str,
    done_title: &'static str,
    done_body: &'static str,
    allow: &'static str,
    doodle: &'static Doodle,
}

fn copy_for(permission: OSPermission) -> Copy {
    match permission {
        OSPermission::ScreenRecording => Copy {
            title: tr::permission::onboarding::screen::title(),
            body: tr::permission::onboarding::screen::body(),
            done_title: tr::permission::onboarding::screen::done_title(),
            done_body: tr::permission::onboarding::screen::done_body(),
            allow: tr::permission::onboarding::screen::allow(),
            doodle: &art::SCREEN,
        },
        OSPermission::Accessibility => Copy {
            title: tr::permission::onboarding::accessibility::title(),
            body: tr::permission::onboarding::accessibility::body(),
            done_title: tr::permission::onboarding::accessibility::done_title(),
            done_body: tr::permission::onboarding::accessibility::done_body(),
            allow: tr::permission::onboarding::accessibility::allow(),
            doodle: &art::CURSOR,
        },
        OSPermission::InputMonitoring => Copy {
            title: tr::permission::onboarding::keystrokes::title(),
            body: tr::permission::onboarding::keystrokes::body(),
            done_title: tr::permission::onboarding::keystrokes::done_title(),
            done_body: tr::permission::onboarding::keystrokes::done_body(),
            allow: tr::permission::onboarding::keystrokes::allow(),
            doodle: &art::KEYBOARD,
        },
        OSPermission::Microphone => Copy {
            title: tr::permission::onboarding::microphone::title(),
            body: tr::permission::onboarding::microphone::body(),
            done_title: tr::permission::onboarding::microphone::done_title(),
            done_body: tr::permission::onboarding::microphone::done_body(),
            allow: tr::permission::onboarding::microphone::allow(),
            doodle: &art::MICROPHONE,
        },
        OSPermission::Camera => Copy {
            title: tr::permission::onboarding::camera::title(),
            body: tr::permission::onboarding::camera::body(),
            done_title: tr::permission::onboarding::camera::done_title(),
            done_body: tr::permission::onboarding::camera::done_body(),
            allow: tr::permission::onboarding::camera::allow(),
            doodle: &art::CAMERA,
        },
    }
}

fn keys_need_relaunch(keys_at_launch: bool, status: OSPermissionStatus) -> bool {
    !keys_at_launch && status == OSPermissionStatus::Granted
}

impl OnboardingWindow {
    fn keys_need_relaunch(&self) -> bool {
        keys_need_relaunch(
            self.stage.keys_at_launch,
            self.state.status(OSPermission::InputMonitoring),
        )
    }

    /// The card is waiting on System Settings for `permission`. On macOS
    /// 27.3 a Screen Recording grant made with + only lands after a restart,
    /// so once the user has been sent there the card keeps saying so (with
    /// the Relaunch hint) even after they visit another step and come back.
    fn waiting_for(&self, permission: OSPermission) -> bool {
        self.stage.waiting_on == Some(permission)
            || (permission == OSPermission::ScreenRecording
                && self.state.settings_only()
                && self.state.relaunch_hint())
    }

    fn is_skipped(&self, permission: OSPermission) -> bool {
        self.stage.skipped.contains(&permission)
    }

    pub(super) fn current_stage(&self) -> Stage {
        let shown: Vec<(OSPermission, OSPermissionStatus)> = self.state.shown().collect();
        if let Some(focused) = self.stage.focused
            && shown.iter().any(|(permission, _)| *permission == focused)
        {
            return Stage::Permission(focused);
        }
        shown
            .iter()
            .find(|(permission, status)| !status.permitted() && !self.is_skipped(*permission))
            .map(|(permission, _)| Stage::Permission(*permission))
            .unwrap_or(Stage::AllSet)
    }

    /// Reconcile focus, marks and entrance clocks with the latest grants.
    /// Called from `render`, so every path that folds in a sweep is covered.
    pub(super) fn sync_stage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let granted: [bool; PERMISSION_COUNT] =
            std::array::from_fn(|i| self.state.status(OSPermission::ALL[i]).permitted());
        for (i, &permission) in OSPermission::ALL.iter().enumerate() {
            if !granted[i] || self.stage.granted[i] {
                continue;
            }
            if self.stage.waiting_on == Some(permission) {
                self.stage.waiting_on = None;
            }
            // The grant already moved `current_stage` on to the next missing
            // permission, so the card the user was looking at is the shown one.
            let on_screen = self.stage.shown.map(|(stage, _)| stage);
            if on_screen == Some(Stage::Permission(permission))
                || self.current_stage() == Stage::Permission(permission)
            {
                self.stage.focused = Some(permission);
                self.stage.advance = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(ADVANCE_AFTER).await;
                    this.update(cx, |this, cx| {
                        if this.stage.focused == Some(permission) {
                            this.stage.focused = None;
                            cx.notify();
                        }
                        this.stage.advance = None;
                    })
                    .ok();
                }));
            }
        }
        self.stage.granted = granted;

        let stage = self.current_stage();
        let stage_done = match stage {
            Stage::Permission(permission) => granted[index(permission)],
            Stage::AllSet => true,
        };
        if self.stage.shown != Some((stage, stage_done)) {
            if self
                .stage
                .shown
                .is_none_or(|(previous, _)| previous != stage)
            {
                self.stage.shown_at = now;
            }
            self.stage.shown = Some((stage, stage_done));
        }
        if let Stage::Permission(on_stage) = stage
            && self
                .stage
                .waiting_on
                .is_some_and(|waiting| waiting != on_stage)
        {
            self.stage.waiting_on = None;
        }
        if let Some(waiting) = self.stage.waiting_on
            && !waiting.required()
            && self.pending.is_none()
            && self.state.status(waiting) == OSPermissionStatus::Denied
        {
            self.stage.waiting_on = None;
        }
        for (i, &permission) in OSPermission::ALL.iter().enumerate() {
            let mark = if granted[i] {
                Mark::Granted
            } else if self.is_skipped(permission) {
                Mark::Skipped
            } else if stage == Stage::Permission(permission) {
                Mark::Active
            } else {
                Mark::Pending
            };
            if self.stage.marks[i].0 != mark {
                self.stage.marks[i] = (mark, now);
            }
        }
    }

    fn focus_permission(&mut self, permission: OSPermission, cx: &mut Context<Self>) {
        self.stage.advance = None;
        self.stage.focused = Some(permission);
        self.stage.skipped.retain(|&skipped| skipped != permission);
        cx.notify();
    }

    fn skip_permission(&mut self, permission: OSPermission, cx: &mut Context<Self>) {
        if permission.required() {
            return;
        }
        self.stage.advance = None;
        if !self.is_skipped(permission) {
            self.stage.skipped.push(permission);
        }
        if self.stage.focused == Some(permission) {
            self.stage.focused = None;
        }
        if self.stage.waiting_on == Some(permission) {
            self.stage.waiting_on = None;
        }
        cx.notify();
    }

    pub(super) fn render_permissions(&self, cx: &mut Context<Self>) -> AnyElement {
        let paper = Paper::new(&self.theme);
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(40.))
            .py(px(24.))
            .gap(px(44.))
            .child(self.render_checklist(&paper, cx))
            .child(self.render_stage(&paper, cx))
            .into_any_element()
    }

    fn render_checklist(&self, paper: &Paper, cx: &mut Context<Self>) -> Div {
        let (title, lede) = if self.permissions_only {
            (
                tr::permission::onboarding::checklist::regained_title(),
                tr::permission::onboarding::checklist::regained_lede(),
            )
        } else {
            (
                tr::permission::onboarding::checklist::title(),
                tr::permission::onboarding::checklist::lede(),
            )
        };
        let stage = self.current_stage();
        div()
            .flex()
            .flex_col()
            .w(px(LIST_W))
            .flex_none()
            .child(
                div()
                    .text_size(px(28.))
                    .line_height(px(34.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(paper.ink)
                    .child(title),
            )
            .child(div().mt(px(2.)).child(doodle::doodle(
                &art::UNDERLINE,
                paper.palette(),
                self.stage.page_at,
                !self.animated,
                132.,
                12.,
            )))
            .child(
                div()
                    .mt(px(10.))
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(paper.soft)
                    .child(lede),
            )
            .child(div().mt(px(26.)).flex().flex_col().gap(px(6.)).children(
                self.state.shown().map(|(permission, status)| {
                    self.render_check_row(
                        paper,
                        permission,
                        status,
                        stage == Stage::Permission(permission),
                        cx,
                    )
                }),
            ))
    }

    fn render_check_row(
        &self,
        paper: &Paper,
        permission: OSPermission,
        status: OSPermissionStatus,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (mark, mark_at) = self.stage.marks[index(permission)];
        let doodle = match mark {
            Mark::Pending => &art::MARK_PENDING,
            Mark::Active => &art::MARK_ACTIVE,
            Mark::Granted => &art::MARK_GRANTED,
            Mark::Skipped => &art::MARK_SKIPPED,
        };
        let (caption, caption_color) = if status.permitted() {
            (tr::permission::onboarding::status::allowed(), paper.green)
        } else if self.is_skipped(permission) {
            (tr::permission::onboarding::status::skipped(), paper.soft)
        } else if status == OSPermissionStatus::Denied {
            (tr::permission::onboarding::status::off(), paper.red)
        } else if permission.required() {
            (tr::permission::onboarding::status::required(), paper.soft)
        } else {
            (tr::permission::onboarding::status::optional(), paper.soft)
        };
        let paper = *paper;
        div()
            .id(SharedString::from(format!(
                "perm-row-{}",
                permission.label()
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .h(px(56.))
            .px(px(12.))
            .rounded(px(14.))
            .border(px(1.5))
            .border_color(if active {
                paper.ink
            } else {
                gpui::transparent_black()
            })
            .when(active, |row| row.bg(paper.card))
            .when(!active, |row| {
                row.cursor_pointer()
                    .hover(move |row| row.bg(paper.card))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.focus_permission(permission, cx)),
                    )
            })
            .child(doodle::doodle(
                doodle,
                paper.palette(),
                mark_at,
                !self.animated,
                30.,
                30.,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(paper.ink)
                            .truncate()
                            .child(permission.display_name()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(caption_color)
                            .truncate()
                            .child(caption),
                    ),
            )
            .into_any_element()
    }

    fn render_stage(&self, paper: &Paper, cx: &mut Context<Self>) -> AnyElement {
        let stage = self.current_stage();
        let shown_at = self.stage.shown_at;
        let still = !self.animated;
        let card = div()
            .id("perm-stage")
            .flex()
            .flex_col()
            .items_center()
            .w(px(STAGE_W))
            .flex_none()
            .min_h(px(420.))
            .justify_center()
            .px(px(36.))
            .py(px(30.))
            .rounded(px(24.))
            .border(px(1.5))
            .border_color(paper.track)
            .bg(paper.card);

        let card = match stage {
            Stage::AllSet if self.keys_need_relaunch() => card
                .child(doodle::doodle(
                    &art::ALL_SET,
                    paper.palette(),
                    shown_at,
                    still,
                    168.,
                    146.,
                ))
                .child(stage_title(
                    paper,
                    tr::permission::onboarding::relaunch::title(),
                ))
                .child(stage_body(
                    paper,
                    tr::permission::onboarding::relaunch::keystrokes_body(),
                ))
                .child(div().mt(px(24.)).child(paper_button(
                    paper,
                    "perm-relaunch-done",
                    tr::onboarding::nav::relaunch(),
                    true,
                    true,
                    cx.listener(|_, _, _, cx| permissions::relaunch(cx)),
                ))),
            Stage::AllSet => card
                .child(doodle::doodle(
                    &art::ALL_SET,
                    paper.palette(),
                    shown_at,
                    still,
                    168.,
                    146.,
                ))
                .child(stage_title(
                    paper,
                    tr::permission::onboarding::all_set::title(),
                ))
                .child(stage_body(
                    paper,
                    if self.permissions_only {
                        tr::permission::onboarding::all_set::regained()
                    } else {
                        tr::permission::onboarding::all_set::body()
                    },
                )),
            Stage::Permission(permission) => {
                let copy = copy_for(permission);
                let status = self.state.status(permission);
                let granted = status.permitted();
                let card = card
                    .child(doodle::doodle(
                        copy.doodle,
                        paper.palette(),
                        shown_at,
                        still,
                        168.,
                        146.,
                    ))
                    .child(stage_title(
                        paper,
                        if granted {
                            copy.done_title
                        } else if self.waiting_for(permission) && permission.required() {
                            tr::permission::onboarding::switch_on_title()
                        } else {
                            copy.title
                        },
                    ));
                if granted {
                    let done_body = if permission == OSPermission::InputMonitoring
                        && self.keys_need_relaunch()
                    {
                        tr::permission::onboarding::relaunch::later()
                    } else {
                        copy.done_body
                    };
                    card.child(stage_body(paper, done_body)).child(allowed_pill(
                        paper,
                        self.stage.marks[index(permission)].1,
                        still,
                    ))
                } else {
                    self.render_stage_actions(card, paper, permission, status, &copy, cx)
                }
            }
        };

        card.into_any_element()
    }

    fn render_stage_actions(
        &self,
        card: gpui::Stateful<Div>,
        paper: &Paper,
        permission: OSPermission,
        status: OSPermissionStatus,
        copy: &Copy,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let action = self.state.action(permission);
        let busy = self.pending.is_some();
        let waiting = self.waiting_for(permission);
        let guided = crate::permission_guide::eligible(permission);
        let waiting_required = waiting && permission.required();
        let settings_only = self.state.settings_only();
        let body = if waiting && permission == OSPermission::InputMonitoring {
            tr::permission::onboarding::hint::input_monitoring_plus()
        } else if waiting_required && settings_only {
            tr::permission::onboarding::hint::add_with_plus()
        } else if waiting_required && guided {
            tr::permission::onboarding::hint::drag_into_list()
        } else if waiting_required {
            tr::permission::onboarding::hint::find_in_list()
        } else if status == OSPermissionStatus::Denied && !permission.required() {
            tr::permission::onboarding::hint::turned_off()
        } else if action == Some(RowAction::OpenSettings) && permission.required() && !settings_only
        {
            tr::permission::onboarding::hint::open_settings()
        } else {
            copy.body
        };
        let primary_label = if waiting_required {
            tr::permission::onboarding::open_settings_again()
        } else {
            match action {
                Some(RowAction::OpenSettings) => tr::main::device::access::open_system_settings(),
                _ => copy.allow,
            }
        };
        let paper_copy = *paper;
        let card = card.child(stage_body(paper, body)).child(
            div()
                .mt(px(24.))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(paper_button(
                    paper,
                    SharedString::from(format!("perm-action-{}", permission.label())),
                    primary_label,
                    true,
                    !busy,
                    cx.listener(move |this, _, window, cx| this.act(permission, window, cx)),
                ))
                .when(!permission.required(), |row| {
                    row.child(paper_button(
                        &paper_copy,
                        SharedString::from(format!("perm-skip-{}", permission.label())),
                        tr::permission::onboarding::skip(),
                        false,
                        true,
                        cx.listener(move |this, _, _, cx| this.skip_permission(permission, cx)),
                    ))
                }),
        );

        // The AV request returned without macOS ever showing its prompt
        // (still undetermined once the request settled): say so and offer
        // the pane, instead of waiting on a dialog that is not there.
        let no_prompt = waiting
            && !permission.required()
            && action != Some(RowAction::OpenSettings)
            && !busy
            && !self.media_request_pending
            && status == OSPermissionStatus::NotDetermined;
        let card = if no_prompt {
            card.child(
                div()
                    .mt(px(18.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(paper.soft)
                            .child(tr::permission::onboarding::hint::no_prompt()),
                    )
                    .child(paper_button(
                        paper,
                        SharedString::from(format!("perm-settings-{}", permission.label())),
                        tr::main::device::access::open_system_settings(),
                        false,
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.state.note_settings_opened(permission);
                            permissions::open_permission_settings(permission);
                            cx.notify();
                        }),
                    )),
            )
        } else if waiting {
            let hint = if permission.required() || action == Some(RowAction::OpenSettings) {
                tr::permission::onboarding::waiting::system_settings()
            } else {
                tr::permission::onboarding::waiting::prompt()
            };
            card.child(
                div()
                    .mt(px(18.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(doodle::doodle(
                        &art::WAITING,
                        paper.palette(),
                        self.stage.shown_at,
                        !self.animated,
                        150.,
                        16.,
                    ))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(paper.soft)
                            .child(hint),
                    ),
            )
        } else {
            card
        };

        if permission == OSPermission::ScreenRecording
            && (self.state.screen_validation_failed || (waiting && self.state.relaunch_hint()))
        {
            card.child(
                div()
                    .mt(px(18.))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(14.))
                    .border(px(1.5))
                    .border_color(paper.track)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(paper.soft)
                            .child(if self.state.screen_validation_failed {
                                tr::permission::onboarding::relaunch::body()
                            } else {
                                tr::permission::onboarding::relaunch::hint()
                            }),
                    )
                    .child(paper_button(
                        paper,
                        "perm-relaunch",
                        tr::permission::onboarding::relaunch::button(),
                        false,
                        true,
                        cx.listener(|_, _, _, cx| permissions::relaunch(cx)),
                    )),
            )
        } else {
            card
        }
    }
}

fn stage_title(paper: &Paper, title: &'static str) -> Div {
    div()
        .mt(px(22.))
        .text_size(px(22.))
        .line_height(px(28.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(paper.ink)
        .text_center()
        .child(title)
}

fn stage_body(paper: &Paper, body: &'static str) -> Div {
    div()
        .mt(px(8.))
        .max_w(px(320.))
        .text_size(px(14.))
        .line_height(px(21.))
        .font_weight(FontWeight::NORMAL)
        .text_color(paper.soft)
        .text_center()
        .child(body)
}

fn allowed_pill(paper: &Paper, shown_at: Instant, still: bool) -> Div {
    div()
        .mt(px(24.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(42.))
        .px(px(18.))
        .rounded_full()
        .border(px(1.5))
        .border_color(paper.green)
        .text_size(px(14.))
        .text_color(paper.green)
        .child(doodle::doodle(
            &art::MARK_GRANTED,
            paper.palette(),
            shown_at,
            still,
            22.,
            22.,
        ))
        .child(tr::permission::onboarding::status::allowed())
}

/// The extension's `.cta`: an ink pill. Primary is filled; secondary is the
/// outlined `ghost`.
pub(crate) fn paper_button(
    paper: &Paper,
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let paper = *paper;
    let (bg, fg, border) = if primary {
        (paper.ink, paper.bg, paper.ink)
    } else {
        (gpui::transparent_black(), paper.ink, paper.track)
    };
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .h(px(42.))
        .px(px(22.))
        .rounded_full()
        .border(px(1.5))
        .border_color(border)
        .bg(bg)
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label)
        .when(!enabled, |button| button.opacity(0.45))
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(move |button| {
                    if primary {
                        button.opacity(0.88)
                    } else {
                        button.border_color(paper.soft)
                    }
                })
                .on_click(on_click)
        })
}

/// A paper page's 28px heading, the hand-drawn underline drawn on from
/// `shown_at`, and the soft subtitle under it.
pub(crate) fn paper_heading(
    paper: &Paper,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    shown_at: Instant,
    still: bool,
) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .max_w(px(500.))
        .text_center()
        .child(
            div()
                .text_size(px(28.))
                .text_color(paper.ink)
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(34.))
                .child(title.into()),
        )
        .child(div().mt(px(4.)).child(doodle::doodle(
            &art::UNDERLINE,
            paper.palette(),
            shown_at,
            still,
            132.,
            12.,
        )))
        .children(subtitle.map(|subtitle| {
            div()
                .mt(px(10.))
                .text_size(px(15.))
                .text_color(paper.soft)
                .font_weight(FontWeight::NORMAL)
                .line_height(px(22.))
                .child(subtitle)
        }))
}

pub(crate) fn paper_card(paper: &Paper) -> Div {
    div()
        .rounded(px(20.))
        .border(px(1.5))
        .border_color(paper.track)
        .bg(paper.card)
}

/// The step pager: one dot per step, the current one stretched.
pub(crate) fn pager(paper: &Paper, total: usize, current: usize) -> Div {
    let paper = *paper;
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .when(total > 1, |el| {
            el.children((0..total).map(move |index| {
                div()
                    .h(px(6.))
                    .w(px(if current == index { 22. } else { 6. }))
                    .rounded_full()
                    .bg(if current == index {
                        paper.ink
                    } else if current > index {
                        paper.soft
                    } else {
                        paper.track
                    })
            }))
        })
}

/// The navigation bar's dark pill: label, then a glyph. Disabled turns it
/// into an outline with soft text.
pub(crate) fn primary_pill(
    paper: &Paper,
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    icon: &'static str,
    disabled: bool,
) -> gpui::Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id.into())
        .tab_index(0)
        .when(paper.keyboard, crate::ui::keyboard_nav::ring)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .h(px(46.))
        .px(px(26.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .border(px(1.5))
        .border_color(if disabled { paper.track } else { paper.ink })
        .bg(if disabled {
            gpui::transparent_black()
        } else {
            paper.ink
        })
        .text_color(if disabled { paper.soft } else { paper.bg })
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|el| el.opacity(0.88))
        })
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
        .child(
            gpui::svg()
                .path(icon)
                .size(px(15.))
                .text_color(if disabled { paper.soft } else { paper.bg }),
        )
}

/// The red close dot that stands in for the traffic lights on a paper window.
pub(crate) fn close_dot(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .group(id)
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_label(tr::common::close())
        .size(px(14.))
        .ml(px(12.))
        .rounded_full()
        .bg(rgb(Theme::TRAFFIC_CLOSE))
        .hover(|el| el.bg(rgb(0xf25a53)))
        .active(|el| el.bg(rgb(0xe6564e)))
        .cursor_default()
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            gpui::svg()
                .path("icons/traffic-close.svg")
                .size(px(10.))
                .text_color(rgba(0x00000080))
                .invisible()
                .group_hover(id, |el| el.visible()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::relative_luminance;

    #[test]
    fn a_live_screen_grant_can_continue_and_new_keys_offer_an_optional_relaunch() {
        use crate::permissions::{MediaAuthorization, RawPermissions};
        use crate::permissions_ui::PermissionsState;
        let mut raw = RawPermissions {
            screen_granted: false,
            accessibility_granted: true,
            input_monitoring: MediaAuthorization::NotDetermined,
            microphone: MediaAuthorization::Denied,
            camera: MediaAuthorization::Denied,
        };
        for settings_only in [false, true] {
            raw.screen_granted = false;
            let mut state = if settings_only {
                PermissionsState::from_raw_settings_only(Some(raw))
            } else {
                PermissionsState::from_raw_for_test(Some(raw))
            };
            assert!(!state.necessary_granted());
            raw.screen_granted = true;
            assert!(state.apply_raw(Some(raw)));
            assert!(state.necessary_granted());
            assert!(!keys_need_relaunch(
                false,
                state.status(OSPermission::InputMonitoring)
            ));
            raw.input_monitoring = MediaAuthorization::Authorized;
            assert!(state.apply_raw(Some(raw)));
            assert!(state.necessary_granted());
            assert_eq!(
                keys_need_relaunch(false, state.status(OSPermission::InputMonitoring)),
                settings_only
            );
            raw.input_monitoring = MediaAuthorization::NotDetermined;
        }
        assert!(keys_need_relaunch(false, OSPermissionStatus::Granted));
        assert!(!keys_need_relaunch(true, OSPermissionStatus::Granted));
    }

    #[test]
    fn text_clears_aa_contrast_on_paper_and_translucent_cards() {
        for theme in [Theme::light(), Theme::dark()] {
            let paper = Paper::new(&theme);
            for background in [paper.bg, paper.bg.blend(paper.card)] {
                let surface = relative_luminance(background.into());
                for color in [paper.ink, paper.soft] {
                    let text = relative_luminance(background.blend(color).into());
                    let ratio = (text.max(surface) + 0.05) / (text.min(surface) + 0.05);
                    assert!(ratio >= 4.5, "{color:?} at {ratio:.2} on {background:?}");
                }
            }
        }
    }
}
