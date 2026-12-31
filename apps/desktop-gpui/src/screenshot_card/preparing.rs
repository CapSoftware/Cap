use std::{sync::Arc, time::Instant};

use gpui::{App, AppContext as _, Context, Entity, RenderImage};

use super::{Capture, FAILURE_VISIBLE, Settings, Stack, active_display, model};
use crate::{app_windows::CaptureTurn, screenshot_entry::AfterCapture};

pub(crate) struct PendingCapture {
    stack: Entity<Stack>,
    id: u64,
}

#[derive(Default)]
pub(crate) struct Arrival {
    pub(super) dismissed: bool,
    pub(super) image: Option<Entity<Arc<RenderImage>>>,
}

#[derive(Clone)]
pub(super) struct Preparing {
    pub id: u64,
    pub started: Instant,
    pub image: Option<Entity<Arc<RenderImage>>>,
    pub failed: bool,
}

impl PendingCapture {
    pub(crate) fn begin(
        after: Option<AfterCapture>,
        turn: CaptureTurn,
        cx: &mut App,
    ) -> Option<Self> {
        if !turn.is_current(cx) {
            return None;
        }
        Self::begin_with(after, Settings::load(), cx)
    }

    fn begin_with(after: Option<AfterCapture>, settings: Settings, cx: &mut App) -> Option<Self> {
        let actions = after.map_or(settings.after, |mode| mode.card_actions(settings.after));
        if !actions.show_card {
            return None;
        }
        let stack = model(cx);
        let id = stack.update(cx, |stack, cx| {
            stack.prefs = settings.card;
            if stack.prefs.follow_active_screen {
                stack.display = active_display();
            }
            stack.set_hidden(Capture::Screenshot, false, cx);
            if let Some(id) = stack.hovered {
                stack.set_hovered(id, false, cx);
                stack.shown_hovered = None;
            }
            stack.unfold_for_capture(cx);
            stack.reserve_capture(cx)
        });
        Some(Self { stack, id })
    }

    pub(crate) fn preview_size(&self, cx: &App) -> (u32, u32) {
        let prefs = &self.stack.read(cx).prefs;
        (
            (prefs.card_width() * 2.) as u32,
            (prefs.card_height() * 2.) as u32,
        )
    }

    pub(crate) fn preview(&self, image: Arc<RenderImage>, cx: &mut App) {
        self.stack.update(cx, |stack, cx| {
            if let Some(row) = stack.preparing.iter_mut().find(|row| row.id == self.id) {
                row.image = Some(cx.new(|cx| {
                    cx.on_release(|image: &mut Arc<RenderImage>, cx| {
                        let image = image.clone();
                        cx.defer(move |cx| cx.drop_image(image, None));
                    })
                    .detach();
                    image
                }));
                cx.notify();
            }
        });
    }

    pub(crate) fn resolve(self, cx: &mut App) -> Arrival {
        self.stack.update(cx, |stack, cx| {
            stack.saving_captures -= 1;
            let row = stack.dismiss_preparing(self.id, cx);
            Arrival {
                dismissed: row.is_none(),
                image: row.and_then(|row| row.image),
            }
        })
    }

    pub(crate) fn fail(self, cx: &mut App) {
        let id = self.id;
        self.stack.update(cx, |stack, cx| {
            stack.saving_captures -= 1;
            let Some(row) = stack.preparing.iter_mut().find(|row| row.id == id) else {
                return;
            };
            row.failed = true;
            row.image = None;
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FAILURE_VISIBLE).await;
                this.update(cx, |stack, cx| {
                    stack.dismiss_preparing(id, cx);
                })
                .ok();
            })
            .detach();
        });
    }
}

impl Stack {
    fn reserve_capture(&mut self, cx: &mut Context<Self>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.saving_captures += 1;
        self.preparing.insert(
            0,
            Preparing {
                id,
                started: Instant::now(),
                image: None,
                failed: false,
            },
        );
        cx.notify();
        id
    }

    pub(super) fn dismiss_preparing(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
    ) -> Option<Preparing> {
        let index = self.preparing.iter().position(|row| row.id == id)?;
        let row = self.preparing.remove(index);
        if self.row_count() == 0 {
            self.folded = false;
            self.fold_anim = None;
        }
        cx.notify();
        Some(row)
    }

    pub(super) fn row_count(&self) -> usize {
        self.preparing.len() + self.visible_cards().count()
    }

    pub(super) fn displayed_cards(&self) -> impl Iterator<Item = &super::Card> {
        let limit = if self.limit == 0 || self.preparing.is_empty() {
            usize::MAX
        } else {
            self.limit.saturating_sub(self.preparing.len())
        };
        self.visible_cards().take(limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot_card::{self, CardView, StackGlobal, settings};
    use gpui::{TestAppContext, px};

    fn settings() -> Settings {
        Settings {
            after: settings::AfterCapture::NEW_INSTALL,
            card: settings::CardPrefs {
                follow_active_screen: false,
                auto_close: true,
                ..Default::default()
            },
        }
    }

    fn setup(cx: &mut TestAppContext) -> Entity<Stack> {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let stack = cx.new(|_| Stack {
                hidden_for_screenshot: true,
                ..Default::default()
            });
            cx.set_global(StackGlobal(stack.clone()));
            stack
        })
    }

    fn sample() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::new(8, 8)
        )]))
    }

    #[gpui::test]
    fn loading_is_visible_before_a_file_exists_and_replaced_in_place(cx: &mut TestAppContext) {
        let stack = setup(cx);
        let row = cx.update(|cx| PendingCapture::begin_with(None, settings(), cx).unwrap());
        assert_eq!(row.id, 0);
        let model = stack.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| CardView::new(model, window, cx));
        cx.update(|window, cx| {
            let state = stack.read(cx);
            assert_eq!(state.wanted_shape(cx).unwrap().cards, 1);
            assert!(state.cards.is_empty());
            assert!(screenshot_card::work_in_flight(cx));
            screenshot_card::save_all(cx);
            window.refresh();
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("screenshot-saving-0").unwrap();
        assert_eq!(bounds.size.width, px(settings().card.card_width()));
        assert_eq!(bounds.size.height, px(settings().card.card_height()));
        cx.update(|_, cx| row.preview(sample(), cx));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("screenshot-saving-0"), Some(bounds));
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("original.png");
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        cx.update(|window, cx| {
            let arrival = row.resolve(cx);
            screenshot_card::captured(&path, &settings(), arrival, cx);
            let state = stack.read(cx);
            assert!(state.preparing.is_empty());
            assert_eq!(state.cards.len(), 1);
            let card = &state.cards[0];
            assert_eq!(card.png, path);
            assert!(card.initial.is_some());
            assert!(card.auto_close.is_some());
            window.refresh();
            assert_eq!(card.id, 1);
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("screenshot-card-1"), Some(bounds));
        assert!(cx.debug_bounds("screenshot-saving-0").is_none());
    }

    #[gpui::test]
    fn close_all_during_save_does_not_resurrect_a_card_or_cancel_the_write(
        cx: &mut TestAppContext,
    ) {
        let stack = setup(cx);
        cx.update(|cx| {
            let row = PendingCapture::begin_with(None, settings(), cx).unwrap();
            screenshot_card::close_all(cx);
            row.preview(sample(), cx);
            assert!(screenshot_card::work_in_flight(cx));
            let arrival = row.resolve(cx);
            assert!(arrival.dismissed);
            let root = tempfile::tempdir().unwrap();
            let png = root.path().join("original.png");
            std::fs::write(&png, b"saved").unwrap();
            screenshot_card::captured(&png, &settings(), arrival, cx);
            assert_eq!(std::fs::read(png).unwrap(), b"saved");
            assert!(!screenshot_card::work_in_flight(cx));
            assert!(stack.read(cx).wanted_shape(cx).is_none());
            assert!(stack.read(cx).cards.is_empty());
        });
    }

    #[gpui::test]
    fn late_preview_and_failure_cannot_replace_a_newer_capture(cx: &mut TestAppContext) {
        let stack = setup(cx);
        let later = cx.update(|cx| {
            let first = PendingCapture::begin_with(None, settings(), cx).unwrap();
            let later = PendingCapture::begin_with(None, settings(), cx).unwrap();
            let image = sample();
            later.preview(image.clone(), cx);
            first.preview(sample(), cx);
            first.fail(cx);
            let rows = &stack.read(cx).preparing;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].id, later.id);
            assert!(Arc::ptr_eq(
                rows[0].image.as_ref().unwrap().read(cx),
                &image
            ));
            assert!(!rows[0].failed);
            assert!(rows[1].failed && rows[1].image.is_none());
            later
        });
        cx.run_until_parked();
        cx.executor().advance_clock(FAILURE_VISIBLE);
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(stack.read(cx).row_count(), 1);
            assert!(later.resolve(cx).image.is_some());
            assert_eq!(stack.read(cx).row_count(), 0);
            assert!(!screenshot_card::work_in_flight(cx));
        });
    }

    #[gpui::test]
    fn disabled_cards_and_shortcuts_stay_quiet_and_recording_hides_the_loader(
        cx: &mut TestAppContext,
    ) {
        let stack = setup(cx);
        cx.update(|cx| {
            let mut disabled = settings();
            disabled.after.show_card = false;
            assert!(PendingCapture::begin_with(None, disabled, cx).is_none());
            assert!(PendingCapture::begin_with(Some(AfterCapture::Copy), settings(), cx).is_none());
            stack.update(cx, |stack, cx| {
                stack.set_hidden(Capture::Recording, true, cx)
            });
            let row =
                PendingCapture::begin_with(Some(AfterCapture::Link(None)), settings(), cx).unwrap();
            assert!(stack.read(cx).wanted_shape(cx).is_none());
            stack.update(cx, |stack, cx| {
                stack.set_hidden(Capture::Recording, false, cx)
            });
            assert_eq!(stack.read(cx).wanted_shape(cx).unwrap().cards, 1);
            assert!(!row.resolve(cx).dismissed);
            assert!(stack.read(cx).wanted_shape(cx).is_none());
        });
    }
}
