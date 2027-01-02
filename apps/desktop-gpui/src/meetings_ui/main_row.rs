//! The main window's one meeting row. It uses the device row's look and is
//! only there while a meeting is being recorded. Every other time the main
//! window is exactly as it is without Notes: a detected call or a meeting
//! about to start is offered by the prompt card, the tray and the Notes
//! window, never above the recording controls.

use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Subscription, Task, div, px,
};

use crate::i18n::tr;
use crate::main_window::{MainWindow, PillState};
use crate::meetings::StopReason;
use crate::meetings_ui::live::{self, Live, LiveEvent, model};

pub struct MeetingRow {
    tick: Option<Task<()>>,
    _live: Option<Subscription>,
}

impl MeetingRow {
    pub fn new(cx: &mut Context<MainWindow>) -> Self {
        let subscription = Live::global(cx).map(|live| {
            cx.subscribe(&live, |this, _, event, cx| {
                if matches!(event, LiveEvent::Changed) {
                    this.rearm_meeting_row(cx);
                    cx.notify();
                }
            })
        });
        // The first arm runs once the window exists, so a meeting already
        // under way when Cap opens is on the row from the start.
        let first = cx.spawn(async move |this, cx| {
            this.update(cx, |this, cx| {
                this.rearm_meeting_row(cx);
                cx.notify();
            })
            .ok();
        });
        Self {
            tick: Some(first),
            _live: subscription,
        }
    }
}

fn current(cx: &gpui::App) -> Option<model::MainRow> {
    model::main_row(live::active(cx).as_ref())
}

impl MainWindow {
    /// Re-render once a second while recording, so the clock moves. Nothing
    /// runs when there is no row.
    pub(crate) fn rearm_meeting_row(&mut self, cx: &mut Context<Self>) {
        let wake = model::main_row_wake(current(cx).as_ref());
        self.meeting_row.tick = wake.map(|wake| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wake).await;
                this.update(cx, |this, cx| {
                    this.rearm_meeting_row(cx);
                    cx.notify();
                })
                .ok();
            })
        });
    }

    pub(crate) fn render_meeting_row(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let model::MainRow::Recording { title, secs } = current(cx)?;
        let title = if title.is_empty() {
            tr::meeting::row::untitled().to_string()
        } else {
            model::short_title(
                &crate::streaming_mode::title(crate::streaming_mode::TitleKind::Meeting, &title),
                32,
            )
        };
        let label = tr::meeting::row::recording(title, model::elapsed(secs));
        Some(
            div()
                .flex()
                .flex_col()
                .child(
                    self.render_device_row(
                        "meeting-row",
                        "icons/notebook.svg",
                        label,
                        PillState::Label(tr::meeting::row::stop()),
                        None,
                        cx,
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.defer(|cx| live::open_document(None, cx));
                    }))
                    .child(
                        div()
                            .id("meeting-row-action")
                            .absolute()
                            .right(px(6.))
                            .top_0()
                            .bottom_0()
                            .w(px(64.))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                                cx.defer(|cx| live::stop(StopReason::User, cx));
                            })),
                    ),
                )
                .into_any_element(),
        )
    }
}
