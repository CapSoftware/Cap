//! Drawing the card stack and turning pointer input into card actions.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollWheelEvent, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Subscription, Window, div, img,
    prelude::FluentBuilder as _, px, svg,
};

use super::{
    Card, CardState, Job, Key, Stack, Then, layout,
    native::{self, MenuRow},
    settings::{self, SaveButton},
};
use crate::{
    i18n::tr,
    theme::{LocaleFont as _, Theme},
    ui,
};

const RADIUS: f32 = 10.;
const CORNER_BUTTON: f32 = 24.;
const CORNER_INSET: f32 = 5.;
const DRAG_THRESHOLD: f32 = 4.;
const APPEAR: Duration = Duration::from_millis(250);
const PILL_HEIGHT: f32 = 29.;
const PILL_GAP: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    SaveAs,
    Annotate,
    Pin,
    Upload,
    Preview,
    Reveal,
    Hide,
    Close,
}

/// The right-click menu, in the order and with the key hints of the market
/// leader's card, keeping the rows Cap can do.
fn menu() -> Vec<Option<(MenuAction, &'static str, Option<Key>)>> {
    let mut rows = vec![Some((
        MenuAction::Annotate,
        tr::screenshot_card::menu::open_editor(),
        Some(Key::Annotate),
    ))];
    if settings::PIN_AVAILABLE {
        rows.push(Some((MenuAction::Pin, tr::screenshot_card::menu::pin(), None)));
    }
    rows.extend([
        None,
        Some((
            MenuAction::Upload,
            tr::screenshot_card::menu::upload(),
            Some(Key::Upload),
        )),
        Some((
            MenuAction::Preview,
            tr::screenshot_card::menu::quick_look(),
            Some(Key::QuickLook),
        )),
        Some((MenuAction::SaveAs, tr::screenshot_card::menu::save_as(), None)),
        None,
        Some((MenuAction::Reveal, reveal_label(), None)),
        None,
        Some((MenuAction::Hide, tr::screenshot_card::menu::hide(), None)),
        Some((
            MenuAction::Close,
            tr::screenshot_card::menu::close(),
            Some(Key::Close),
        )),
    ]);
    rows
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        tr::screenshot_card::menu::show_in_finder()
    } else if cfg!(windows) {
        tr::screenshot_card::menu::show_in_explorer()
    } else {
        tr::screenshot_card::menu::show_in_folder()
    }
}

pub struct CardView {
    model: Entity<Stack>,
    theme: Theme,
    /// Where the left button went down on a card, until it moves far enough
    /// to become a file drag or comes back up.
    press: Option<(u64, Point<Pixels>)>,
    /// The card a two-finger swipe started on. The card slides away under
    /// the pointer as it goes, so the rest of the gesture is followed from
    /// the window, not the card.
    swiping: Option<u64>,
    _observe: Subscription,
}

impl CardView {
    pub fn new(model: Entity<Stack>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, false);
        let observe = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            theme,
            press: None,
            swiping: None,
            _observe: observe,
        }
    }

    fn update_stack(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Stack, &mut Context<Stack>)) {
        self.model.update(cx, f);
    }

    /// Save: to the export location, or a chosen file when the setting asks
    /// for one or ⌥ is held.
    pub fn save(&mut self, id: u64, alt: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ask = alt ^ (self.model.read(cx).save_button() == SaveButton::Ask);
        if !ask {
            self.update_stack(cx, |stack, cx| {
                stack.save_to_export_location(id, Then::Close, cx)
            });
            return;
        }
        self.save_as(id, window, cx);
    }

    fn save_as(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, png)) = self
            .model
            .read(cx)
            .card(id)
            .map(|card| (format!("{}.png", card.stem), card.png.clone()))
        else {
            return;
        };
        self.update_stack(cx, |stack, cx| stack.set_choosing(id, true, cx));
        let model = self.model.clone();
        cx.spawn_in(window, async move |_, cx| {
            let chosen = crate::recordings_overlay::choose_save_path(&name, "png", cx).await;
            let card_open = model.update(cx, |stack, cx| {
                stack.set_choosing(id, false, cx);
                stack.card(id).is_some()
            });
            match chosen {
                Ok(Some(file)) if card_open => {
                    model.update(cx, |stack, cx| stack.save_to_file(id, file, cx));
                }
                // Closed while the panel was up: the save was still asked for.
                Ok(Some(file)) => {
                    let copied = cx
                        .background_executor()
                        .spawn(async move { std::fs::copy(&png, &file).map(|_| file) })
                        .await;
                    match copied {
                        Ok(file) => tracing::info!(path = %file.display(), "screenshot saved"),
                        Err(error) => tracing::error!("saving the screenshot failed: {error}"),
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::warn!("save panel failed: {error}"),
            }
        })
        .detach();
    }

    fn context_menu(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let entries = menu();
        let rows: Vec<MenuRow> = entries
            .iter()
            .map(|entry| entry.map(|(_, label, key)| (label.to_string(), key)))
            .collect();
        #[cfg(windows)]
        let hwnd = native::hwnd(window);
        cx.spawn_in(window, async move |this, cx| {
            // The menu runs its own event loop: nothing of the app may be
            // borrowed while it is up, so it runs here between updates.
            #[cfg(target_os = "macos")]
            let picked = native::context_menu(&rows);
            #[cfg(windows)]
            let picked = hwnd.and_then(|hwnd| native::context_menu_for(hwnd, &rows));
            #[cfg(not(any(target_os = "macos", windows)))]
            let picked: Option<usize> = {
                let _ = &rows;
                None
            };
            let Some(action) = picked
                .and_then(|index| entries.get(index).copied().flatten())
                .map(|(action, _, _)| action)
            else {
                return;
            };
            this.update_in(cx, |view, window, cx| view.menu_action(id, action, window, cx))
                .ok();
        })
        .detach();
    }

    fn menu_action(&mut self, id: u64, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            MenuAction::SaveAs => self.save_as(id, window, cx),
            MenuAction::Annotate => self.update_stack(cx, |stack, cx| stack.annotate(id, cx)),
            MenuAction::Pin => self.update_stack(cx, |stack, cx| stack.pin(id, cx)),
            MenuAction::Upload => self.update_stack(cx, |stack, cx| stack.upload(id, cx)),
            MenuAction::Preview => self.update_stack(cx, |stack, cx| stack.toggle_preview(id, cx)),
            MenuAction::Reveal => self.update_stack(cx, |stack, cx| stack.reveal(id, cx)),
            MenuAction::Hide => self.update_stack(cx, |stack, cx| stack.set_folded(true, cx)),
            MenuAction::Close => self.update_stack(cx, |stack, cx| stack.close(id, cx)),
        }
    }

    fn corner_button(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: &'static str,
        label: &'static str,
        key: Option<Key>,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let theme = self.theme;
        let fill: Hsla = gpui::white().opacity(0.92);
        let icon_color: Hsla = gpui::black().opacity(0.85);
        div()
            .id(id.into())
            .size(px(CORNER_BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(fill)
            .shadow_sm()
            .cursor_pointer()
            .hover(|style| style.bg(gpui::white()))
            .active(|style| style.bg(gpui::white().opacity(0.8)))
            .child(svg().path(icon).size(px(12.)).text_color(icon_color))
            .tooltip(move |_, cx| {
                let tip = ui::Tooltip::new(&theme, label);
                match key {
                    Some(key) => tip.keys(key.chips().iter().copied()).view(cx),
                    None => tip.view(cx),
                }
            })
            .on_click(on_click)
            .into_any_element()
    }

    fn pill(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        tooltip: &'static str,
        key: Key,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let theme = self.theme;
        div()
            .id(id.into())
            .h(px(PILL_HEIGHT))
            .px(px(11.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(gpui::white().opacity(0.92))
            .text_color(gpui::black().opacity(0.88))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .shadow_sm()
            .cursor_pointer()
            .hover(|style| style.bg(gpui::white()))
            .active(|style| style.bg(gpui::white().opacity(0.8)))
            .child(label)
            .tooltip(move |_, cx| {
                ui::Tooltip::new(&theme, tooltip)
                    .keys(key.chips().iter().copied())
                    .view(cx)
            })
            .on_click(on_click)
            .into_any_element()
    }

    fn render_card(
        &self,
        card: &CardSnapshot,
        newest: bool,
        layout: (f32, f32, settings::Side),
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (width, height, side) = layout;
        let id = card.id;
        let group: SharedString = format!("screenshot-card-{id}").into();
        let idle = card.state == CardState::Idle;
        let (shown_hovered, dragging) = {
            let stack = self.model.read(cx);
            (stack.shown_hovered == Some(id), stack.dragging == Some(id))
        };
        let offset = layout::swipe_offset(card.swipe_dx, side);
        let thumbnail = card.sharp.clone().unwrap_or_else(|| card.png.clone());
        let blurred = card.blurred.clone();

        let image = img(thumbnail)
            .absolute()
            .inset_0()
            .size_full()
            .rounded(px(RADIUS))
            .object_fit(ObjectFit::Cover);

        let controls = div()
            .absolute()
            .inset_0()
            .rounded(px(RADIUS))
            .overflow_hidden()
            .opacity(if shown_hovered && idle { 1. } else { 0. })
            .when(idle, |this| {
                this.group_hover(group.clone(), |style| style.opacity(1.))
            })
            .when_some(blurred, |this, blurred| {
                this.child(
                    img(blurred)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .rounded(px(RADIUS))
                        .object_fit(ObjectFit::Cover),
                )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .bg(gpui::black().opacity(0.32)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(PILL_GAP))
                    .child(self.pill(
                        ("screenshot-card-copy", id),
                        tr::screenshot_card::copy(),
                        tr::screenshot_card::copy_tooltip(),
                        Key::Copy,
                        cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                            let keep = event.modifiers().alt;
                            this.update_stack(cx, |stack, cx| stack.copy(id, keep, cx));
                        }),
                    ))
                    .child(self.pill(
                        ("screenshot-card-save", id),
                        tr::screenshot_card::save(),
                        tr::screenshot_card::save_tooltip(),
                        Key::Save,
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            this.save(id, event.modifiers().alt, window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top(px(CORNER_INSET))
                    .left(px(CORNER_INSET))
                    .child(self.corner_button(
                        ("screenshot-card-close", id),
                        "icons/x.svg",
                        tr::screenshot_card::close_tooltip(),
                        Some(Key::Close),
                        cx.listener(move |this, _, _, cx| {
                            this.update_stack(cx, |stack, cx| stack.close(id, cx));
                        }),
                    )),
            )
            .when(settings::PIN_AVAILABLE, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(CORNER_INSET))
                        .right(px(CORNER_INSET))
                        .child(self.corner_button(
                            ("screenshot-card-pin", id),
                            "icons/pin.svg",
                            tr::screenshot_card::pin_tooltip(),
                            None,
                            cx.listener(move |this, _, _, cx| {
                                this.update_stack(cx, |stack, cx| stack.pin(id, cx));
                            }),
                        )),
                )
            })
            .child(
                div()
                    .absolute()
                    .bottom(px(CORNER_INSET))
                    .left(px(CORNER_INSET))
                    .child(self.corner_button(
                        ("screenshot-card-annotate", id),
                        "icons/pencil.svg",
                        tr::screenshot_card::annotate_tooltip(),
                        Some(Key::Annotate),
                        cx.listener(move |this, _, _, cx| {
                            this.update_stack(cx, |stack, cx| stack.annotate(id, cx));
                        }),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(CORNER_INSET))
                    .right(px(CORNER_INSET))
                    .child(self.corner_button(
                        ("screenshot-card-upload", id),
                        "icons/cloud-upload.svg",
                        tr::screenshot_card::upload_tooltip(),
                        Some(Key::Upload),
                        cx.listener(move |this, _, _, cx| {
                            this.update_stack(cx, |stack, cx| stack.upload(id, cx));
                        }),
                    )),
            );

        let status = card.state.title().map(|title| {
            let failed = match &card.state {
                CardState::Failed(_, message) => Some(crate::i18n::messages::localize(message)),
                _ => None,
            };
            let progress = match &card.state {
                CardState::Busy(Job::Upload) => Some(0.6),
                CardState::Busy(_) => Some(0.5),
                CardState::Done(_) => Some(1.),
                _ => None,
            };
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(14.))
                .rounded(px(RADIUS))
                .bg(gpui::black().opacity(0.78))
                .text_color(gpui::white())
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_center()
                        .child(title),
                )
                .when_some(progress, |this, progress| {
                    this.child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(gpui::white().opacity(0.2))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(self.theme.blue_9)
                                    .w(gpui::relative(progress)),
                            ),
                    )
                })
                .when_some(failed, |this, message| {
                    this.child(
                        div()
                            .text_size(px(11.))
                            .text_center()
                            .text_color(gpui::white().opacity(0.8))
                            .line_clamp(2)
                            .child(message),
                    )
                })
        });

        let card_element = div()
            .id(("screenshot-card", id))
            .group(group)
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h(px(height))
            .left(px(offset))
            .rounded(px(RADIUS))
            .map(|this| {
                if newest {
                    // The newest card's 2 pt outline.
                    this.border_2().border_color(gpui::rgb(0x7697de))
                } else {
                    this.border_1().border_color(gpui::black().opacity(0.2))
                }
            })
            .bg(self.theme.gray_12)
            .shadow_lg()
            .cursor_pointer()
            .opacity(if dragging {
                0.5
            } else {
                1. - (offset.abs() / (width * 1.2)).min(0.8)
            })
            .child(image)
            .child(controls)
            .when_some(status, |this, status| this.child(status))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let hovered = *hovered;
                this.update_stack(cx, |stack, cx| stack.set_hovered(id, hovered, cx));
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.press = Some((id, event.position));
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.press = None),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                let Some((pressed, origin)) = this.press else {
                    return;
                };
                if pressed != id || event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let moved = event.position - origin;
                if f32::from(moved.x).hypot(f32::from(moved.y)) < DRAG_THRESHOLD {
                    return;
                }
                this.press = None;
                let Some((file, image, size)) = this.model.read(cx).drag_file(id) else {
                    return;
                };
                if native::begin_file_drag(window, id, &file, &image, size) {
                    tracing::info!("screenshot card drag started");
                    this.update_stack(cx, |stack, cx| stack.drag_started(id, cx));
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.context_menu(id, window, cx)),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.update_stack(cx, |stack, cx| stack.annotate(id, cx));
                }
            }))
            .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, _, cx| {
                if event.touch_phase != gpui::TouchPhase::Started
                    || !matches!(event.delta, ScrollDelta::Pixels(_))
                {
                    return;
                }
                this.swiping = Some(id);
                this.update_stack(cx, |stack, cx| {
                    stack.swipe(id, gpui::TouchPhase::Started, 0., 0., cx)
                });
            }));

        if reduce_motion || card.added.elapsed() > APPEAR * 2 {
            return card_element.into_any_element();
        }
        // In from the screen edge it sits against.
        let travel = width + layout::EDGE + layout::PADDING;
        let from = match side {
            settings::Side::Left => -travel,
            settings::Side::Right => travel,
        };
        card_element
            .with_animation(
                ("screenshot-card-appear", id),
                Animation::new(APPEAR).with_easing(gpui::ease_out_quint()),
                move |element, delta| {
                    element.left(px(offset + from * (1. - delta)))
                },
            )
            .into_any_element()
    }

    /// The folded stack: a strip at the bottom edge, a frosted look at the
    /// newest card with a chevron to bring them back.
    fn render_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let newest = self
            .model
            .read(cx)
            .visible_cards()
            .next()
            .and_then(|card| card.blurred.clone().or_else(|| card.sharp.clone()));
        div()
            .id("screenshot-card-tab")
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded_t(px(RADIUS))
            .overflow_hidden()
            .border_1()
            .border_color(gpui::black().opacity(0.2))
            .bg(theme.gray_3)
            .cursor_pointer()
            .when_some(newest, |this, image| {
                this.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(gpui::white().opacity(0.45)),
            )
            .child(
                svg()
                    .path("icons/chevron-up.svg")
                    .size(px(18.))
                    .text_color(gpui::black()),
            )
            .tooltip(move |_, cx| ui::Tooltip::new(&theme, tr::screenshot_card::show_tooltip()).view(cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_stack(cx, |stack, cx| stack.set_folded(false, cx));
            }))
            .into_any_element()
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme.refresh(window, cx, false);
        let (emptied, folded, card_layout) = {
            let stack = self.model.read(cx);
            (
                stack.emptied_for_screenshot,
                stack.folded,
                (
                    stack.prefs.card_width(),
                    stack.prefs.card_height(),
                    stack.prefs.side,
                ),
            )
        };
        if emptied {
            return div().size_full().into_any_element();
        }
        if folded {
            return self.render_tab(cx);
        }
        let reduce_motion = cx.reduce_motion();
        let cards: Vec<CardSnapshot> = self
            .model
            .read(cx)
            .visible_cards()
            .map(CardSnapshot::from)
            .collect();
        let newest_indicator = cards.len() > 1;
        let elements: Vec<AnyElement> = cards
            .iter()
            .enumerate()
            .map(|(index, card)| {
                let newest = index == 0 && newest_indicator;
                self.render_card(card, newest, card_layout, reduce_motion, cx)
            })
            .collect();
        div()
            .id("screenshot-card-stack")
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(layout::GAP))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let Some(id) = this.swiping else {
                    return;
                };
                let phase = event.touch_phase;
                if phase == gpui::TouchPhase::Started {
                    return;
                }
                let (dx, dy) = match event.delta {
                    ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
                    ScrollDelta::Lines(_) => (0., 0.),
                };
                if matches!(phase, gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled) {
                    this.swiping = None;
                }
                this.update_stack(cx, |stack, cx| stack.swipe(id, phase, dx, dy, cx));
            }))
            .p(px(layout::PADDING))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .font_weight(FontWeight::MEDIUM)
            .children(elements)
            .into_any_element()
    }
}

/// The parts of a [`Card`] the view draws, copied out so drawing does not
/// hold the stack borrowed.
struct CardSnapshot {
    id: u64,
    png: std::path::PathBuf,
    sharp: Option<std::path::PathBuf>,
    blurred: Option<std::path::PathBuf>,
    state: CardState,
    added: std::time::Instant,
    swipe_dx: f32,
}

impl From<&Card> for CardSnapshot {
    fn from(card: &Card) -> Self {
        Self {
            id: card.id,
            png: card.png.clone(),
            sharp: card.sharp.clone(),
            blurred: card.blurred.clone(),
            state: card.state.clone(),
            added: card.added,
            swipe_dx: card.swipe_dx,
        }
    }
}
