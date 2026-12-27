//! The text annotation's emoji button on Linux. macOS opens the system
//! character palette (`tool_bar::show_character_palette`); Linux desktops give
//! apps no such panel to call, so Cap draws its own: a search field, a row of
//! categories and an eight-column grid, with the emoji used last first.
//! Picking one types it at the caret and closes the picker, as the palette's
//! popover does on macOS.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Mutex;

use gpui::{
    EntityInputHandler as _, ScrollStrategy, Size, Subscription, UniformListScrollHandle,
    uniform_list,
};

use super::*;

const COLUMNS: usize = 8;
const CELL: f32 = 32.;
/// Six and a half rows: the half row says the grid scrolls.
const GRID_HEIGHT: f32 = CELL * 6.5;
/// The tool popovers' inset and corner (`tool_bar::POPOVER_INSET`,
/// `POPOVER_RADIUS`), with a little more inset for the grid's hover cells.
const INSET: f32 = 8.;
const RADIUS: f32 = 10.;
const SEARCH_HEIGHT: f32 = 28.;
const CATEGORY: f32 = 28.;
const WIDTH: f32 = COLUMNS as f32 * CELL + 2. * INSET + 2.;
const HEIGHT: f32 = 2. * INSET + SEARCH_HEIGHT + 8. + CATEGORY + 6. + GRID_HEIGHT + 2.;
/// Between the text line and the picker, and from the window's edges.
const GAP: f32 = 6.;
const MARGIN: f32 = 8.;
const RECENT_LIMIT: usize = 16;

/// Every editor window shares one list, for as long as Cap runs.
static RECENT: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

pub(super) struct EmojiPicker {
    search: Entity<ui::TextInputState>,
    scroll: UniformListScrollHandle,
    /// The panel's window-space rect, for the press-outside test.
    bounds: BoundsCell,
    /// The grid for the last query, recents and UI language. The editor draws
    /// on every caret blink, and a search walks every name in the language.
    rows: RefCell<Option<(RowsKey, Rc<Vec<Row>>)>>,
    _search_events: Subscription,
}

type RowsKey = (String, Vec<&'static str>, crate::i18n::Locale);

impl EmojiPicker {
    fn rows(&self, query: &str, recent: &[&'static str]) -> Rc<Vec<Row>> {
        let key = (query.to_string(), recent.to_vec(), crate::i18n::current());
        let mut cache = self.rows.borrow_mut();
        if let Some((cached, rows)) = cache.as_ref()
            && *cached == key
        {
            return Rc::clone(rows);
        }
        let fresh = Rc::new(rows(query, recent));
        *cache = Some((key, Rc::clone(&fresh)));
        fresh
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    Recent,
    Smileys,
    Nature,
    Food,
    Activities,
    Travel,
    Objects,
    Symbols,
    Flags,
}

impl Category {
    const ALL: [Self; 9] = [
        Self::Recent,
        Self::Smileys,
        Self::Nature,
        Self::Food,
        Self::Activities,
        Self::Travel,
        Self::Objects,
        Self::Symbols,
        Self::Flags,
    ];

    fn table(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Recent => &[],
            Self::Smileys => table::SMILEYS,
            Self::Nature => table::NATURE,
            Self::Food => table::FOOD,
            Self::Activities => table::ACTIVITIES,
            Self::Travel => table::TRAVEL,
            Self::Objects => table::OBJECTS,
            Self::Symbols => table::SYMBOLS,
            Self::Flags => table::FLAGS,
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Recent => "🕘",
            // Not 😀: DejaVu Sans, on most Linux desktops, has its own
            // outline glyphs for U+1F600-1F64F and would win over the
            // colour font for the icon.
            Self::Smileys => "🤗",
            Self::Nature => "🐻",
            Self::Food => "🍔",
            Self::Activities => "⚽",
            Self::Travel => "🚗",
            Self::Objects => "💡",
            Self::Symbols => "🔣",
            // Not 🏳️: a white flag disappears on the light panel.
            Self::Flags => "🚩",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Recent => tr::screenshot_editor::emoji::recent(),
            Self::Smileys => tr::screenshot_editor::emoji::smileys(),
            Self::Nature => tr::screenshot_editor::emoji::nature(),
            Self::Food => tr::screenshot_editor::emoji::food(),
            Self::Activities => tr::screenshot_editor::emoji::activities(),
            Self::Travel => tr::screenshot_editor::emoji::travel(),
            Self::Objects => tr::screenshot_editor::emoji::objects(),
            Self::Symbols => tr::screenshot_editor::emoji::symbols(),
            Self::Flags => tr::screenshot_editor::emoji::flags(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Header(Category),
    Emoji(Vec<&'static str>),
}

/// Every word of the query starts a word of the emoji's name: "thumbs" finds
/// thumbs up, "flag ger" finds Germany's flag.
fn matches(name: &str, query: &[String]) -> bool {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    query
        .iter()
        .all(|part| words.iter().any(|word| word.starts_with(part.as_str())))
}

fn query_words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// CLDR names and keywords (Unicode CLDR 48 `annotations` and
/// `annotationsDerived`) for the UI language: `emoji<TAB>name|keyword|...`.
/// Searched next to the English names, which always work.
fn local_names(locale: crate::i18n::Locale) -> Option<&'static str> {
    use crate::i18n::Locale;
    Some(match locale {
        Locale::De => include_str!("emoji_names/de.tsv"),
        Locale::Es => include_str!("emoji_names/es.tsv"),
        Locale::Fr => include_str!("emoji_names/fr.tsv"),
        Locale::Hi => include_str!("emoji_names/hi.tsv"),
        Locale::Ja => include_str!("emoji_names/ja.tsv"),
        Locale::ZhCn => include_str!("emoji_names/zh-CN.tsv"),
        Locale::En => return None,
        #[cfg(debug_assertions)]
        Locale::Pseudo => return None,
    })
}

/// Like [`matches`], and a query word in a script without spaces between
/// words (Japanese, Chinese) may sit anywhere in the names.
fn matches_local(names: &str, query: &[String]) -> bool {
    let names = names.to_lowercase();
    let words: Vec<&str> = names
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    query.iter().all(|part| {
        words.iter().any(|word| word.starts_with(part.as_str()))
            || (!part.is_ascii() && names.contains(part.as_str()))
    })
}

fn search(query: &str) -> Vec<&'static str> {
    search_in(query, local_names(crate::i18n::current()))
}

fn search_in(query: &str, local: Option<&'static str>) -> Vec<&'static str> {
    let words = query_words(query);
    if words.is_empty() {
        return Vec::new();
    }
    let phrase = words.join(" ");
    let local: std::collections::HashMap<&str, &str> = local
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| line.split_once('\t'))
        .filter(|(_, names)| matches_local(names, &words))
        .collect();
    let mut found: Vec<(u8, &'static str)> = Category::ALL
        .iter()
        .flat_map(|category| category.table())
        .filter_map(|(emoji, name)| {
            let english = matches(name, &words).then(|| rank(name, &phrase));
            let translated = local.get(emoji).map(|names| {
                let name = names.split('|').next().unwrap_or_default().to_lowercase();
                rank(&name, &phrase)
            });
            Some((english.into_iter().chain(translated).min()?, *emoji))
        })
        .collect();
    // Stable: within a rank, the palette's own order.
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, emoji)| emoji).collect()
}

/// The name itself first ("fire" is 🔥, not ❤️‍🔥), then names that start
/// with the query, then the rest.
fn rank(name: &str, phrase: &str) -> u8 {
    if name == phrase {
        0
    } else if name.starts_with(phrase) {
        1
    } else {
        2
    }
}

fn rows(query: &str, recent: &[&'static str]) -> Vec<Row> {
    if !query_words(query).is_empty() {
        return search(query)
            .chunks(COLUMNS)
            .map(|chunk| Row::Emoji(chunk.to_vec()))
            .collect();
    }
    let mut rows = Vec::new();
    for category in Category::ALL {
        let emoji: Vec<&'static str> = if category == Category::Recent {
            recent.to_vec()
        } else {
            category.table().iter().map(|(emoji, _)| *emoji).collect()
        };
        if emoji.is_empty() {
            continue;
        }
        rows.push(Row::Header(category));
        rows.extend(
            emoji
                .chunks(COLUMNS)
                .map(|chunk| Row::Emoji(chunk.to_vec())),
        );
    }
    rows
}

fn category_at(rows: &[Row], top: usize) -> Option<Category> {
    rows.iter().take(top + 1).rev().find_map(|row| match row {
        Row::Header(category) => Some(*category),
        Row::Emoji(_) => None,
    })
}

fn header_row(rows: &[Row], category: Category) -> Option<usize> {
    rows.iter().position(|row| *row == Row::Header(category))
}

/// The row at the top of the grid. gpui keeps its own reader of this
/// (`logical_scroll_top_index`) behind its test-support feature.
fn top_row(scroll: &UniformListScrollHandle) -> usize {
    let state = scroll.0.borrow();
    state.deferred_scroll_to_item.as_ref().map_or_else(
        || state.base_handle.logical_scroll_top().0,
        |deferred| deferred.item_index,
    )
}

fn recent() -> Vec<&'static str> {
    RECENT.lock().map(|list| list.clone()).unwrap_or_default()
}

fn remember(list: &mut Vec<&'static str>, emoji: &'static str) {
    list.retain(|kept| *kept != emoji);
    list.insert(0, emoji);
    list.truncate(RECENT_LIMIT);
}

/// Under the text line, centred on the button; above the button when the
/// window has no room below. Window-space pixels.
fn place(
    button: Bounds<Pixels>,
    text: Option<Bounds<Pixels>>,
    viewport: Size<Pixels>,
) -> (f32, f32) {
    let viewport_width = f32::from(viewport.width);
    let viewport_height = f32::from(viewport.height);
    let button_top = f32::from(button.origin.y);
    let button_bottom = button_top + f32::from(button.size.height);
    let below = text.map_or(button_bottom, |text| {
        (f32::from(text.origin.y) + f32::from(text.size.height)).max(button_bottom)
    }) + GAP;
    let above = button_top - GAP - HEIGHT;
    let top = if below + HEIGHT <= viewport_height - MARGIN {
        below
    } else if above >= MARGIN {
        above
    } else {
        (viewport_height - MARGIN - HEIGHT).max(MARGIN)
    };
    let center = f32::from(button.origin.x) + f32::from(button.size.width) / 2.;
    let left = (center - WIDTH / 2.).clamp(MARGIN, (viewport_width - WIDTH - MARGIN).max(MARGIN));
    (left, top)
}

impl ScreenshotEditorWindow {
    pub(super) fn toggle_emoji_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotation_state.emoji_picker.is_some() {
            self.close_emoji_picker(window, cx);
            return;
        }
        // A pick replaces the field's marked range, so an IME composition in
        // progress would be lost; keep what was composed as typed text.
        if let Some(input) = self.annotation_state.text_input.clone() {
            input.update(cx, |input, cx| input.unmark_text(window, cx));
        }
        let search = cx.new(|cx| {
            let mut search = ui::TextInputState::single_line(window, cx);
            search.set_placeholder(tr::screenshot_editor::emoji::search());
            search
        });
        let search_events = cx.subscribe_in(
            &search,
            window,
            |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                this.on_emoji_search_event(event, window, cx);
            },
        );
        let focus = search.read(cx).focus_handle();
        self.annotation_state.emoji_picker = Some(EmojiPicker {
            search,
            scroll: UniformListScrollHandle::new(),
            bounds: BoundsCell::default(),
            rows: RefCell::new(None),
            _search_events: search_events,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_emoji_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.emoji_picker = None;
        if let Some(input) = self.annotation_state.text_input.clone() {
            let focus = input.read(cx).focus_handle();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// The text field's own events while the picker is open. Escape closes the
    /// picker before it ends the edit, and focus moving to the picker's search
    /// is not a blur that commits. `true` means the event is used up.
    pub(super) fn emoji_picker_takes_text_event(
        &mut self,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = self.annotation_state.emoji_picker.as_ref() else {
            return false;
        };
        match event {
            ui::TextInputEvent::Cancelled => {
                self.close_emoji_picker(window, cx);
                true
            }
            ui::TextInputEvent::Blurred => picker.search.read(cx).is_focused(window),
            ui::TextInputEvent::Changed | ui::TextInputEvent::Confirmed => false,
        }
    }

    fn on_emoji_search_event(
        &mut self,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.annotation_state.emoji_picker.as_ref() else {
            return;
        };
        match event {
            ui::TextInputEvent::Changed => {
                picker.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
            ui::TextInputEvent::Confirmed => {
                let query = picker.search.read(cx).text().to_string();
                if let Some(first) = search(&query).first() {
                    self.pick_emoji(first, window, cx);
                }
            }
            ui::TextInputEvent::Cancelled => self.close_emoji_picker(window, cx),
            // Focus left the search for something that is not the text: the
            // same blur that ends the edit when the picker is closed.
            ui::TextInputEvent::Blurred => {
                let text_focused = self
                    .annotation_state
                    .text_input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).is_focused(window));
                if !text_focused {
                    self.commit_text_edit(window, cx);
                }
            }
        }
    }

    fn pick_emoji(&mut self, emoji: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(mut list) = RECENT.lock() {
            remember(&mut list, emoji);
        }
        self.annotation_state.emoji_picker = None;
        if let Some(input) = self.annotation_state.text_input.clone() {
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, emoji, window, cx);
            });
            let focus = input.read(cx).focus_handle();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn show_emoji_category(&mut self, category: Category, cx: &mut Context<Self>) {
        let Some(picker) = self.annotation_state.emoji_picker.as_ref() else {
            return;
        };
        picker
            .search
            .update(cx, |search, cx| search.set_text("", cx));
        if let Some(row) = header_row(&rows("", &recent()), category) {
            picker
                .scroll
                .scroll_to_item_strict(row, ScrollStrategy::Top);
        }
        cx.notify();
    }

    pub(super) fn emoji_picker_contains(&self, position: Point<Pixels>) -> bool {
        self.annotation_state
            .emoji_picker
            .as_ref()
            .and_then(|picker| picker.bounds.get())
            .is_some_and(|bounds| bounds.contains(&position))
    }

    pub(super) fn render_emoji_picker(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.annotation_state.emoji_picker.as_ref()?;
        self.annotation_state.editing.as_ref()?;
        let Some(button) = self.annotation_state.emoji_button.get() else {
            picker.bounds.set(None);
            cx.defer_in(window, |this, window, cx| {
                if this.annotation_state.emoji_picker.is_some()
                    && this.annotation_state.emoji_button.get().is_none()
                {
                    this.close_emoji_picker(window, cx);
                }
            });
            return None;
        };
        let (left, top) = place(button, self.text_editor_bounds(), window.viewport_size());
        let theme = self.theme;
        let query = picker.search.read(cx).text().to_string();
        let searching = !query_words(&query).is_empty();
        let recent = recent();
        let rows = picker.rows(&query, &recent);
        let active = (!searching)
            .then(|| category_at(&rows, top_row(&picker.scroll)))
            .flatten();
        let has_recent = !recent.is_empty();

        let categories = div()
            .flex()
            .flex_row()
            .justify_between()
            .h(px(CATEGORY))
            .children(
                Category::ALL
                    .into_iter()
                    .enumerate()
                    .filter(|(_, category)| has_recent || *category != Category::Recent)
                    .map(|(index, category)| {
                        div()
                            .id(("screenshot-emoji-category", index))
                            .size(px(CATEGORY))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .text_size(px(16.))
                            .when(active == Some(category), |this| this.bg(theme.gray_4))
                            .hover(|style| style.bg(theme.gray_4))
                            .child(category.icon())
                            .tooltip(move |_window, cx| {
                                ui::Tooltip::new(&theme, category.name()).view(cx)
                            })
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation();
                                this.show_emoji_category(category, cx);
                            }))
                    }),
            );

        let grid = if rows.is_empty() {
            div()
                .h(px(GRID_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(theme.gray_11)
                .child(tr::screenshot_editor::emoji::no_results())
                .into_any_element()
        } else {
            let count = rows.len();
            uniform_list(
                "screenshot-emoji-grid",
                count,
                cx.processor(move |_this, range: Range<usize>, _window, cx| {
                    range
                        .map(|index| render_row(index, &rows[index], theme, cx))
                        .collect()
                }),
            )
            .track_scroll(&picker.scroll)
            .h(px(GRID_HEIGHT))
            .into_any_element()
        };

        let cell = picker.bounds.clone();
        Some(
            div()
                .id("screenshot-emoji-picker")
                .occlude()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(WIDTH))
                .p(px(INSET))
                .flex()
                .flex_col()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(theme.gray_5)
                .bg(theme.gray_2)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .child(
                    ui::TextInput::search(&theme, "screenshot-emoji-search", &picker.search)
                        .height(px(SEARCH_HEIGHT))
                        .text_size(px(13.)),
                )
                .child(div().mt(px(8.)).child(categories))
                .child(div().mt(px(6.)).child(grid))
                .into_any_element(),
        )
    }
}

fn render_row(
    index: usize,
    row: &Row,
    theme: Theme,
    cx: &mut Context<ScreenshotEditorWindow>,
) -> AnyElement {
    match row {
        Row::Header(category) => div()
            .h(px(CELL))
            .px(px(6.))
            .pb(px(4.))
            .flex()
            .items_end()
            .text_size(px(12.))
            .text_color(theme.gray_11)
            .child(category.name())
            .into_any_element(),
        Row::Emoji(emoji) => div()
            .h(px(CELL))
            .flex()
            .flex_row()
            .children(emoji.iter().enumerate().map(|(column, emoji)| {
                let emoji: &'static str = emoji;
                div()
                    .id(("screenshot-emoji", index * COLUMNS + column))
                    .size(px(CELL))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .text_size(px(22.))
                    .hover(|style| style.bg(theme.gray_4))
                    .child(emoji)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.pick_emoji(emoji, window, cx);
                    }))
            }))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_the_start_of_each_word() {
        assert_eq!(search("thumbs").first(), Some(&"👍"));
        assert_eq!(search("fire").first(), Some(&"🔥"));
        assert_eq!(search("Red heart").first(), Some(&"❤️"));
        assert!(search("flag ger").contains(&"🇩🇪"));
        assert!(search("HEART").contains(&"❤️"));
        assert!(search("art").iter().all(|emoji| *emoji != "❤️"));
        assert!(search("zzzz").is_empty());
        assert!(search("  ").is_empty());
    }

    #[test]
    fn search_also_finds_names_in_the_ui_language() {
        let german = local_names(crate::i18n::Locale::De);
        assert!(search_in("Deutschland", german).contains(&"🇩🇪"));
        assert!(search_in("lachen", german).contains(&"😀"));
        assert_eq!(search_in("thumbs", german).first(), Some(&"👍"));
        let japanese = local_names(crate::i18n::Locale::Ja);
        assert!(search_in("笑", japanese).contains(&"😀"));
        assert!(search_in("Deutschland", None).is_empty());
        for locale in crate::i18n::Locale::ALL {
            let Some(names) = local_names(locale) else {
                continue;
            };
            assert_eq!(names.lines().count(), 1870, "{locale:?}");
        }
    }

    #[test]
    fn every_row_fits_the_grid_and_every_emoji_is_listed_once() {
        let rows = rows("", &[]);
        let mut seen = std::collections::HashSet::new();
        for row in &rows {
            if let Row::Emoji(emoji) = row {
                assert!(!emoji.is_empty() && emoji.len() <= COLUMNS);
                for emoji in emoji {
                    assert!(seen.insert(*emoji), "{emoji} twice");
                }
            }
        }
        let total: usize = Category::ALL
            .iter()
            .map(|category| category.table().len())
            .sum();
        assert_eq!(seen.len(), total);
        assert!(total > 1800, "{total}");
        assert_eq!(header_row(&rows, Category::Recent), None);
        assert_eq!(rows[0], Row::Header(Category::Smileys));
        assert!(
            Category::ALL
                .iter()
                .flat_map(|category| category.table())
                .all(|(emoji, name)| !emoji.is_empty() && !name.is_empty())
        );
    }

    #[test]
    fn recent_emoji_lead_newest_first_without_repeats() {
        let mut list = Vec::new();
        for emoji in ["😀", "🎉", "😀"] {
            remember(&mut list, emoji);
        }
        assert_eq!(list, ["😀", "🎉"]);
        for emoji in table::FOOD.iter().take(RECENT_LIMIT + 4) {
            remember(&mut list, emoji.0);
        }
        assert_eq!(list.len(), RECENT_LIMIT);

        let rows = rows("", &["🎉", "😀"]);
        assert_eq!(rows[0], Row::Header(Category::Recent));
        assert_eq!(rows[1], Row::Emoji(vec!["🎉", "😀"]));
        assert_eq!(category_at(&rows, 1), Some(Category::Recent));
        let smileys = header_row(&rows, Category::Smileys).unwrap();
        assert_eq!(category_at(&rows, smileys + 3), Some(Category::Smileys));
    }

    #[test]
    fn the_picker_hangs_under_the_text_and_flips_above_near_the_bottom() {
        let button = Bounds::new(
            gpui::point(px(300.), px(100.)),
            gpui::size(px(22.), px(22.)),
        );
        let text = Bounds::new(
            gpui::point(px(250.), px(130.)),
            gpui::size(px(120.), px(40.)),
        );
        let viewport = gpui::size(px(1000.), px(800.));
        let (left, top) = place(button, Some(text), viewport);
        assert_eq!(top, 170. + GAP);
        assert_eq!(left, 311. - WIDTH / 2.);

        let low = Bounds::new(
            gpui::point(px(300.), px(700.)),
            gpui::size(px(22.), px(22.)),
        );
        let (_, top) = place(low, None, viewport);
        assert_eq!(top, 700. - GAP - HEIGHT);

        let edge = Bounds::new(gpui::point(px(2.), px(100.)), gpui::size(px(22.), px(22.)));
        assert_eq!(place(edge, None, viewport).0, MARGIN);
    }

    mod editor {
        use super::super::*;
        use crate::editor_edits::ProjectHistory;
        use gpui::{Render, TestAppContext, VisualTestContext};

        struct Host {
            editor: Entity<ScreenshotEditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.editor.clone())
            }
        }

        /// An 800x600 frame with one text annotation open for editing.
        fn editing(
            cx: &mut TestAppContext,
        ) -> (Entity<ScreenshotEditorWindow>, &mut VisualTestContext) {
            cx.update(ui::bind_text_input_keys);
            let project = tempfile::tempdir().unwrap();
            let (host, cx) = cx.add_window_view(move |window, cx| {
                let editor =
                    cx.new(|cx| ScreenshotEditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| {
                    let settings = crate::screenshot_tools::ToolSettings::default();
                    let mut text = crate::screenshot_tools::new_annotation(
                        Tool::Text,
                        &settings,
                        (200., 200.),
                        "t".into(),
                    )
                    .unwrap();
                    text.text = Some("Hi".into());
                    editor.project = cap_project::ProjectConfiguration {
                        annotations: vec![text],
                        background: cap_project::BackgroundConfiguration {
                            padding: 0.,
                            rounding: 0.,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    editor.history = ProjectHistory::new(editor.project.clone());
                    editor.frame_size = (800., 600.);
                    editor.image_size = Some((800, 600));
                    editor.frame = Some(crate::library::rgba_to_render_image(
                        image::RgbaImage::from_pixel(800, 600, image::Rgba([236, 236, 236, 255])),
                    ));
                    editor.ready = true;
                    editor.selected_annotation = Some("t".into());
                    window.focus(&editor.focus, cx);
                });
                Host {
                    editor,
                    _project: project,
                }
            });
            let editor = host.read_with(cx, |host, _| host.editor.clone());
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.open_selected_text(window, cx));
            });
            cx.run_until_parked();
            draw(cx);
            (editor, cx)
        }

        /// Twice: the first pass measures the preview area the layer is
        /// placed in, the second draws the layer, the button and the picker.
        fn draw(cx: &mut VisualTestContext) {
            for _ in 0..2 {
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear();
                });
            }
        }

        fn text(editor: &Entity<ScreenshotEditorWindow>, cx: &mut VisualTestContext) -> String {
            editor.read_with(cx, |editor, cx| {
                editor
                    .annotation_state
                    .text_input
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .text()
                    .to_string()
            })
        }

        fn open_picker(editor: &Entity<ScreenshotEditorWindow>, cx: &mut VisualTestContext) {
            editor.update_in(cx, |editor, window, cx| {
                editor.open_emoji_picker(window, cx)
            });
            cx.run_until_parked();
            draw(cx);
        }

        #[gpui::test]
        fn the_text_editor_shows_the_emoji_button(cx: &mut TestAppContext) {
            let (editor, cx) = editing(cx);
            editor.read_with(cx, |editor, _| {
                assert!(editor.annotation_state.editing.is_some());
                assert!(editor.annotation_state.emoji_button.get().is_some());
            });
        }

        #[gpui::test]
        fn searching_keeps_the_edit_open_and_a_pick_types_at_the_caret(cx: &mut TestAppContext) {
            let (editor, cx) = editing(cx);
            open_picker(&editor, cx);
            editor.read_with(cx, |editor, _| {
                assert!(editor.annotation_state.emoji_picker.is_some());
                assert!(
                    editor.annotation_state.editing.is_some(),
                    "search focus ended the edit"
                );
            });
            cx.simulate_input("thumbs");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(text(&editor, cx), "Hi👍");
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.annotation_state.emoji_picker.is_none());
                assert!(editor.annotation_state.editing.is_some());
                let input = editor.annotation_state.text_input.clone().unwrap();
                assert!(input.read(cx).is_focused(window));
                assert_eq!(recent().first(), Some(&"👍"));
                editor.commit_text_edit(window, cx);
                assert_eq!(editor.project.annotations[0].text.as_deref(), Some("Hi👍"));
            });
        }

        #[gpui::test]
        fn a_pick_keeps_text_still_being_composed(cx: &mut TestAppContext) {
            let (editor, cx) = editing(cx);
            editor.update_in(cx, |editor, window, cx| {
                let input = editor.annotation_state.text_input.clone().unwrap();
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "か", None, window, cx);
                });
            });
            open_picker(&editor, cx);
            cx.simulate_input("thumbs");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(text(&editor, cx), "Hiか👍");
        }

        #[gpui::test]
        fn a_hidden_picker_hit_target_closes_without_committing(cx: &mut TestAppContext) {
            let (editor, cx) = editing(cx);
            open_picker(&editor, cx);
            let old = editor
                .read_with(cx, |editor, _| {
                    editor
                        .annotation_state
                        .emoji_picker
                        .as_ref()
                        .and_then(|picker| picker.bounds.get())
                })
                .expect("picker visible")
                .center();
            editor.update(cx, |editor, cx| {
                editor.zoom = 8.;
                editor.pan.0 = -3000.;
                cx.notify();
            });
            draw(cx);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.annotation_state.emoji_button.get().is_none());
                assert!(!editor.emoji_picker_contains(old));
                assert!(editor.annotation_state.emoji_picker.is_none());
                assert!(editor.annotation_state.editing.is_some());
            });
        }

        #[gpui::test]
        fn escape_closes_the_picker_before_the_edit(cx: &mut TestAppContext) {
            let (editor, cx) = editing(cx);
            open_picker(&editor, cx);
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.annotation_state.emoji_picker.is_none());
                assert!(editor.annotation_state.editing.is_some());
            });
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.annotation_state.editing.is_none());
            });
        }

        #[gpui::test]
        fn a_press_on_the_picker_stays_in_the_edit_and_one_outside_commits(
            cx: &mut TestAppContext,
        ) {
            let (editor, cx) = editing(cx);
            open_picker(&editor, cx);
            let bounds = editor.read_with(cx, |editor, _| {
                editor
                    .annotation_state
                    .emoji_picker
                    .as_ref()
                    .and_then(|picker| picker.bounds.get())
                    .expect("the picker was drawn")
            });
            let inside = gpui::point(
                bounds.origin.x + px(WIDTH / 2.),
                bounds.origin.y + px(HEIGHT - 20.),
            );
            editor.update_in(cx, |editor, window, cx| {
                let press = MouseDownEvent {
                    button: MouseButton::Left,
                    position: inside,
                    modifiers: gpui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                };
                assert!(editor.annotation_mouse_down(&press, window, cx));
                assert!(editor.annotation_state.editing.is_some());
                assert!(editor.annotation_state.emoji_picker.is_some());

                let outside = MouseDownEvent {
                    position: gpui::point(px(5.), px(590.)),
                    ..press
                };
                editor.annotation_mouse_down(&outside, window, cx);
                assert!(editor.annotation_state.editing.is_none());
                assert!(editor.annotation_state.emoji_picker.is_none());
            });
        }

        #[gpui::test]
        fn the_button_closes_an_open_picker(cx: &mut TestAppContext) {
            let (editor, cx) = editing(cx);
            open_picker(&editor, cx);
            open_picker(&editor, cx);
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.annotation_state.emoji_picker.is_none());
                assert!(editor.annotation_state.editing.is_some());
                let input = editor.annotation_state.text_input.clone().unwrap();
                assert!(input.read(cx).is_focused(window));
            });
        }
    }
}

#[rustfmt::skip]
mod table {
pub(super) const SMILEYS: &[(&str, &str)] = &[
    ("😀", "grinning face"),
    ("😃", "grinning face with big eyes"),
    ("😄", "grinning face with smiling eyes"),
    ("😁", "beaming face with smiling eyes"),
    ("😆", "grinning squinting face"),
    ("😅", "grinning face with sweat"),
    ("🤣", "rolling on the floor laughing"),
    ("😂", "face with tears of joy"),
    ("🙂", "slightly smiling face"),
    ("🙃", "upside-down face"),
    ("🫠", "melting face"),
    ("😉", "winking face"),
    ("😊", "smiling face with smiling eyes"),
    ("😇", "smiling face with halo"),
    ("🥰", "smiling face with hearts"),
    ("😍", "smiling face with heart-eyes"),
    ("🤩", "star-struck"),
    ("😘", "face blowing a kiss"),
    ("😗", "kissing face"),
    ("☺️", "smiling face"),
    ("😚", "kissing face with closed eyes"),
    ("😙", "kissing face with smiling eyes"),
    ("🥲", "smiling face with tear"),
    ("😋", "face savoring food"),
    ("😛", "face with tongue"),
    ("😜", "winking face with tongue"),
    ("🤪", "zany face"),
    ("😝", "squinting face with tongue"),
    ("🤑", "money-mouth face"),
    ("🤗", "smiling face with open hands"),
    ("🤭", "face with hand over mouth"),
    ("🫢", "face with open eyes and hand over mouth"),
    ("🫣", "face with peeking eye"),
    ("🤫", "shushing face"),
    ("🤔", "thinking face"),
    ("🫡", "saluting face"),
    ("🤐", "zipper-mouth face"),
    ("🤨", "face with raised eyebrow"),
    ("😐", "neutral face"),
    ("😑", "expressionless face"),
    ("😶", "face without mouth"),
    ("🫥", "dotted line face"),
    ("😶‍🌫️", "face in clouds"),
    ("😏", "smirking face"),
    ("😒", "unamused face"),
    ("🙄", "face with rolling eyes"),
    ("😬", "grimacing face"),
    ("😮‍💨", "face exhaling"),
    ("🤥", "lying face"),
    ("🫨", "shaking face"),
    ("😌", "relieved face"),
    ("😔", "pensive face"),
    ("😪", "sleepy face"),
    ("🤤", "drooling face"),
    ("😴", "sleeping face"),
    ("😷", "face with medical mask"),
    ("🤒", "face with thermometer"),
    ("🤕", "face with head-bandage"),
    ("🤢", "nauseated face"),
    ("🤮", "face vomiting"),
    ("🤧", "sneezing face"),
    ("🥵", "hot face"),
    ("🥶", "cold face"),
    ("🥴", "woozy face"),
    ("😵", "face with crossed-out eyes"),
    ("😵‍💫", "face with spiral eyes"),
    ("🤯", "exploding head"),
    ("🤠", "cowboy hat face"),
    ("🥳", "partying face"),
    ("🥸", "disguised face"),
    ("😎", "smiling face with sunglasses"),
    ("🤓", "nerd face"),
    ("🧐", "face with monocle"),
    ("😕", "confused face"),
    ("🫤", "face with diagonal mouth"),
    ("😟", "worried face"),
    ("🙁", "slightly frowning face"),
    ("☹️", "frowning face"),
    ("😮", "face with open mouth"),
    ("😯", "hushed face"),
    ("😲", "astonished face"),
    ("😳", "flushed face"),
    ("🥺", "pleading face"),
    ("🥹", "face holding back tears"),
    ("😦", "frowning face with open mouth"),
    ("😧", "anguished face"),
    ("😨", "fearful face"),
    ("😰", "anxious face with sweat"),
    ("😥", "sad but relieved face"),
    ("😢", "crying face"),
    ("😭", "loudly crying face"),
    ("😱", "face screaming in fear"),
    ("😖", "confounded face"),
    ("😣", "persevering face"),
    ("😞", "disappointed face"),
    ("😓", "downcast face with sweat"),
    ("😩", "weary face"),
    ("😫", "tired face"),
    ("🥱", "yawning face"),
    ("😤", "face with steam from nose"),
    ("😡", "enraged face"),
    ("😠", "angry face"),
    ("🤬", "face with symbols on mouth"),
    ("😈", "smiling face with horns"),
    ("👿", "angry face with horns"),
    ("💀", "skull"),
    ("☠️", "skull and crossbones"),
    ("💩", "pile of poo"),
    ("🤡", "clown face"),
    ("👹", "ogre"),
    ("👺", "goblin"),
    ("👻", "ghost"),
    ("👽", "alien"),
    ("👾", "alien monster"),
    ("🤖", "robot"),
    ("😺", "grinning cat"),
    ("😸", "grinning cat with smiling eyes"),
    ("😹", "cat with tears of joy"),
    ("😻", "smiling cat with heart-eyes"),
    ("😼", "cat with wry smile"),
    ("😽", "kissing cat"),
    ("🙀", "weary cat"),
    ("😿", "crying cat"),
    ("😾", "pouting cat"),
    ("🙈", "see-no-evil monkey"),
    ("🙉", "hear-no-evil monkey"),
    ("🙊", "speak-no-evil monkey"),
    ("💌", "love letter"),
    ("💘", "heart with arrow"),
    ("💝", "heart with ribbon"),
    ("💖", "sparkling heart"),
    ("💗", "growing heart"),
    ("💓", "beating heart"),
    ("💞", "revolving hearts"),
    ("💕", "two hearts"),
    ("💟", "heart decoration"),
    ("❣️", "heart exclamation"),
    ("💔", "broken heart"),
    ("❤️‍🔥", "heart on fire"),
    ("❤️‍🩹", "mending heart"),
    ("❤️", "red heart"),
    ("🩷", "pink heart"),
    ("🧡", "orange heart"),
    ("💛", "yellow heart"),
    ("💚", "green heart"),
    ("💙", "blue heart"),
    ("🩵", "light blue heart"),
    ("💜", "purple heart"),
    ("🤎", "brown heart"),
    ("🖤", "black heart"),
    ("🩶", "grey heart"),
    ("🤍", "white heart"),
    ("💋", "kiss mark"),
    ("💯", "hundred points"),
    ("💢", "anger symbol"),
    ("💥", "collision"),
    ("💫", "dizzy"),
    ("💦", "sweat droplets"),
    ("💨", "dashing away"),
    ("🕳️", "hole"),
    ("💬", "speech balloon"),
    ("👁️‍🗨️", "eye in speech bubble"),
    ("🗨️", "left speech bubble"),
    ("🗯️", "right anger bubble"),
    ("💭", "thought balloon"),
    ("💤", "zzz"),
    ("👋", "waving hand"),
    ("🤚", "raised back of hand"),
    ("🖐️", "hand with fingers splayed"),
    ("✋", "raised hand"),
    ("🖖", "vulcan salute"),
    ("🫱", "rightwards hand"),
    ("🫲", "leftwards hand"),
    ("🫳", "palm down hand"),
    ("🫴", "palm up hand"),
    ("🫷", "leftwards pushing hand"),
    ("🫸", "rightwards pushing hand"),
    ("👌", "ok hand"),
    ("🤌", "pinched fingers"),
    ("🤏", "pinching hand"),
    ("✌️", "victory hand"),
    ("🤞", "crossed fingers"),
    ("🫰", "hand with index finger and thumb crossed"),
    ("🤟", "love-you gesture"),
    ("🤘", "sign of the horns"),
    ("🤙", "call me hand"),
    ("👈", "backhand index pointing left"),
    ("👉", "backhand index pointing right"),
    ("👆", "backhand index pointing up"),
    ("🖕", "middle finger"),
    ("👇", "backhand index pointing down"),
    ("☝️", "index pointing up"),
    ("🫵", "index pointing at the viewer"),
    ("👍", "thumbs up"),
    ("👎", "thumbs down"),
    ("✊", "raised fist"),
    ("👊", "oncoming fist"),
    ("🤛", "left-facing fist"),
    ("🤜", "right-facing fist"),
    ("👏", "clapping hands"),
    ("🙌", "raising hands"),
    ("🫶", "heart hands"),
    ("👐", "open hands"),
    ("🤲", "palms up together"),
    ("🤝", "handshake"),
    ("🙏", "folded hands"),
    ("✍️", "writing hand"),
    ("💅", "nail polish"),
    ("🤳", "selfie"),
    ("💪", "flexed biceps"),
    ("🦾", "mechanical arm"),
    ("🦿", "mechanical leg"),
    ("🦵", "leg"),
    ("🦶", "foot"),
    ("👂", "ear"),
    ("🦻", "ear with hearing aid"),
    ("👃", "nose"),
    ("🧠", "brain"),
    ("🫀", "anatomical heart"),
    ("🫁", "lungs"),
    ("🦷", "tooth"),
    ("🦴", "bone"),
    ("👀", "eyes"),
    ("👁️", "eye"),
    ("👅", "tongue"),
    ("👄", "mouth"),
    ("🫦", "biting lip"),
    ("👶", "baby"),
    ("🧒", "child"),
    ("👦", "boy"),
    ("👧", "girl"),
    ("🧑", "person"),
    ("👱", "person: blond hair"),
    ("👨", "man"),
    ("🧔", "person: beard"),
    ("🧔‍♂️", "man: beard"),
    ("🧔‍♀️", "woman: beard"),
    ("👨‍🦰", "man: red hair"),
    ("👨‍🦱", "man: curly hair"),
    ("👨‍🦳", "man: white hair"),
    ("👨‍🦲", "man: bald"),
    ("👩", "woman"),
    ("👩‍🦰", "woman: red hair"),
    ("🧑‍🦰", "person: red hair"),
    ("👩‍🦱", "woman: curly hair"),
    ("🧑‍🦱", "person: curly hair"),
    ("👩‍🦳", "woman: white hair"),
    ("🧑‍🦳", "person: white hair"),
    ("👩‍🦲", "woman: bald"),
    ("🧑‍🦲", "person: bald"),
    ("👱‍♀️", "woman: blond hair"),
    ("👱‍♂️", "man: blond hair"),
    ("🧓", "older person"),
    ("👴", "old man"),
    ("👵", "old woman"),
    ("🙍", "person frowning"),
    ("🙍‍♂️", "man frowning"),
    ("🙍‍♀️", "woman frowning"),
    ("🙎", "person pouting"),
    ("🙎‍♂️", "man pouting"),
    ("🙎‍♀️", "woman pouting"),
    ("🙅", "person gesturing no"),
    ("🙅‍♂️", "man gesturing no"),
    ("🙅‍♀️", "woman gesturing no"),
    ("🙆", "person gesturing ok"),
    ("🙆‍♂️", "man gesturing ok"),
    ("🙆‍♀️", "woman gesturing ok"),
    ("💁", "person tipping hand"),
    ("💁‍♂️", "man tipping hand"),
    ("💁‍♀️", "woman tipping hand"),
    ("🙋", "person raising hand"),
    ("🙋‍♂️", "man raising hand"),
    ("🙋‍♀️", "woman raising hand"),
    ("🧏", "deaf person"),
    ("🧏‍♂️", "deaf man"),
    ("🧏‍♀️", "deaf woman"),
    ("🙇", "person bowing"),
    ("🙇‍♂️", "man bowing"),
    ("🙇‍♀️", "woman bowing"),
    ("🤦", "person facepalming"),
    ("🤦‍♂️", "man facepalming"),
    ("🤦‍♀️", "woman facepalming"),
    ("🤷", "person shrugging"),
    ("🤷‍♂️", "man shrugging"),
    ("🤷‍♀️", "woman shrugging"),
    ("🧑‍⚕️", "health worker"),
    ("👨‍⚕️", "man health worker"),
    ("👩‍⚕️", "woman health worker"),
    ("🧑‍🎓", "student"),
    ("👨‍🎓", "man student"),
    ("👩‍🎓", "woman student"),
    ("🧑‍🏫", "teacher"),
    ("👨‍🏫", "man teacher"),
    ("👩‍🏫", "woman teacher"),
    ("🧑‍⚖️", "judge"),
    ("👨‍⚖️", "man judge"),
    ("👩‍⚖️", "woman judge"),
    ("🧑‍🌾", "farmer"),
    ("👨‍🌾", "man farmer"),
    ("👩‍🌾", "woman farmer"),
    ("🧑‍🍳", "cook"),
    ("👨‍🍳", "man cook"),
    ("👩‍🍳", "woman cook"),
    ("🧑‍🔧", "mechanic"),
    ("👨‍🔧", "man mechanic"),
    ("👩‍🔧", "woman mechanic"),
    ("🧑‍🏭", "factory worker"),
    ("👨‍🏭", "man factory worker"),
    ("👩‍🏭", "woman factory worker"),
    ("🧑‍💼", "office worker"),
    ("👨‍💼", "man office worker"),
    ("👩‍💼", "woman office worker"),
    ("🧑‍🔬", "scientist"),
    ("👨‍🔬", "man scientist"),
    ("👩‍🔬", "woman scientist"),
    ("🧑‍💻", "technologist"),
    ("👨‍💻", "man technologist"),
    ("👩‍💻", "woman technologist"),
    ("🧑‍🎤", "singer"),
    ("👨‍🎤", "man singer"),
    ("👩‍🎤", "woman singer"),
    ("🧑‍🎨", "artist"),
    ("👨‍🎨", "man artist"),
    ("👩‍🎨", "woman artist"),
    ("🧑‍✈️", "pilot"),
    ("👨‍✈️", "man pilot"),
    ("👩‍✈️", "woman pilot"),
    ("🧑‍🚀", "astronaut"),
    ("👨‍🚀", "man astronaut"),
    ("👩‍🚀", "woman astronaut"),
    ("🧑‍🚒", "firefighter"),
    ("👨‍🚒", "man firefighter"),
    ("👩‍🚒", "woman firefighter"),
    ("👮", "police officer"),
    ("👮‍♂️", "man police officer"),
    ("👮‍♀️", "woman police officer"),
    ("🕵️", "detective"),
    ("🕵️‍♂️", "man detective"),
    ("🕵️‍♀️", "woman detective"),
    ("💂", "guard"),
    ("💂‍♂️", "man guard"),
    ("💂‍♀️", "woman guard"),
    ("🥷", "ninja"),
    ("👷", "construction worker"),
    ("👷‍♂️", "man construction worker"),
    ("👷‍♀️", "woman construction worker"),
    ("🫅", "person with crown"),
    ("🤴", "prince"),
    ("👸", "princess"),
    ("👳", "person wearing turban"),
    ("👳‍♂️", "man wearing turban"),
    ("👳‍♀️", "woman wearing turban"),
    ("👲", "person with skullcap"),
    ("🧕", "woman with headscarf"),
    ("🤵", "person in tuxedo"),
    ("🤵‍♂️", "man in tuxedo"),
    ("🤵‍♀️", "woman in tuxedo"),
    ("👰", "person with veil"),
    ("👰‍♂️", "man with veil"),
    ("👰‍♀️", "woman with veil"),
    ("🤰", "pregnant woman"),
    ("🫃", "pregnant man"),
    ("🫄", "pregnant person"),
    ("🤱", "breast-feeding"),
    ("👩‍🍼", "woman feeding baby"),
    ("👨‍🍼", "man feeding baby"),
    ("🧑‍🍼", "person feeding baby"),
    ("👼", "baby angel"),
    ("🎅", "santa claus"),
    ("🤶", "mrs. claus"),
    ("🧑‍🎄", "mx claus"),
    ("🦸", "superhero"),
    ("🦸‍♂️", "man superhero"),
    ("🦸‍♀️", "woman superhero"),
    ("🦹", "supervillain"),
    ("🦹‍♂️", "man supervillain"),
    ("🦹‍♀️", "woman supervillain"),
    ("🧙", "mage"),
    ("🧙‍♂️", "man mage"),
    ("🧙‍♀️", "woman mage"),
    ("🧚", "fairy"),
    ("🧚‍♂️", "man fairy"),
    ("🧚‍♀️", "woman fairy"),
    ("🧛", "vampire"),
    ("🧛‍♂️", "man vampire"),
    ("🧛‍♀️", "woman vampire"),
    ("🧜", "merperson"),
    ("🧜‍♂️", "merman"),
    ("🧜‍♀️", "mermaid"),
    ("🧝", "elf"),
    ("🧝‍♂️", "man elf"),
    ("🧝‍♀️", "woman elf"),
    ("🧞", "genie"),
    ("🧞‍♂️", "man genie"),
    ("🧞‍♀️", "woman genie"),
    ("🧟", "zombie"),
    ("🧟‍♂️", "man zombie"),
    ("🧟‍♀️", "woman zombie"),
    ("🧌", "troll"),
    ("💆", "person getting massage"),
    ("💆‍♂️", "man getting massage"),
    ("💆‍♀️", "woman getting massage"),
    ("💇", "person getting haircut"),
    ("💇‍♂️", "man getting haircut"),
    ("💇‍♀️", "woman getting haircut"),
    ("🚶", "person walking"),
    ("🚶‍♂️", "man walking"),
    ("🚶‍♀️", "woman walking"),
    ("🧍", "person standing"),
    ("🧍‍♂️", "man standing"),
    ("🧍‍♀️", "woman standing"),
    ("🧎", "person kneeling"),
    ("🧎‍♂️", "man kneeling"),
    ("🧎‍♀️", "woman kneeling"),
    ("🧑‍🦯", "person with white cane"),
    ("👨‍🦯", "man with white cane"),
    ("👩‍🦯", "woman with white cane"),
    ("🧑‍🦼", "person in motorized wheelchair"),
    ("👨‍🦼", "man in motorized wheelchair"),
    ("👩‍🦼", "woman in motorized wheelchair"),
    ("🧑‍🦽", "person in manual wheelchair"),
    ("👨‍🦽", "man in manual wheelchair"),
    ("👩‍🦽", "woman in manual wheelchair"),
    ("🏃", "person running"),
    ("🏃‍♂️", "man running"),
    ("🏃‍♀️", "woman running"),
    ("💃", "woman dancing"),
    ("🕺", "man dancing"),
    ("🕴️", "person in suit levitating"),
    ("👯", "people with bunny ears"),
    ("👯‍♂️", "men with bunny ears"),
    ("👯‍♀️", "women with bunny ears"),
    ("🧖", "person in steamy room"),
    ("🧖‍♂️", "man in steamy room"),
    ("🧖‍♀️", "woman in steamy room"),
    ("🧗", "person climbing"),
    ("🧗‍♂️", "man climbing"),
    ("🧗‍♀️", "woman climbing"),
    ("🤺", "person fencing"),
    ("🏇", "horse racing"),
    ("⛷️", "skier"),
    ("🏂", "snowboarder"),
    ("🏌️", "person golfing"),
    ("🏌️‍♂️", "man golfing"),
    ("🏌️‍♀️", "woman golfing"),
    ("🏄", "person surfing"),
    ("🏄‍♂️", "man surfing"),
    ("🏄‍♀️", "woman surfing"),
    ("🚣", "person rowing boat"),
    ("🚣‍♂️", "man rowing boat"),
    ("🚣‍♀️", "woman rowing boat"),
    ("🏊", "person swimming"),
    ("🏊‍♂️", "man swimming"),
    ("🏊‍♀️", "woman swimming"),
    ("⛹️", "person bouncing ball"),
    ("⛹️‍♂️", "man bouncing ball"),
    ("⛹️‍♀️", "woman bouncing ball"),
    ("🏋️", "person lifting weights"),
    ("🏋️‍♂️", "man lifting weights"),
    ("🏋️‍♀️", "woman lifting weights"),
    ("🚴", "person biking"),
    ("🚴‍♂️", "man biking"),
    ("🚴‍♀️", "woman biking"),
    ("🚵", "person mountain biking"),
    ("🚵‍♂️", "man mountain biking"),
    ("🚵‍♀️", "woman mountain biking"),
    ("🤸", "person cartwheeling"),
    ("🤸‍♂️", "man cartwheeling"),
    ("🤸‍♀️", "woman cartwheeling"),
    ("🤼", "people wrestling"),
    ("🤼‍♂️", "men wrestling"),
    ("🤼‍♀️", "women wrestling"),
    ("🤽", "person playing water polo"),
    ("🤽‍♂️", "man playing water polo"),
    ("🤽‍♀️", "woman playing water polo"),
    ("🤾", "person playing handball"),
    ("🤾‍♂️", "man playing handball"),
    ("🤾‍♀️", "woman playing handball"),
    ("🤹", "person juggling"),
    ("🤹‍♂️", "man juggling"),
    ("🤹‍♀️", "woman juggling"),
    ("🧘", "person in lotus position"),
    ("🧘‍♂️", "man in lotus position"),
    ("🧘‍♀️", "woman in lotus position"),
    ("🛀", "person taking bath"),
    ("🛌", "person in bed"),
    ("🧑‍🤝‍🧑", "people holding hands"),
    ("👭", "women holding hands"),
    ("👫", "woman and man holding hands"),
    ("👬", "men holding hands"),
    ("💏", "kiss"),
    ("👩‍❤️‍💋‍👨", "kiss: woman, man"),
    ("👨‍❤️‍💋‍👨", "kiss: man, man"),
    ("👩‍❤️‍💋‍👩", "kiss: woman, woman"),
    ("💑", "couple with heart"),
    ("👩‍❤️‍👨", "couple with heart: woman, man"),
    ("👨‍❤️‍👨", "couple with heart: man, man"),
    ("👩‍❤️‍👩", "couple with heart: woman, woman"),
    ("👪", "family"),
    ("👨‍👩‍👦", "family: man, woman, boy"),
    ("👨‍👩‍👧", "family: man, woman, girl"),
    ("👨‍👩‍👧‍👦", "family: man, woman, girl, boy"),
    ("👨‍👩‍👦‍👦", "family: man, woman, boy, boy"),
    ("👨‍👩‍👧‍👧", "family: man, woman, girl, girl"),
    ("👨‍👨‍👦", "family: man, man, boy"),
    ("👨‍👨‍👧", "family: man, man, girl"),
    ("👨‍👨‍👧‍👦", "family: man, man, girl, boy"),
    ("👨‍👨‍👦‍👦", "family: man, man, boy, boy"),
    ("👨‍👨‍👧‍👧", "family: man, man, girl, girl"),
    ("👩‍👩‍👦", "family: woman, woman, boy"),
    ("👩‍👩‍👧", "family: woman, woman, girl"),
    ("👩‍👩‍👧‍👦", "family: woman, woman, girl, boy"),
    ("👩‍👩‍👦‍👦", "family: woman, woman, boy, boy"),
    ("👩‍👩‍👧‍👧", "family: woman, woman, girl, girl"),
    ("👨‍👦", "family: man, boy"),
    ("👨‍👦‍👦", "family: man, boy, boy"),
    ("👨‍👧", "family: man, girl"),
    ("👨‍👧‍👦", "family: man, girl, boy"),
    ("👨‍👧‍👧", "family: man, girl, girl"),
    ("👩‍👦", "family: woman, boy"),
    ("👩‍👦‍👦", "family: woman, boy, boy"),
    ("👩‍👧", "family: woman, girl"),
    ("👩‍👧‍👦", "family: woman, girl, boy"),
    ("👩‍👧‍👧", "family: woman, girl, girl"),
    ("🗣️", "speaking head"),
    ("👤", "bust in silhouette"),
    ("👥", "busts in silhouette"),
    ("🫂", "people hugging"),
    ("👣", "footprints"),
];

pub(super) const NATURE: &[(&str, &str)] = &[
    ("🐵", "monkey face"),
    ("🐒", "monkey"),
    ("🦍", "gorilla"),
    ("🦧", "orangutan"),
    ("🐶", "dog face"),
    ("🐕", "dog"),
    ("🦮", "guide dog"),
    ("🐕‍🦺", "service dog"),
    ("🐩", "poodle"),
    ("🐺", "wolf"),
    ("🦊", "fox"),
    ("🦝", "raccoon"),
    ("🐱", "cat face"),
    ("🐈", "cat"),
    ("🐈‍⬛", "black cat"),
    ("🦁", "lion"),
    ("🐯", "tiger face"),
    ("🐅", "tiger"),
    ("🐆", "leopard"),
    ("🐴", "horse face"),
    ("🫎", "moose"),
    ("🫏", "donkey"),
    ("🐎", "horse"),
    ("🦄", "unicorn"),
    ("🦓", "zebra"),
    ("🦌", "deer"),
    ("🦬", "bison"),
    ("🐮", "cow face"),
    ("🐂", "ox"),
    ("🐃", "water buffalo"),
    ("🐄", "cow"),
    ("🐷", "pig face"),
    ("🐖", "pig"),
    ("🐗", "boar"),
    ("🐽", "pig nose"),
    ("🐏", "ram"),
    ("🐑", "ewe"),
    ("🐐", "goat"),
    ("🐪", "camel"),
    ("🐫", "two-hump camel"),
    ("🦙", "llama"),
    ("🦒", "giraffe"),
    ("🐘", "elephant"),
    ("🦣", "mammoth"),
    ("🦏", "rhinoceros"),
    ("🦛", "hippopotamus"),
    ("🐭", "mouse face"),
    ("🐁", "mouse"),
    ("🐀", "rat"),
    ("🐹", "hamster"),
    ("🐰", "rabbit face"),
    ("🐇", "rabbit"),
    ("🐿️", "chipmunk"),
    ("🦫", "beaver"),
    ("🦔", "hedgehog"),
    ("🦇", "bat"),
    ("🐻", "bear"),
    ("🐻‍❄️", "polar bear"),
    ("🐨", "koala"),
    ("🐼", "panda"),
    ("🦥", "sloth"),
    ("🦦", "otter"),
    ("🦨", "skunk"),
    ("🦘", "kangaroo"),
    ("🦡", "badger"),
    ("🐾", "paw prints"),
    ("🦃", "turkey"),
    ("🐔", "chicken"),
    ("🐓", "rooster"),
    ("🐣", "hatching chick"),
    ("🐤", "baby chick"),
    ("🐥", "front-facing baby chick"),
    ("🐦", "bird"),
    ("🐧", "penguin"),
    ("🕊️", "dove"),
    ("🦅", "eagle"),
    ("🦆", "duck"),
    ("🦢", "swan"),
    ("🦉", "owl"),
    ("🦤", "dodo"),
    ("🪶", "feather"),
    ("🦩", "flamingo"),
    ("🦚", "peacock"),
    ("🦜", "parrot"),
    ("🪽", "wing"),
    ("🐦‍⬛", "black bird"),
    ("🪿", "goose"),
    ("🐸", "frog"),
    ("🐊", "crocodile"),
    ("🐢", "turtle"),
    ("🦎", "lizard"),
    ("🐍", "snake"),
    ("🐲", "dragon face"),
    ("🐉", "dragon"),
    ("🦕", "sauropod"),
    ("🦖", "t-rex"),
    ("🐳", "spouting whale"),
    ("🐋", "whale"),
    ("🐬", "dolphin"),
    ("🦭", "seal"),
    ("🐟", "fish"),
    ("🐠", "tropical fish"),
    ("🐡", "blowfish"),
    ("🦈", "shark"),
    ("🐙", "octopus"),
    ("🐚", "spiral shell"),
    ("🪸", "coral"),
    ("🪼", "jellyfish"),
    ("🐌", "snail"),
    ("🦋", "butterfly"),
    ("🐛", "bug"),
    ("🐜", "ant"),
    ("🐝", "honeybee"),
    ("🪲", "beetle"),
    ("🐞", "lady beetle"),
    ("🦗", "cricket"),
    ("🪳", "cockroach"),
    ("🕷️", "spider"),
    ("🕸️", "spider web"),
    ("🦂", "scorpion"),
    ("🦟", "mosquito"),
    ("🪰", "fly"),
    ("🪱", "worm"),
    ("🦠", "microbe"),
    ("💐", "bouquet"),
    ("🌸", "cherry blossom"),
    ("💮", "white flower"),
    ("🪷", "lotus"),
    ("🏵️", "rosette"),
    ("🌹", "rose"),
    ("🥀", "wilted flower"),
    ("🌺", "hibiscus"),
    ("🌻", "sunflower"),
    ("🌼", "blossom"),
    ("🌷", "tulip"),
    ("🪻", "hyacinth"),
    ("🌱", "seedling"),
    ("🪴", "potted plant"),
    ("🌲", "evergreen tree"),
    ("🌳", "deciduous tree"),
    ("🌴", "palm tree"),
    ("🌵", "cactus"),
    ("🌾", "sheaf of rice"),
    ("🌿", "herb"),
    ("☘️", "shamrock"),
    ("🍀", "four leaf clover"),
    ("🍁", "maple leaf"),
    ("🍂", "fallen leaf"),
    ("🍃", "leaf fluttering in wind"),
    ("🪹", "empty nest"),
    ("🪺", "nest with eggs"),
    ("🍄", "mushroom"),
];

pub(super) const FOOD: &[(&str, &str)] = &[
    ("🍇", "grapes"),
    ("🍈", "melon"),
    ("🍉", "watermelon"),
    ("🍊", "tangerine"),
    ("🍋", "lemon"),
    ("🍌", "banana"),
    ("🍍", "pineapple"),
    ("🥭", "mango"),
    ("🍎", "red apple"),
    ("🍏", "green apple"),
    ("🍐", "pear"),
    ("🍑", "peach"),
    ("🍒", "cherries"),
    ("🍓", "strawberry"),
    ("🫐", "blueberries"),
    ("🥝", "kiwi fruit"),
    ("🍅", "tomato"),
    ("🫒", "olive"),
    ("🥥", "coconut"),
    ("🥑", "avocado"),
    ("🍆", "eggplant"),
    ("🥔", "potato"),
    ("🥕", "carrot"),
    ("🌽", "ear of corn"),
    ("🌶️", "hot pepper"),
    ("🫑", "bell pepper"),
    ("🥒", "cucumber"),
    ("🥬", "leafy green"),
    ("🥦", "broccoli"),
    ("🧄", "garlic"),
    ("🧅", "onion"),
    ("🥜", "peanuts"),
    ("🫘", "beans"),
    ("🌰", "chestnut"),
    ("🫚", "ginger root"),
    ("🫛", "pea pod"),
    ("🍞", "bread"),
    ("🥐", "croissant"),
    ("🥖", "baguette bread"),
    ("🫓", "flatbread"),
    ("🥨", "pretzel"),
    ("🥯", "bagel"),
    ("🥞", "pancakes"),
    ("🧇", "waffle"),
    ("🧀", "cheese wedge"),
    ("🍖", "meat on bone"),
    ("🍗", "poultry leg"),
    ("🥩", "cut of meat"),
    ("🥓", "bacon"),
    ("🍔", "hamburger"),
    ("🍟", "french fries"),
    ("🍕", "pizza"),
    ("🌭", "hot dog"),
    ("🥪", "sandwich"),
    ("🌮", "taco"),
    ("🌯", "burrito"),
    ("🫔", "tamale"),
    ("🥙", "stuffed flatbread"),
    ("🧆", "falafel"),
    ("🥚", "egg"),
    ("🍳", "cooking"),
    ("🥘", "shallow pan of food"),
    ("🍲", "pot of food"),
    ("🫕", "fondue"),
    ("🥣", "bowl with spoon"),
    ("🥗", "green salad"),
    ("🍿", "popcorn"),
    ("🧈", "butter"),
    ("🧂", "salt"),
    ("🥫", "canned food"),
    ("🍱", "bento box"),
    ("🍘", "rice cracker"),
    ("🍙", "rice ball"),
    ("🍚", "cooked rice"),
    ("🍛", "curry rice"),
    ("🍜", "steaming bowl"),
    ("🍝", "spaghetti"),
    ("🍠", "roasted sweet potato"),
    ("🍢", "oden"),
    ("🍣", "sushi"),
    ("🍤", "fried shrimp"),
    ("🍥", "fish cake with swirl"),
    ("🥮", "moon cake"),
    ("🍡", "dango"),
    ("🥟", "dumpling"),
    ("🥠", "fortune cookie"),
    ("🥡", "takeout box"),
    ("🦀", "crab"),
    ("🦞", "lobster"),
    ("🦐", "shrimp"),
    ("🦑", "squid"),
    ("🦪", "oyster"),
    ("🍦", "soft ice cream"),
    ("🍧", "shaved ice"),
    ("🍨", "ice cream"),
    ("🍩", "doughnut"),
    ("🍪", "cookie"),
    ("🎂", "birthday cake"),
    ("🍰", "shortcake"),
    ("🧁", "cupcake"),
    ("🥧", "pie"),
    ("🍫", "chocolate bar"),
    ("🍬", "candy"),
    ("🍭", "lollipop"),
    ("🍮", "custard"),
    ("🍯", "honey pot"),
    ("🍼", "baby bottle"),
    ("🥛", "glass of milk"),
    ("☕", "hot beverage"),
    ("🫖", "teapot"),
    ("🍵", "teacup without handle"),
    ("🍶", "sake"),
    ("🍾", "bottle with popping cork"),
    ("🍷", "wine glass"),
    ("🍸", "cocktail glass"),
    ("🍹", "tropical drink"),
    ("🍺", "beer mug"),
    ("🍻", "clinking beer mugs"),
    ("🥂", "clinking glasses"),
    ("🥃", "tumbler glass"),
    ("🫗", "pouring liquid"),
    ("🥤", "cup with straw"),
    ("🧋", "bubble tea"),
    ("🧃", "beverage box"),
    ("🧉", "mate"),
    ("🧊", "ice"),
    ("🥢", "chopsticks"),
    ("🍽️", "fork and knife with plate"),
    ("🍴", "fork and knife"),
    ("🥄", "spoon"),
    ("🔪", "kitchen knife"),
    ("🫙", "jar"),
    ("🏺", "amphora"),
];

pub(super) const ACTIVITIES: &[(&str, &str)] = &[
    ("🎃", "jack-o-lantern"),
    ("🎄", "christmas tree"),
    ("🎆", "fireworks"),
    ("🎇", "sparkler"),
    ("🧨", "firecracker"),
    ("✨", "sparkles"),
    ("🎈", "balloon"),
    ("🎉", "party popper"),
    ("🎊", "confetti ball"),
    ("🎋", "tanabata tree"),
    ("🎍", "pine decoration"),
    ("🎎", "japanese dolls"),
    ("🎏", "carp streamer"),
    ("🎐", "wind chime"),
    ("🎑", "moon viewing ceremony"),
    ("🧧", "red envelope"),
    ("🎀", "ribbon"),
    ("🎁", "wrapped gift"),
    ("🎗️", "reminder ribbon"),
    ("🎟️", "admission tickets"),
    ("🎫", "ticket"),
    ("🎖️", "military medal"),
    ("🏆", "trophy"),
    ("🏅", "sports medal"),
    ("🥇", "1st place medal"),
    ("🥈", "2nd place medal"),
    ("🥉", "3rd place medal"),
    ("⚽", "soccer ball"),
    ("⚾", "baseball"),
    ("🥎", "softball"),
    ("🏀", "basketball"),
    ("🏐", "volleyball"),
    ("🏈", "american football"),
    ("🏉", "rugby football"),
    ("🎾", "tennis"),
    ("🥏", "flying disc"),
    ("🎳", "bowling"),
    ("🏏", "cricket game"),
    ("🏑", "field hockey"),
    ("🏒", "ice hockey"),
    ("🥍", "lacrosse"),
    ("🏓", "ping pong"),
    ("🏸", "badminton"),
    ("🥊", "boxing glove"),
    ("🥋", "martial arts uniform"),
    ("🥅", "goal net"),
    ("⛳", "flag in hole"),
    ("⛸️", "ice skate"),
    ("🎣", "fishing pole"),
    ("🤿", "diving mask"),
    ("🎽", "running shirt"),
    ("🎿", "skis"),
    ("🛷", "sled"),
    ("🥌", "curling stone"),
    ("🎯", "bullseye"),
    ("🪀", "yo-yo"),
    ("🪁", "kite"),
    ("🔫", "water pistol"),
    ("🎱", "pool 8 ball"),
    ("🔮", "crystal ball"),
    ("🪄", "magic wand"),
    ("🎮", "video game"),
    ("🕹️", "joystick"),
    ("🎰", "slot machine"),
    ("🎲", "game die"),
    ("🧩", "puzzle piece"),
    ("🧸", "teddy bear"),
    ("🪅", "piñata"),
    ("🪩", "mirror ball"),
    ("🪆", "nesting dolls"),
    ("♠️", "spade suit"),
    ("♥️", "heart suit"),
    ("♦️", "diamond suit"),
    ("♣️", "club suit"),
    ("♟️", "chess pawn"),
    ("🃏", "joker"),
    ("🀄", "mahjong red dragon"),
    ("🎴", "flower playing cards"),
    ("🎭", "performing arts"),
    ("🖼️", "framed picture"),
    ("🎨", "artist palette"),
    ("🧵", "thread"),
    ("🪡", "sewing needle"),
    ("🧶", "yarn"),
    ("🪢", "knot"),
];

pub(super) const TRAVEL: &[(&str, &str)] = &[
    ("🌍", "globe showing europe-africa"),
    ("🌎", "globe showing americas"),
    ("🌏", "globe showing asia-australia"),
    ("🌐", "globe with meridians"),
    ("🗺️", "world map"),
    ("🗾", "map of japan"),
    ("🧭", "compass"),
    ("🏔️", "snow-capped mountain"),
    ("⛰️", "mountain"),
    ("🌋", "volcano"),
    ("🗻", "mount fuji"),
    ("🏕️", "camping"),
    ("🏖️", "beach with umbrella"),
    ("🏜️", "desert"),
    ("🏝️", "desert island"),
    ("🏞️", "national park"),
    ("🏟️", "stadium"),
    ("🏛️", "classical building"),
    ("🏗️", "building construction"),
    ("🧱", "brick"),
    ("🪨", "rock"),
    ("🪵", "wood"),
    ("🛖", "hut"),
    ("🏘️", "houses"),
    ("🏚️", "derelict house"),
    ("🏠", "house"),
    ("🏡", "house with garden"),
    ("🏢", "office building"),
    ("🏣", "japanese post office"),
    ("🏤", "post office"),
    ("🏥", "hospital"),
    ("🏦", "bank"),
    ("🏨", "hotel"),
    ("🏩", "love hotel"),
    ("🏪", "convenience store"),
    ("🏫", "school"),
    ("🏬", "department store"),
    ("🏭", "factory"),
    ("🏯", "japanese castle"),
    ("🏰", "castle"),
    ("💒", "wedding"),
    ("🗼", "tokyo tower"),
    ("🗽", "statue of liberty"),
    ("⛪", "church"),
    ("🕌", "mosque"),
    ("🛕", "hindu temple"),
    ("🕍", "synagogue"),
    ("⛩️", "shinto shrine"),
    ("🕋", "kaaba"),
    ("⛲", "fountain"),
    ("⛺", "tent"),
    ("🌁", "foggy"),
    ("🌃", "night with stars"),
    ("🏙️", "cityscape"),
    ("🌄", "sunrise over mountains"),
    ("🌅", "sunrise"),
    ("🌆", "cityscape at dusk"),
    ("🌇", "sunset"),
    ("🌉", "bridge at night"),
    ("♨️", "hot springs"),
    ("🎠", "carousel horse"),
    ("🛝", "playground slide"),
    ("🎡", "ferris wheel"),
    ("🎢", "roller coaster"),
    ("💈", "barber pole"),
    ("🎪", "circus tent"),
    ("🚂", "locomotive"),
    ("🚃", "railway car"),
    ("🚄", "high-speed train"),
    ("🚅", "bullet train"),
    ("🚆", "train"),
    ("🚇", "metro"),
    ("🚈", "light rail"),
    ("🚉", "station"),
    ("🚊", "tram"),
    ("🚝", "monorail"),
    ("🚞", "mountain railway"),
    ("🚋", "tram car"),
    ("🚌", "bus"),
    ("🚍", "oncoming bus"),
    ("🚎", "trolleybus"),
    ("🚐", "minibus"),
    ("🚑", "ambulance"),
    ("🚒", "fire engine"),
    ("🚓", "police car"),
    ("🚔", "oncoming police car"),
    ("🚕", "taxi"),
    ("🚖", "oncoming taxi"),
    ("🚗", "automobile"),
    ("🚘", "oncoming automobile"),
    ("🚙", "sport utility vehicle"),
    ("🛻", "pickup truck"),
    ("🚚", "delivery truck"),
    ("🚛", "articulated lorry"),
    ("🚜", "tractor"),
    ("🏎️", "racing car"),
    ("🏍️", "motorcycle"),
    ("🛵", "motor scooter"),
    ("🦽", "manual wheelchair"),
    ("🦼", "motorized wheelchair"),
    ("🛺", "auto rickshaw"),
    ("🚲", "bicycle"),
    ("🛴", "kick scooter"),
    ("🛹", "skateboard"),
    ("🛼", "roller skate"),
    ("🚏", "bus stop"),
    ("🛣️", "motorway"),
    ("🛤️", "railway track"),
    ("🛢️", "oil drum"),
    ("⛽", "fuel pump"),
    ("🛞", "wheel"),
    ("🚨", "police car light"),
    ("🚥", "horizontal traffic light"),
    ("🚦", "vertical traffic light"),
    ("🛑", "stop sign"),
    ("🚧", "construction"),
    ("⚓", "anchor"),
    ("🛟", "ring buoy"),
    ("⛵", "sailboat"),
    ("🛶", "canoe"),
    ("🚤", "speedboat"),
    ("🛳️", "passenger ship"),
    ("⛴️", "ferry"),
    ("🛥️", "motor boat"),
    ("🚢", "ship"),
    ("✈️", "airplane"),
    ("🛩️", "small airplane"),
    ("🛫", "airplane departure"),
    ("🛬", "airplane arrival"),
    ("🪂", "parachute"),
    ("💺", "seat"),
    ("🚁", "helicopter"),
    ("🚟", "suspension railway"),
    ("🚠", "mountain cableway"),
    ("🚡", "aerial tramway"),
    ("🛰️", "satellite"),
    ("🚀", "rocket"),
    ("🛸", "flying saucer"),
    ("🛎️", "bellhop bell"),
    ("🧳", "luggage"),
    ("⌛", "hourglass done"),
    ("⏳", "hourglass not done"),
    ("⌚", "watch"),
    ("⏰", "alarm clock"),
    ("⏱️", "stopwatch"),
    ("⏲️", "timer clock"),
    ("🕰️", "mantelpiece clock"),
    ("🕛", "twelve o’clock"),
    ("🕧", "twelve-thirty"),
    ("🕐", "one o’clock"),
    ("🕜", "one-thirty"),
    ("🕑", "two o’clock"),
    ("🕝", "two-thirty"),
    ("🕒", "three o’clock"),
    ("🕞", "three-thirty"),
    ("🕓", "four o’clock"),
    ("🕟", "four-thirty"),
    ("🕔", "five o’clock"),
    ("🕠", "five-thirty"),
    ("🕕", "six o’clock"),
    ("🕡", "six-thirty"),
    ("🕖", "seven o’clock"),
    ("🕢", "seven-thirty"),
    ("🕗", "eight o’clock"),
    ("🕣", "eight-thirty"),
    ("🕘", "nine o’clock"),
    ("🕤", "nine-thirty"),
    ("🕙", "ten o’clock"),
    ("🕥", "ten-thirty"),
    ("🕚", "eleven o’clock"),
    ("🕦", "eleven-thirty"),
    ("🌑", "new moon"),
    ("🌒", "waxing crescent moon"),
    ("🌓", "first quarter moon"),
    ("🌔", "waxing gibbous moon"),
    ("🌕", "full moon"),
    ("🌖", "waning gibbous moon"),
    ("🌗", "last quarter moon"),
    ("🌘", "waning crescent moon"),
    ("🌙", "crescent moon"),
    ("🌚", "new moon face"),
    ("🌛", "first quarter moon face"),
    ("🌜", "last quarter moon face"),
    ("🌡️", "thermometer"),
    ("☀️", "sun"),
    ("🌝", "full moon face"),
    ("🌞", "sun with face"),
    ("🪐", "ringed planet"),
    ("⭐", "star"),
    ("🌟", "glowing star"),
    ("🌠", "shooting star"),
    ("🌌", "milky way"),
    ("☁️", "cloud"),
    ("⛅", "sun behind cloud"),
    ("⛈️", "cloud with lightning and rain"),
    ("🌤️", "sun behind small cloud"),
    ("🌥️", "sun behind large cloud"),
    ("🌦️", "sun behind rain cloud"),
    ("🌧️", "cloud with rain"),
    ("🌨️", "cloud with snow"),
    ("🌩️", "cloud with lightning"),
    ("🌪️", "tornado"),
    ("🌫️", "fog"),
    ("🌬️", "wind face"),
    ("🌀", "cyclone"),
    ("🌈", "rainbow"),
    ("🌂", "closed umbrella"),
    ("☂️", "umbrella"),
    ("☔", "umbrella with rain drops"),
    ("⛱️", "umbrella on ground"),
    ("⚡", "high voltage"),
    ("❄️", "snowflake"),
    ("☃️", "snowman"),
    ("⛄", "snowman without snow"),
    ("☄️", "comet"),
    ("🔥", "fire"),
    ("💧", "droplet"),
    ("🌊", "water wave"),
];

pub(super) const OBJECTS: &[(&str, &str)] = &[
    ("👓", "glasses"),
    ("🕶️", "sunglasses"),
    ("🥽", "goggles"),
    ("🥼", "lab coat"),
    ("🦺", "safety vest"),
    ("👔", "necktie"),
    ("👕", "t-shirt"),
    ("👖", "jeans"),
    ("🧣", "scarf"),
    ("🧤", "gloves"),
    ("🧥", "coat"),
    ("🧦", "socks"),
    ("👗", "dress"),
    ("👘", "kimono"),
    ("🥻", "sari"),
    ("🩱", "one-piece swimsuit"),
    ("🩲", "briefs"),
    ("🩳", "shorts"),
    ("👙", "bikini"),
    ("👚", "woman’s clothes"),
    ("🪭", "folding hand fan"),
    ("👛", "purse"),
    ("👜", "handbag"),
    ("👝", "clutch bag"),
    ("🛍️", "shopping bags"),
    ("🎒", "backpack"),
    ("🩴", "thong sandal"),
    ("👞", "man’s shoe"),
    ("👟", "running shoe"),
    ("🥾", "hiking boot"),
    ("🥿", "flat shoe"),
    ("👠", "high-heeled shoe"),
    ("👡", "woman’s sandal"),
    ("🩰", "ballet shoes"),
    ("👢", "woman’s boot"),
    ("🪮", "hair pick"),
    ("👑", "crown"),
    ("👒", "woman’s hat"),
    ("🎩", "top hat"),
    ("🎓", "graduation cap"),
    ("🧢", "billed cap"),
    ("🪖", "military helmet"),
    ("⛑️", "rescue worker’s helmet"),
    ("📿", "prayer beads"),
    ("💄", "lipstick"),
    ("💍", "ring"),
    ("💎", "gem stone"),
    ("🔇", "muted speaker"),
    ("🔈", "speaker low volume"),
    ("🔉", "speaker medium volume"),
    ("🔊", "speaker high volume"),
    ("📢", "loudspeaker"),
    ("📣", "megaphone"),
    ("📯", "postal horn"),
    ("🔔", "bell"),
    ("🔕", "bell with slash"),
    ("🎼", "musical score"),
    ("🎵", "musical note"),
    ("🎶", "musical notes"),
    ("🎙️", "studio microphone"),
    ("🎚️", "level slider"),
    ("🎛️", "control knobs"),
    ("🎤", "microphone"),
    ("🎧", "headphone"),
    ("📻", "radio"),
    ("🎷", "saxophone"),
    ("🪗", "accordion"),
    ("🎸", "guitar"),
    ("🎹", "musical keyboard"),
    ("🎺", "trumpet"),
    ("🎻", "violin"),
    ("🪕", "banjo"),
    ("🥁", "drum"),
    ("🪘", "long drum"),
    ("🪇", "maracas"),
    ("🪈", "flute"),
    ("📱", "mobile phone"),
    ("📲", "mobile phone with arrow"),
    ("☎️", "telephone"),
    ("📞", "telephone receiver"),
    ("📟", "pager"),
    ("📠", "fax machine"),
    ("🔋", "battery"),
    ("🪫", "low battery"),
    ("🔌", "electric plug"),
    ("💻", "laptop"),
    ("🖥️", "desktop computer"),
    ("🖨️", "printer"),
    ("⌨️", "keyboard"),
    ("🖱️", "computer mouse"),
    ("🖲️", "trackball"),
    ("💽", "computer disk"),
    ("💾", "floppy disk"),
    ("💿", "optical disk"),
    ("📀", "dvd"),
    ("🧮", "abacus"),
    ("🎥", "movie camera"),
    ("🎞️", "film frames"),
    ("📽️", "film projector"),
    ("🎬", "clapper board"),
    ("📺", "television"),
    ("📷", "camera"),
    ("📸", "camera with flash"),
    ("📹", "video camera"),
    ("📼", "videocassette"),
    ("🔍", "magnifying glass tilted left"),
    ("🔎", "magnifying glass tilted right"),
    ("🕯️", "candle"),
    ("💡", "light bulb"),
    ("🔦", "flashlight"),
    ("🏮", "red paper lantern"),
    ("🪔", "diya lamp"),
    ("📔", "notebook with decorative cover"),
    ("📕", "closed book"),
    ("📖", "open book"),
    ("📗", "green book"),
    ("📘", "blue book"),
    ("📙", "orange book"),
    ("📚", "books"),
    ("📓", "notebook"),
    ("📒", "ledger"),
    ("📃", "page with curl"),
    ("📜", "scroll"),
    ("📄", "page facing up"),
    ("📰", "newspaper"),
    ("🗞️", "rolled-up newspaper"),
    ("📑", "bookmark tabs"),
    ("🔖", "bookmark"),
    ("🏷️", "label"),
    ("💰", "money bag"),
    ("🪙", "coin"),
    ("💴", "yen banknote"),
    ("💵", "dollar banknote"),
    ("💶", "euro banknote"),
    ("💷", "pound banknote"),
    ("💸", "money with wings"),
    ("💳", "credit card"),
    ("🧾", "receipt"),
    ("💹", "chart increasing with yen"),
    ("✉️", "envelope"),
    ("📧", "e-mail"),
    ("📨", "incoming envelope"),
    ("📩", "envelope with arrow"),
    ("📤", "outbox tray"),
    ("📥", "inbox tray"),
    ("📦", "package"),
    ("📫", "closed mailbox with raised flag"),
    ("📪", "closed mailbox with lowered flag"),
    ("📬", "open mailbox with raised flag"),
    ("📭", "open mailbox with lowered flag"),
    ("📮", "postbox"),
    ("🗳️", "ballot box with ballot"),
    ("✏️", "pencil"),
    ("✒️", "black nib"),
    ("🖋️", "fountain pen"),
    ("🖊️", "pen"),
    ("🖌️", "paintbrush"),
    ("🖍️", "crayon"),
    ("📝", "memo"),
    ("💼", "briefcase"),
    ("📁", "file folder"),
    ("📂", "open file folder"),
    ("🗂️", "card index dividers"),
    ("📅", "calendar"),
    ("📆", "tear-off calendar"),
    ("🗒️", "spiral notepad"),
    ("🗓️", "spiral calendar"),
    ("📇", "card index"),
    ("📈", "chart increasing"),
    ("📉", "chart decreasing"),
    ("📊", "bar chart"),
    ("📋", "clipboard"),
    ("📌", "pushpin"),
    ("📍", "round pushpin"),
    ("📎", "paperclip"),
    ("🖇️", "linked paperclips"),
    ("📏", "straight ruler"),
    ("📐", "triangular ruler"),
    ("✂️", "scissors"),
    ("🗃️", "card file box"),
    ("🗄️", "file cabinet"),
    ("🗑️", "wastebasket"),
    ("🔒", "locked"),
    ("🔓", "unlocked"),
    ("🔏", "locked with pen"),
    ("🔐", "locked with key"),
    ("🔑", "key"),
    ("🗝️", "old key"),
    ("🔨", "hammer"),
    ("🪓", "axe"),
    ("⛏️", "pick"),
    ("⚒️", "hammer and pick"),
    ("🛠️", "hammer and wrench"),
    ("🗡️", "dagger"),
    ("⚔️", "crossed swords"),
    ("💣", "bomb"),
    ("🪃", "boomerang"),
    ("🏹", "bow and arrow"),
    ("🛡️", "shield"),
    ("🪚", "carpentry saw"),
    ("🔧", "wrench"),
    ("🪛", "screwdriver"),
    ("🔩", "nut and bolt"),
    ("⚙️", "gear"),
    ("🗜️", "clamp"),
    ("⚖️", "balance scale"),
    ("🦯", "white cane"),
    ("🔗", "link"),
    ("⛓️", "chains"),
    ("🪝", "hook"),
    ("🧰", "toolbox"),
    ("🧲", "magnet"),
    ("🪜", "ladder"),
    ("⚗️", "alembic"),
    ("🧪", "test tube"),
    ("🧫", "petri dish"),
    ("🧬", "dna"),
    ("🔬", "microscope"),
    ("🔭", "telescope"),
    ("📡", "satellite antenna"),
    ("💉", "syringe"),
    ("🩸", "drop of blood"),
    ("💊", "pill"),
    ("🩹", "adhesive bandage"),
    ("🩼", "crutch"),
    ("🩺", "stethoscope"),
    ("🩻", "x-ray"),
    ("🚪", "door"),
    ("🛗", "elevator"),
    ("🪞", "mirror"),
    ("🪟", "window"),
    ("🛏️", "bed"),
    ("🛋️", "couch and lamp"),
    ("🪑", "chair"),
    ("🚽", "toilet"),
    ("🪠", "plunger"),
    ("🚿", "shower"),
    ("🛁", "bathtub"),
    ("🪤", "mouse trap"),
    ("🪒", "razor"),
    ("🧴", "lotion bottle"),
    ("🧷", "safety pin"),
    ("🧹", "broom"),
    ("🧺", "basket"),
    ("🧻", "roll of paper"),
    ("🪣", "bucket"),
    ("🧼", "soap"),
    ("🫧", "bubbles"),
    ("🪥", "toothbrush"),
    ("🧽", "sponge"),
    ("🧯", "fire extinguisher"),
    ("🛒", "shopping cart"),
    ("🚬", "cigarette"),
    ("⚰️", "coffin"),
    ("🪦", "headstone"),
    ("⚱️", "funeral urn"),
    ("🧿", "nazar amulet"),
    ("🪬", "hamsa"),
    ("🗿", "moai"),
    ("🪧", "placard"),
    ("🪪", "identification card"),
];

pub(super) const SYMBOLS: &[(&str, &str)] = &[
    ("🏧", "atm sign"),
    ("🚮", "litter in bin sign"),
    ("🚰", "potable water"),
    ("♿", "wheelchair symbol"),
    ("🚹", "men’s room"),
    ("🚺", "women’s room"),
    ("🚻", "restroom"),
    ("🚼", "baby symbol"),
    ("🚾", "water closet"),
    ("🛂", "passport control"),
    ("🛃", "customs"),
    ("🛄", "baggage claim"),
    ("🛅", "left luggage"),
    ("⚠️", "warning"),
    ("🚸", "children crossing"),
    ("⛔", "no entry"),
    ("🚫", "prohibited"),
    ("🚳", "no bicycles"),
    ("🚭", "no smoking"),
    ("🚯", "no littering"),
    ("🚱", "non-potable water"),
    ("🚷", "no pedestrians"),
    ("📵", "no mobile phones"),
    ("🔞", "no one under eighteen"),
    ("☢️", "radioactive"),
    ("☣️", "biohazard"),
    ("⬆️", "up arrow"),
    ("↗️", "up-right arrow"),
    ("➡️", "right arrow"),
    ("↘️", "down-right arrow"),
    ("⬇️", "down arrow"),
    ("↙️", "down-left arrow"),
    ("⬅️", "left arrow"),
    ("↖️", "up-left arrow"),
    ("↕️", "up-down arrow"),
    ("↔️", "left-right arrow"),
    ("↩️", "right arrow curving left"),
    ("↪️", "left arrow curving right"),
    ("⤴️", "right arrow curving up"),
    ("⤵️", "right arrow curving down"),
    ("🔃", "clockwise vertical arrows"),
    ("🔄", "counterclockwise arrows button"),
    ("🔙", "back arrow"),
    ("🔚", "end arrow"),
    ("🔛", "on! arrow"),
    ("🔜", "soon arrow"),
    ("🔝", "top arrow"),
    ("🛐", "place of worship"),
    ("⚛️", "atom symbol"),
    ("🕉️", "om"),
    ("✡️", "star of david"),
    ("☸️", "wheel of dharma"),
    ("☯️", "yin yang"),
    ("✝️", "latin cross"),
    ("☦️", "orthodox cross"),
    ("☪️", "star and crescent"),
    ("☮️", "peace symbol"),
    ("🕎", "menorah"),
    ("🔯", "dotted six-pointed star"),
    ("🪯", "khanda"),
    ("♈", "aries"),
    ("♉", "taurus"),
    ("♊", "gemini"),
    ("♋", "cancer"),
    ("♌", "leo"),
    ("♍", "virgo"),
    ("♎", "libra"),
    ("♏", "scorpio"),
    ("♐", "sagittarius"),
    ("♑", "capricorn"),
    ("♒", "aquarius"),
    ("♓", "pisces"),
    ("⛎", "ophiuchus"),
    ("🔀", "shuffle tracks button"),
    ("🔁", "repeat button"),
    ("🔂", "repeat single button"),
    ("▶️", "play button"),
    ("⏩", "fast-forward button"),
    ("⏭️", "next track button"),
    ("⏯️", "play or pause button"),
    ("◀️", "reverse button"),
    ("⏪", "fast reverse button"),
    ("⏮️", "last track button"),
    ("🔼", "upwards button"),
    ("⏫", "fast up button"),
    ("🔽", "downwards button"),
    ("⏬", "fast down button"),
    ("⏸️", "pause button"),
    ("⏹️", "stop button"),
    ("⏺️", "record button"),
    ("⏏️", "eject button"),
    ("🎦", "cinema"),
    ("🔅", "dim button"),
    ("🔆", "bright button"),
    ("📶", "antenna bars"),
    ("🛜", "wireless"),
    ("📳", "vibration mode"),
    ("📴", "mobile phone off"),
    ("♀️", "female sign"),
    ("♂️", "male sign"),
    ("⚧️", "transgender symbol"),
    ("✖️", "multiply"),
    ("➕", "plus"),
    ("➖", "minus"),
    ("➗", "divide"),
    ("🟰", "heavy equals sign"),
    ("♾️", "infinity"),
    ("‼️", "double exclamation mark"),
    ("⁉️", "exclamation question mark"),
    ("❓", "red question mark"),
    ("❔", "white question mark"),
    ("❕", "white exclamation mark"),
    ("❗", "red exclamation mark"),
    ("〰️", "wavy dash"),
    ("💱", "currency exchange"),
    ("💲", "heavy dollar sign"),
    ("⚕️", "medical symbol"),
    ("♻️", "recycling symbol"),
    ("⚜️", "fleur-de-lis"),
    ("🔱", "trident emblem"),
    ("📛", "name badge"),
    ("🔰", "japanese symbol for beginner"),
    ("⭕", "hollow red circle"),
    ("✅", "check mark button"),
    ("☑️", "check box with check"),
    ("✔️", "check mark"),
    ("❌", "cross mark"),
    ("❎", "cross mark button"),
    ("➰", "curly loop"),
    ("➿", "double curly loop"),
    ("〽️", "part alternation mark"),
    ("✳️", "eight-spoked asterisk"),
    ("✴️", "eight-pointed star"),
    ("❇️", "sparkle"),
    ("©️", "copyright"),
    ("®️", "registered"),
    ("™️", "trade mark"),
    ("#️⃣", "keycap: #"),
    ("*️⃣", "keycap: *"),
    ("0️⃣", "keycap: 0"),
    ("1️⃣", "keycap: 1"),
    ("2️⃣", "keycap: 2"),
    ("3️⃣", "keycap: 3"),
    ("4️⃣", "keycap: 4"),
    ("5️⃣", "keycap: 5"),
    ("6️⃣", "keycap: 6"),
    ("7️⃣", "keycap: 7"),
    ("8️⃣", "keycap: 8"),
    ("9️⃣", "keycap: 9"),
    ("🔟", "keycap: 10"),
    ("🔠", "input latin uppercase"),
    ("🔡", "input latin lowercase"),
    ("🔢", "input numbers"),
    ("🔣", "input symbols"),
    ("🔤", "input latin letters"),
    ("🅰️", "a button (blood type)"),
    ("🆎", "ab button (blood type)"),
    ("🅱️", "b button (blood type)"),
    ("🆑", "cl button"),
    ("🆒", "cool button"),
    ("🆓", "free button"),
    ("ℹ️", "information"),
    ("🆔", "id button"),
    ("Ⓜ️", "circled m"),
    ("🆕", "new button"),
    ("🆖", "ng button"),
    ("🅾️", "o button (blood type)"),
    ("🆗", "ok button"),
    ("🅿️", "p button"),
    ("🆘", "sos button"),
    ("🆙", "up! button"),
    ("🆚", "vs button"),
    ("🈁", "japanese “here” button"),
    ("🈂️", "japanese “service charge” button"),
    ("🈷️", "japanese “monthly amount” button"),
    ("🈶", "japanese “not free of charge” button"),
    ("🈯", "japanese “reserved” button"),
    ("🉐", "japanese “bargain” button"),
    ("🈹", "japanese “discount” button"),
    ("🈚", "japanese “free of charge” button"),
    ("🈲", "japanese “prohibited” button"),
    ("🉑", "japanese “acceptable” button"),
    ("🈸", "japanese “application” button"),
    ("🈴", "japanese “passing grade” button"),
    ("🈳", "japanese “vacancy” button"),
    ("㊗️", "japanese “congratulations” button"),
    ("㊙️", "japanese “secret” button"),
    ("🈺", "japanese “open for business” button"),
    ("🈵", "japanese “no vacancy” button"),
    ("🔴", "red circle"),
    ("🟠", "orange circle"),
    ("🟡", "yellow circle"),
    ("🟢", "green circle"),
    ("🔵", "blue circle"),
    ("🟣", "purple circle"),
    ("🟤", "brown circle"),
    ("⚫", "black circle"),
    ("⚪", "white circle"),
    ("🟥", "red square"),
    ("🟧", "orange square"),
    ("🟨", "yellow square"),
    ("🟩", "green square"),
    ("🟦", "blue square"),
    ("🟪", "purple square"),
    ("🟫", "brown square"),
    ("⬛", "black large square"),
    ("⬜", "white large square"),
    ("◼️", "black medium square"),
    ("◻️", "white medium square"),
    ("◾", "black medium-small square"),
    ("◽", "white medium-small square"),
    ("▪️", "black small square"),
    ("▫️", "white small square"),
    ("🔶", "large orange diamond"),
    ("🔷", "large blue diamond"),
    ("🔸", "small orange diamond"),
    ("🔹", "small blue diamond"),
    ("🔺", "red triangle pointed up"),
    ("🔻", "red triangle pointed down"),
    ("💠", "diamond with a dot"),
    ("🔘", "radio button"),
    ("🔳", "white square button"),
    ("🔲", "black square button"),
];

pub(super) const FLAGS: &[(&str, &str)] = &[
    ("🏁", "chequered flag"),
    ("🚩", "triangular flag"),
    ("🎌", "crossed flags"),
    ("🏴", "black flag"),
    ("🏳️", "white flag"),
    ("🏳️‍🌈", "rainbow flag"),
    ("🏳️‍⚧️", "transgender flag"),
    ("🏴‍☠️", "pirate flag"),
    ("🇦🇨", "flag: ascension island"),
    ("🇦🇩", "flag: andorra"),
    ("🇦🇪", "flag: united arab emirates"),
    ("🇦🇫", "flag: afghanistan"),
    ("🇦🇬", "flag: antigua & barbuda"),
    ("🇦🇮", "flag: anguilla"),
    ("🇦🇱", "flag: albania"),
    ("🇦🇲", "flag: armenia"),
    ("🇦🇴", "flag: angola"),
    ("🇦🇶", "flag: antarctica"),
    ("🇦🇷", "flag: argentina"),
    ("🇦🇸", "flag: american samoa"),
    ("🇦🇹", "flag: austria"),
    ("🇦🇺", "flag: australia"),
    ("🇦🇼", "flag: aruba"),
    ("🇦🇽", "flag: åland islands"),
    ("🇦🇿", "flag: azerbaijan"),
    ("🇧🇦", "flag: bosnia & herzegovina"),
    ("🇧🇧", "flag: barbados"),
    ("🇧🇩", "flag: bangladesh"),
    ("🇧🇪", "flag: belgium"),
    ("🇧🇫", "flag: burkina faso"),
    ("🇧🇬", "flag: bulgaria"),
    ("🇧🇭", "flag: bahrain"),
    ("🇧🇮", "flag: burundi"),
    ("🇧🇯", "flag: benin"),
    ("🇧🇱", "flag: st. barthélemy"),
    ("🇧🇲", "flag: bermuda"),
    ("🇧🇳", "flag: brunei"),
    ("🇧🇴", "flag: bolivia"),
    ("🇧🇶", "flag: caribbean netherlands"),
    ("🇧🇷", "flag: brazil"),
    ("🇧🇸", "flag: bahamas"),
    ("🇧🇹", "flag: bhutan"),
    ("🇧🇻", "flag: bouvet island"),
    ("🇧🇼", "flag: botswana"),
    ("🇧🇾", "flag: belarus"),
    ("🇧🇿", "flag: belize"),
    ("🇨🇦", "flag: canada"),
    ("🇨🇨", "flag: cocos (keeling) islands"),
    ("🇨🇩", "flag: congo - kinshasa"),
    ("🇨🇫", "flag: central african republic"),
    ("🇨🇬", "flag: congo - brazzaville"),
    ("🇨🇭", "flag: switzerland"),
    ("🇨🇮", "flag: côte d’ivoire"),
    ("🇨🇰", "flag: cook islands"),
    ("🇨🇱", "flag: chile"),
    ("🇨🇲", "flag: cameroon"),
    ("🇨🇳", "flag: china"),
    ("🇨🇴", "flag: colombia"),
    ("🇨🇵", "flag: clipperton island"),
    ("🇨🇷", "flag: costa rica"),
    ("🇨🇺", "flag: cuba"),
    ("🇨🇻", "flag: cape verde"),
    ("🇨🇼", "flag: curaçao"),
    ("🇨🇽", "flag: christmas island"),
    ("🇨🇾", "flag: cyprus"),
    ("🇨🇿", "flag: czechia"),
    ("🇩🇪", "flag: germany"),
    ("🇩🇬", "flag: diego garcia"),
    ("🇩🇯", "flag: djibouti"),
    ("🇩🇰", "flag: denmark"),
    ("🇩🇲", "flag: dominica"),
    ("🇩🇴", "flag: dominican republic"),
    ("🇩🇿", "flag: algeria"),
    ("🇪🇦", "flag: ceuta & melilla"),
    ("🇪🇨", "flag: ecuador"),
    ("🇪🇪", "flag: estonia"),
    ("🇪🇬", "flag: egypt"),
    ("🇪🇭", "flag: western sahara"),
    ("🇪🇷", "flag: eritrea"),
    ("🇪🇸", "flag: spain"),
    ("🇪🇹", "flag: ethiopia"),
    ("🇪🇺", "flag: european union"),
    ("🇫🇮", "flag: finland"),
    ("🇫🇯", "flag: fiji"),
    ("🇫🇰", "flag: falkland islands"),
    ("🇫🇲", "flag: micronesia"),
    ("🇫🇴", "flag: faroe islands"),
    ("🇫🇷", "flag: france"),
    ("🇬🇦", "flag: gabon"),
    ("🇬🇧", "flag: united kingdom"),
    ("🇬🇩", "flag: grenada"),
    ("🇬🇪", "flag: georgia"),
    ("🇬🇫", "flag: french guiana"),
    ("🇬🇬", "flag: guernsey"),
    ("🇬🇭", "flag: ghana"),
    ("🇬🇮", "flag: gibraltar"),
    ("🇬🇱", "flag: greenland"),
    ("🇬🇲", "flag: gambia"),
    ("🇬🇳", "flag: guinea"),
    ("🇬🇵", "flag: guadeloupe"),
    ("🇬🇶", "flag: equatorial guinea"),
    ("🇬🇷", "flag: greece"),
    ("🇬🇸", "flag: south georgia & south sandwich islands"),
    ("🇬🇹", "flag: guatemala"),
    ("🇬🇺", "flag: guam"),
    ("🇬🇼", "flag: guinea-bissau"),
    ("🇬🇾", "flag: guyana"),
    ("🇭🇰", "flag: hong kong sar china"),
    ("🇭🇲", "flag: heard & mcdonald islands"),
    ("🇭🇳", "flag: honduras"),
    ("🇭🇷", "flag: croatia"),
    ("🇭🇹", "flag: haiti"),
    ("🇭🇺", "flag: hungary"),
    ("🇮🇨", "flag: canary islands"),
    ("🇮🇩", "flag: indonesia"),
    ("🇮🇪", "flag: ireland"),
    ("🇮🇱", "flag: israel"),
    ("🇮🇲", "flag: isle of man"),
    ("🇮🇳", "flag: india"),
    ("🇮🇴", "flag: british indian ocean territory"),
    ("🇮🇶", "flag: iraq"),
    ("🇮🇷", "flag: iran"),
    ("🇮🇸", "flag: iceland"),
    ("🇮🇹", "flag: italy"),
    ("🇯🇪", "flag: jersey"),
    ("🇯🇲", "flag: jamaica"),
    ("🇯🇴", "flag: jordan"),
    ("🇯🇵", "flag: japan"),
    ("🇰🇪", "flag: kenya"),
    ("🇰🇬", "flag: kyrgyzstan"),
    ("🇰🇭", "flag: cambodia"),
    ("🇰🇮", "flag: kiribati"),
    ("🇰🇲", "flag: comoros"),
    ("🇰🇳", "flag: st. kitts & nevis"),
    ("🇰🇵", "flag: north korea"),
    ("🇰🇷", "flag: south korea"),
    ("🇰🇼", "flag: kuwait"),
    ("🇰🇾", "flag: cayman islands"),
    ("🇰🇿", "flag: kazakhstan"),
    ("🇱🇦", "flag: laos"),
    ("🇱🇧", "flag: lebanon"),
    ("🇱🇨", "flag: st. lucia"),
    ("🇱🇮", "flag: liechtenstein"),
    ("🇱🇰", "flag: sri lanka"),
    ("🇱🇷", "flag: liberia"),
    ("🇱🇸", "flag: lesotho"),
    ("🇱🇹", "flag: lithuania"),
    ("🇱🇺", "flag: luxembourg"),
    ("🇱🇻", "flag: latvia"),
    ("🇱🇾", "flag: libya"),
    ("🇲🇦", "flag: morocco"),
    ("🇲🇨", "flag: monaco"),
    ("🇲🇩", "flag: moldova"),
    ("🇲🇪", "flag: montenegro"),
    ("🇲🇫", "flag: st. martin"),
    ("🇲🇬", "flag: madagascar"),
    ("🇲🇭", "flag: marshall islands"),
    ("🇲🇰", "flag: north macedonia"),
    ("🇲🇱", "flag: mali"),
    ("🇲🇲", "flag: myanmar (burma)"),
    ("🇲🇳", "flag: mongolia"),
    ("🇲🇴", "flag: macao sar china"),
    ("🇲🇵", "flag: northern mariana islands"),
    ("🇲🇶", "flag: martinique"),
    ("🇲🇷", "flag: mauritania"),
    ("🇲🇸", "flag: montserrat"),
    ("🇲🇹", "flag: malta"),
    ("🇲🇺", "flag: mauritius"),
    ("🇲🇻", "flag: maldives"),
    ("🇲🇼", "flag: malawi"),
    ("🇲🇽", "flag: mexico"),
    ("🇲🇾", "flag: malaysia"),
    ("🇲🇿", "flag: mozambique"),
    ("🇳🇦", "flag: namibia"),
    ("🇳🇨", "flag: new caledonia"),
    ("🇳🇪", "flag: niger"),
    ("🇳🇫", "flag: norfolk island"),
    ("🇳🇬", "flag: nigeria"),
    ("🇳🇮", "flag: nicaragua"),
    ("🇳🇱", "flag: netherlands"),
    ("🇳🇴", "flag: norway"),
    ("🇳🇵", "flag: nepal"),
    ("🇳🇷", "flag: nauru"),
    ("🇳🇺", "flag: niue"),
    ("🇳🇿", "flag: new zealand"),
    ("🇴🇲", "flag: oman"),
    ("🇵🇦", "flag: panama"),
    ("🇵🇪", "flag: peru"),
    ("🇵🇫", "flag: french polynesia"),
    ("🇵🇬", "flag: papua new guinea"),
    ("🇵🇭", "flag: philippines"),
    ("🇵🇰", "flag: pakistan"),
    ("🇵🇱", "flag: poland"),
    ("🇵🇲", "flag: st. pierre & miquelon"),
    ("🇵🇳", "flag: pitcairn islands"),
    ("🇵🇷", "flag: puerto rico"),
    ("🇵🇸", "flag: palestinian territories"),
    ("🇵🇹", "flag: portugal"),
    ("🇵🇼", "flag: palau"),
    ("🇵🇾", "flag: paraguay"),
    ("🇶🇦", "flag: qatar"),
    ("🇷🇪", "flag: réunion"),
    ("🇷🇴", "flag: romania"),
    ("🇷🇸", "flag: serbia"),
    ("🇷🇺", "flag: russia"),
    ("🇷🇼", "flag: rwanda"),
    ("🇸🇦", "flag: saudi arabia"),
    ("🇸🇧", "flag: solomon islands"),
    ("🇸🇨", "flag: seychelles"),
    ("🇸🇩", "flag: sudan"),
    ("🇸🇪", "flag: sweden"),
    ("🇸🇬", "flag: singapore"),
    ("🇸🇭", "flag: st. helena"),
    ("🇸🇮", "flag: slovenia"),
    ("🇸🇯", "flag: svalbard & jan mayen"),
    ("🇸🇰", "flag: slovakia"),
    ("🇸🇱", "flag: sierra leone"),
    ("🇸🇲", "flag: san marino"),
    ("🇸🇳", "flag: senegal"),
    ("🇸🇴", "flag: somalia"),
    ("🇸🇷", "flag: suriname"),
    ("🇸🇸", "flag: south sudan"),
    ("🇸🇹", "flag: são tomé & príncipe"),
    ("🇸🇻", "flag: el salvador"),
    ("🇸🇽", "flag: sint maarten"),
    ("🇸🇾", "flag: syria"),
    ("🇸🇿", "flag: eswatini"),
    ("🇹🇦", "flag: tristan da cunha"),
    ("🇹🇨", "flag: turks & caicos islands"),
    ("🇹🇩", "flag: chad"),
    ("🇹🇫", "flag: french southern territories"),
    ("🇹🇬", "flag: togo"),
    ("🇹🇭", "flag: thailand"),
    ("🇹🇯", "flag: tajikistan"),
    ("🇹🇰", "flag: tokelau"),
    ("🇹🇱", "flag: timor-leste"),
    ("🇹🇲", "flag: turkmenistan"),
    ("🇹🇳", "flag: tunisia"),
    ("🇹🇴", "flag: tonga"),
    ("🇹🇷", "flag: turkey"),
    ("🇹🇹", "flag: trinidad & tobago"),
    ("🇹🇻", "flag: tuvalu"),
    ("🇹🇼", "flag: taiwan"),
    ("🇹🇿", "flag: tanzania"),
    ("🇺🇦", "flag: ukraine"),
    ("🇺🇬", "flag: uganda"),
    ("🇺🇲", "flag: u.s. outlying islands"),
    ("🇺🇳", "flag: united nations"),
    ("🇺🇸", "flag: united states"),
    ("🇺🇾", "flag: uruguay"),
    ("🇺🇿", "flag: uzbekistan"),
    ("🇻🇦", "flag: vatican city"),
    ("🇻🇨", "flag: st. vincent & grenadines"),
    ("🇻🇪", "flag: venezuela"),
    ("🇻🇬", "flag: british virgin islands"),
    ("🇻🇮", "flag: u.s. virgin islands"),
    ("🇻🇳", "flag: vietnam"),
    ("🇻🇺", "flag: vanuatu"),
    ("🇼🇫", "flag: wallis & futuna"),
    ("🇼🇸", "flag: samoa"),
    ("🇽🇰", "flag: kosovo"),
    ("🇾🇪", "flag: yemen"),
    ("🇾🇹", "flag: mayotte"),
    ("🇿🇦", "flag: south africa"),
    ("🇿🇲", "flag: zambia"),
    ("🇿🇼", "flag: zimbabwe"),
    ("🏴󠁧󠁢󠁥󠁮󠁧󠁿", "flag: england"),
    ("🏴󠁧󠁢󠁳󠁣󠁴󠁿", "flag: scotland"),
    ("🏴󠁧󠁢󠁷󠁬󠁳󠁿", "flag: wales"),
];
}
