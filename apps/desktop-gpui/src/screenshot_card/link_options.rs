//! Get link with options: a small panel beside the card for the new link's
//! name and, with two or more organizations, where it goes. Only the person
//! opens it (⌥-click on Get link, ⌥⌘U over a card, or the card's menu), and
//! nothing uploads until they press Get link in it.

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FontWeight, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div,
    prelude::FluentBuilder as _, px, svg,
};

use super::LinkOptions;
use crate::{
    i18n::tr,
    theme::{LocaleFont as _, Theme},
    ui,
};

const WIDTH: f32 = 300.;
const ROW: f32 = 28.;
/// Organizations shown at once; more scroll.
const MAX_ROWS: usize = 4;
const GAP: f32 = 8.;

pub struct Request {
    /// The name Save would give the capture.
    pub name: String,
    /// Every organization the account belongs to, as (id, name).
    pub organizations: Vec<(String, String)>,
    /// The card's window, in screen points, to sit beside.
    pub near: Bounds<Pixels>,
}

type Done = Box<dyn FnOnce(Option<LinkOptions>, &mut App)>;

struct OpenPanel(WindowHandle<LinkOptionsView>);
impl Global for OpenPanel {}

/// The panel's height for `organizations`: the list only shows with two or
/// more.
fn height(organizations: usize) -> f32 {
    let base = 14. + 18. + GAP + 16. + 4. + 32. + 14. + 28. + 14.;
    if organizations < 2 {
        return base;
    }
    let rows = (organizations + 1).min(MAX_ROWS + 1);
    base + GAP + 16. + 4. + ROW * rows as f32
}

/// Beside `near` on the side towards the middle of `work_area`, level with
/// its middle, so it covers neither the card nor the notes above and below it.
fn place(near: Bounds<Pixels>, work_area: Bounds<Pixels>, size: (f32, f32)) -> Bounds<Pixels> {
    let (width, height) = (px(size.0), px(size.1));
    let gap = px(GAP);
    let centre = work_area.origin.x + work_area.size.width / 2.;
    let x = if near.origin.x + near.size.width / 2. > centre {
        near.origin.x - gap - width
    } else {
        near.origin.x + near.size.width + gap
    };
    let y = near.origin.y + (near.size.height - height) / 2.;
    let max_x = work_area.origin.x + work_area.size.width - width;
    let max_y = work_area.origin.y + work_area.size.height - height;
    Bounds::new(
        gpui::point(
            x.max(work_area.origin.x).min(max_x),
            y.max(work_area.origin.y).min(max_y),
        ),
        gpui::size(width, height),
    )
}

/// Opens the panel, closing one already up. `done` gets the choice, or
/// `None` when the panel is dismissed. False when the window could not open,
/// and `done` is never called.
pub fn open(
    request: Request,
    work_area: Bounds<Pixels>,
    done: impl FnOnce(Option<LinkOptions>, &mut App) + 'static,
    cx: &mut App,
) -> bool {
    if let Some(OpenPanel(handle)) = cx.try_global::<OpenPanel>() {
        let handle = *handle;
        handle
            .update(cx, |view, window, cx| view.finish(None, window, cx))
            .ok();
    }
    let size = (WIDTH, height(request.organizations.len()));
    let bounds = place(request.near, work_area, size);
    let opened = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| LinkOptionsView::new(request, Box::new(done), window, cx)),
    );
    match opened {
        Ok(handle) => {
            handle
                .update(cx, |_, window, _| window.activate_window())
                .ok();
            cx.set_global(OpenPanel(handle));
            true
        }
        Err(error) => {
            tracing::error!("opening the link options failed: {error:#}");
            false
        }
    }
}

pub struct LinkOptionsView {
    theme: Theme,
    name: Entity<ui::TextInputState>,
    organizations: Vec<(String, String)>,
    /// The chosen organization; `None` is the account's default.
    organization: Option<usize>,
    done: Option<Done>,
    _subscriptions: Vec<Subscription>,
}

impl LinkOptionsView {
    fn new(request: Request, done: Done, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, false);
        let name = cx.new(|cx| {
            let mut state = ui::TextInputState::single_line(window, cx);
            state.set_text(request.name.clone(), cx);
            state.set_placeholder(tr::screenshot_card::link_options::name_placeholder());
            state
        });
        name.update(cx, |state, cx| state.focus_and_select_all(window, cx));
        let typed = cx.subscribe_in(
            &name,
            window,
            |this, _, event: &ui::TextInputEvent, window, cx| match event {
                ui::TextInputEvent::Confirmed => this.confirm(window, cx),
                ui::TextInputEvent::Cancelled => this.finish(None, window, cx),
                _ => {}
            },
        );
        // A click anywhere else dismisses it, as a menu would.
        let left = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.finish(None, window, cx);
            }
        });
        Self {
            theme,
            name,
            organizations: request.organizations,
            organization: None,
            done: Some(done),
            _subscriptions: vec![typed, left],
        }
    }

    fn choice(&self, cx: &App) -> LinkOptions {
        let name = self.name.read(cx).text().trim().to_string();
        LinkOptions {
            name: (!name.is_empty()).then_some(name),
            organization_id: self
                .organization
                .and_then(|index| self.organizations.get(index))
                .map(|(id, _)| id.clone()),
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = self.choice(cx);
        self.finish(Some(choice), window, cx);
    }

    fn finish(&mut self, choice: Option<LinkOptions>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(done) = self.done.take() else {
            return;
        };
        if cx
            .try_global::<OpenPanel>()
            .is_some_and(|OpenPanel(handle)| {
                handle.window_id() == window.window_handle().window_id()
            })
        {
            cx.remove_global::<OpenPanel>();
        }
        window.remove_window();
        cx.defer(move |cx| done(choice, cx));
    }

    fn organization_row(
        &self,
        index: Option<usize>,
        label: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let chosen = self.organization == index;
        div()
            .id(("link-organization", index.map_or(0, |index| index + 1)))
            .h(px(ROW))
            .px(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(theme.settings_text())
            .hover(|style| style.bg(theme.settings_fill()))
            .child(div().truncate().child(label))
            .when(chosen, |this| {
                this.child(
                    svg()
                        .path("icons/check.svg")
                        .size(px(12.))
                        .text_color(theme.blue_9),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.organization = index;
                cx.notify();
            }))
    }
}

impl Render for LinkOptionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme.refresh(window, cx, false);
        let theme = self.theme;
        let label = |text: &'static str| {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.settings_muted())
                .child(text)
        };
        let organizations = (self.organizations.len() >= 2).then(|| {
            let rows: Vec<_> = std::iter::once((
                None,
                tr::screenshot_card::link_options::default_organization().to_string(),
            ))
            .chain(
                self.organizations
                    .iter()
                    .enumerate()
                    .map(|(index, (_, name))| (Some(index), name.clone())),
            )
            .map(|(index, name)| self.organization_row(index, name, cx).into_any_element())
            .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label(tr::screenshot_card::link_options::organization()))
                .child(
                    div()
                        .id("link-organizations")
                        .max_h(px(ROW * (MAX_ROWS + 1) as f32))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .p(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.settings_border())
            .bg(theme.gray_1)
            .shadow_lg()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.settings_text())
                    .child(tr::screenshot_card::link_options::title()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label(tr::screenshot_card::link_options::name()))
                    .child(ui::TextInput::settings(&theme, "link-name", &self.name)),
            )
            .children(organizations)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        ui::Button::settings(
                            &theme,
                            "link-options-cancel",
                            ui::ButtonVariant::Gray,
                            ui::ButtonSize::Sm,
                        )
                        .label(tr::screenshot_card::link_options::cancel())
                        .on_click({
                            let view = cx.entity().downgrade();
                            move |_, window, cx| {
                                view.update(cx, |view, cx| view.finish(None, window, cx))
                                    .ok();
                            }
                        }),
                    )
                    .child(
                        ui::Button::settings(
                            &theme,
                            "link-options-get-link",
                            ui::ButtonVariant::Blue,
                            ui::ButtonSize::Sm,
                        )
                        .label(tr::screenshot_card::upload_tooltip())
                        .on_click({
                            let view = cx.entity().downgrade();
                            move |_, window, cx| {
                                view.update(cx, |view, cx| view.confirm(window, cx)).ok();
                            }
                        }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(width), px(height)))
    }

    #[test]
    fn the_panel_sits_beside_the_card_towards_the_middle_and_stays_on_screen() {
        let work = bounds(0., 25., 1920., 1055.);
        let right_card = bounds(1680., 880., 230., 190.);
        let placed = place(right_card, work, (WIDTH, 160.));
        assert_eq!(placed.origin.x, px(1680. - GAP - WIDTH));
        assert_eq!(placed.origin.y, px(880. + 15.));

        let left_card = bounds(10., 900., 230., 190.);
        let placed = place(left_card, work, (WIDTH, 260.));
        assert_eq!(placed.origin.x, px(10. + 230. + GAP));
        assert_eq!(placed.origin.y, px(1080. - 260.));
    }

    #[test]
    fn organizations_only_take_room_when_there_is_a_choice() {
        assert_eq!(height(0), height(1));
        assert!(height(2) > height(1));
        assert_eq!(height(MAX_ROWS + 3), height(MAX_ROWS));
    }
}
