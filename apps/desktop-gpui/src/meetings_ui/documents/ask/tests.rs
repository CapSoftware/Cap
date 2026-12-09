use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use crate::{
    meetings_ui::documents::{self, style::Palette},
    theme::Theme,
};

fn ask_panel(cx: &mut TestAppContext) -> (Entity<super::AskPanel>, &mut VisualTestContext) {
    let palette = Palette::new(&Theme::light());
    cx.add_window_view(|window, cx| super::AskPanel::new(palette, window, cx))
}

const DRAFT: &str = "### Follow-up\n\nHi team, **thanks** for today.\n\n- Ana ships the designs. Ben checks legal.\n- Sam sends the copy.\n\nCheers,\nDev";

const DRAFT_PLAIN: &str = "Follow-up\n\nHi team, thanks for today.\n\n- Ana ships the designs. Ben checks legal.\n- Sam sends the copy.\n\nCheers,\nDev";

fn draft_links() -> super::AnswerLinks {
    let times = [(1, "0:12", "a"), (2, "1:24", "b"), (3, "2:05", "c")];
    std::rc::Rc::new(
        (0..super::answer_sentences(DRAFT).len())
            .map(|i| {
                times
                    .iter()
                    .find(|(at, _, _)| *at == i)
                    .map(|(_, label, id)| ((*label).into(), vec![id.to_string()]))
            })
            .collect(),
    )
}

fn draft_panel(cx: &mut TestAppContext) -> (Entity<super::AskPanel>, &mut VisualTestContext) {
    cx.update(documents::bind_keys);
    let (ask, cx) = ask_panel(cx);
    cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
    ask.update(cx, |a, cx| {
        a.answered("Draft the follow-up email", DRAFT, Some(draft_links()), cx);
    });
    cx.run_until_parked();
    (ask, cx)
}

fn clipboard_text(cx: &mut VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

fn press_at(pos: super::Pos, x: f32) -> super::Press {
    super::Press {
        pos,
        exact: true,
        at: gpui::point(gpui::px(x), gpui::px(10.)),
        clicks: 1,
        shift: false,
    }
}

#[test]
fn a_selected_answer_copies_its_words_without_the_times() {
    use super::{Pos, answer_doc};
    let links = draft_links();
    let doc = answer_doc(DRAFT, Some(&links));
    assert_eq!(doc.plain(), DRAFT_PLAIN, "times never reach the clipboard");
    assert_eq!(answer_doc(DRAFT, None).plain(), DRAFT_PLAIN);
    assert_eq!(doc.blocks[1].bold, vec![9..15], "**thanks** reads bold");
    assert!(
        doc.blocks[2].text.contains("designs.\u{2002}1:24 Ben"),
        "each linked sentence shows its time: {:?}",
        doc.blocks[2].text
    );

    let line = &doc.blocks[2].text;
    let from = Pos::new(2, line.find("designs").unwrap());
    let to = Pos::new(2, line.find("Ben").unwrap() + 3);
    assert_eq!(doc.text(from..to), "designs. Ben");
    assert_eq!(doc.text(to..from), "designs. Ben", "a backwards drag copies the same");

    let word = doc.word_at(Pos::new(1, 11));
    assert_eq!(doc.text(word), "thanks", "a double click takes the word");
    let stamp = doc.blocks[2].stamps[0].clone();
    assert_eq!(
        doc.word_at(Pos::new(2, stamp.start + 1)),
        Pos::new(2, stamp.start)..Pos::new(2, stamp.end),
        "a double click on a time takes the whole time"
    );
    assert_eq!(doc.text(doc.block_range(3)), "- Sam sends the copy.", "a triple click");

    let across = Pos::new(1, doc.blocks[1].text.find("today").unwrap())..Pos::new(3, 3);
    assert_eq!(
        doc.text(across),
        "today.\n\n- Ana ships the designs. Ben checks legal.\n- Sam",
        "list items and paragraphs keep their shape"
    );

    assert_eq!(doc.clamp(Pos::new(40, 0)), doc.end());
    assert_eq!(
        doc.clamp(Pos::new(2, stamp.start - 1)),
        Pos::new(2, stamp.start - '\u{2002}'.len_utf8()),
        "a position inside a character steps back to its start"
    );
}

#[gpui::test]
fn the_copy_button_copies_the_answer_and_says_copied_for_a_moment(cx: &mut TestAppContext) {
    let (ask, cx) = draft_panel(cx);
    let button = cx.debug_bounds("ask-copy-0").expect("Copy is drawn");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(clipboard_text(cx).as_deref(), Some(DRAFT_PLAIN));
    assert_eq!(ask.read_with(cx, |a, _| a.copied()), Some(0), "it says Copied");
    let later = std::time::Duration::from_millis(1700);
    cx.executor().advance_clock(later);
    cx.run_until_parked();
    assert_eq!(ask.read_with(cx, |a, _| a.copied()), None, "then Copy again");
}

#[gpui::test]
fn copy_keys_copy_the_selection_and_select_all_takes_the_answer(cx: &mut TestAppContext) {
    use super::{Pos, answer_doc};
    let (ask, cx) = draft_panel(cx);
    let focus = ask.read_with(cx, |a, _| a.answer_focus());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    let doc = answer_doc(DRAFT, Some(&draft_links()));
    let line = &doc.blocks[2].text;
    let from = Pos::new(2, line.find("designs").unwrap());
    let to = Pos::new(2, line.find("Ben").unwrap() + 3);
    ask.update(cx, |a, cx| {
        a.press(0, press_at(from, 10.), cx);
        a.drag_to(to, gpui::point(gpui::px(90.), gpui::px(10.)), cx);
        a.release(cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("secondary-c");
    assert_eq!(clipboard_text(cx).as_deref(), Some("designs. Ben"));

    cx.simulate_keystrokes("secondary-a");
    assert_eq!(ask.read_with(cx, |a, _| a.selected_text()).as_deref(), Some(DRAFT_PLAIN));
    cx.simulate_keystrokes("secondary-c");
    assert_eq!(clipboard_text(cx).as_deref(), Some(DRAFT_PLAIN));
}

#[gpui::test]
fn a_click_on_a_time_shows_its_lines_and_a_drag_across_it_selects(cx: &mut TestAppContext) {
    use super::{AskEvent, Pos, answer_doc};
    let (ask, cx) = draft_panel(cx);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&ask, move |_, event: &AskEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
    });
    let doc = answer_doc(DRAFT, Some(&draft_links()));
    let line = &doc.blocks[2];
    let on_time = Pos::new(2, line.stamps[0].start + 1);

    ask.update(cx, |a, cx| {
        a.press(0, press_at(on_time, 100.), cx);
        a.drag_to(on_time, gpui::point(gpui::px(101.), gpui::px(10.)), cx);
        a.release(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        events.borrow().as_slice(),
        &[AskEvent::Reveal(vec!["b".to_string()])],
        "a click on the time shows its lines"
    );
    assert_eq!(ask.read_with(cx, |a, _| a.selected_text()), None);

    events.borrow_mut().clear();
    ask.update(cx, |a, cx| {
        a.press(0, press_at(on_time, 100.), cx);
        a.drag_to(Pos::new(2, line.text.len()), gpui::point(gpui::px(180.), gpui::px(10.)), cx);
        a.release(cx);
    });
    cx.run_until_parked();
    assert!(events.borrow().is_empty(), "a drag never jumps to the lines");
    assert_eq!(ask.read_with(cx, |a, _| a.selected_text()).as_deref(), Some(" Ben checks legal."));
}

struct AskHost {
    ask: Entity<super::AskPanel>,
}

impl gpui::Render for AskHost {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, div};
        div()
            .size_full()
            .key_context(documents::KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &documents::Dismiss, _, cx| {
                this.ask.update(cx, |a, cx| a.close(cx));
            }))
            .child(self.ask.clone())
    }
}

#[gpui::test]
fn escape_still_closes_ask_from_a_focused_answer(cx: &mut TestAppContext) {
    cx.update(documents::bind_keys);
    let palette = Palette::new(&Theme::light());
    let (host, cx) = cx.add_window_view(|window, cx| AskHost {
        ask: cx.new(|cx| super::AskPanel::new(palette, window, cx)),
    });
    let ask = host.read_with(cx, |h, _| h.ask.clone());
    ask.update(cx, |a, cx| a.answered("Draft it", DRAFT, None, cx));
    cx.run_until_parked();
    let focus = ask.read_with(cx, |a, _| a.answer_focus());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    assert!(cx.update(|window, _| focus.is_focused(window)));
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!ask.read_with(cx, |a, _| a.is_open()), "Escape still dismisses Ask");
    assert_eq!(ask.read_with(cx, |a, _| a.selected_text()), None);
}
