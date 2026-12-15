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

const LONG_ANSWER: &str = "### Action items\n\nThe team agreed that **Ana** ships the onboarding designs by Thursday and Ben follows up with legal about the contract. Sam sends the copy after review.\n\n- Ana owns the rollout checklist and the launch note for the team, which is quite a long line that has to wrap at the panel width.\n  - Nested item with more words to wrap around the narrow column.\n- Ben confirms the legal wording before Friday afternoon.\n\n- https://example.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct AnswerHeightHost {
    ask: Entity<super::AskPanel>,
    palette: Palette,
    doc: super::AnswerDoc,
}

impl gpui::Render for AnswerHeightHost {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, div, px};
        let (reference, _) = super::render_doc(&self.doc, &self.palette, None);
        div()
            .flex()
            .size_full()
            .child(div().w(px(400.)).child(self.ask.clone()))
            .child(
                div()
                    .w(px(400.))
                    .pl(px(14.))
                    .pr(px(34.))
                    .text_size(px(13.5))
                    .line_height(px(20.))
                    .text_color(self.palette.text)
                    .child(
                        div()
                            .debug_selector(|| "ref-answer".into())
                            .child(reference),
                    ),
            )
    }
}

#[gpui::test]
fn rendered_answer_height_matches_the_reference_doc(cx: &mut TestAppContext) {
    let palette = Palette::new(&Theme::light());
    let links = draft_links();
    for (text, links) in [(DRAFT, Some(links)), (LONG_ANSWER, None)] {
        let doc = super::answer_doc(text, links.as_ref());
        let (host, cx) = cx.add_window_view(|window, cx| {
            let ask = cx.new(|cx| super::AskPanel::new(palette, window, cx));
            AnswerHeightHost { ask, palette, doc }
        });
        let ask = host.read_with(cx, |h, _| h.ask.clone());
        ask.update(cx, |a, cx| a.answered("Draft it", text, links, cx));
        cx.run_until_parked();
        let rendered = cx
            .debug_bounds("ask-answer-0")
            .expect("Ask answer is drawn");
        let reference = cx.debug_bounds("ref-answer").expect("reference is drawn");
        assert_eq!(
            rendered.size.height, reference.size.height,
            "custom answer layout matches StyledText wrapping for {text:?}"
        );
    }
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
    assert_eq!(
        doc.text(to..from),
        "designs. Ben",
        "a backwards drag copies the same"
    );

    let word = doc.word_at(Pos::new(1, 11));
    assert_eq!(doc.text(word), "thanks", "a double click takes the word");
    let stamp = doc.blocks[2].stamps[0].clone();
    assert_eq!(
        doc.word_at(Pos::new(2, stamp.start + 1)),
        Pos::new(2, stamp.start)..Pos::new(2, stamp.end),
        "a double click on a time takes the whole time"
    );
    assert_eq!(
        doc.text(doc.block_range(3)),
        "- Sam sends the copy.",
        "a triple click"
    );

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
    assert_eq!(
        ask.read_with(cx, |a, _| a.copied()),
        Some(0),
        "it says Copied"
    );
    let later = std::time::Duration::from_millis(1700);
    cx.executor().advance_clock(later);
    cx.run_until_parked();
    assert_eq!(
        ask.read_with(cx, |a, _| a.copied()),
        None,
        "then Copy again"
    );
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
    assert_eq!(
        ask.read_with(cx, |a, _| a.selected_text()).as_deref(),
        Some(DRAFT_PLAIN)
    );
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
        a.drag_to(
            Pos::new(2, line.text.len()),
            gpui::point(gpui::px(180.), gpui::px(10.)),
            cx,
        );
        a.release(cx);
    });
    cx.run_until_parked();
    assert!(
        events.borrow().is_empty(),
        "a drag never jumps to the lines"
    );
    assert_eq!(
        ask.read_with(cx, |a, _| a.selected_text()).as_deref(),
        Some(" Ben checks legal.")
    );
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
    assert!(
        !ask.read_with(cx, |a, _| a.is_open()),
        "Escape still dismisses Ask"
    );
    assert_eq!(ask.read_with(cx, |a, _| a.selected_text()), None);
}

#[test]
fn the_dots_wave_inside_their_range_and_hold_still_with_reduced_motion() {
    use super::thinking::{DOT_MAX, DOT_MIN, DOT_STILL, dot_alpha};
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for step in 0..600 {
        let t = step as f32 / 60.;
        for row in 0..3 {
            for col in 0..3 {
                let alpha = dot_alpha(row, col, t, false);
                assert!((DOT_MIN..=DOT_MAX).contains(&alpha), "{alpha} at {t}s");
                low = low.min(alpha);
                high = high.max(alpha);
                assert_eq!(dot_alpha(row, col, t, true), DOT_STILL);
            }
        }
    }
    assert!(high - low > 0.6, "the wave moves: {low}..{high}");
    assert_ne!(
        dot_alpha(0, 0, 0.3, false),
        dot_alpha(2, 2, 0.3, false),
        "the wave runs across the grid"
    );
}

#[test]
fn the_light_crosses_the_word_and_is_off_with_reduced_motion() {
    use super::thinking::shimmer;
    let count = "Thinking…".chars().count();
    let mut brightest = 0f32;
    for step in 0..360 {
        let t = step as f32 / 60.;
        let lit: Vec<f32> = (0..count).map(|i| shimmer(i, count, t, false)).collect();
        for value in &lit {
            assert!((0.0..=1.0).contains(value), "{value} at {t}s");
        }
        assert!(
            lit.iter().filter(|value| **value > 0.5).count() < count,
            "the light is a band, never the whole word at {t}s"
        );
        brightest = brightest.max(lit.iter().copied().fold(0., f32::max));
        for i in 0..count {
            assert_eq!(shimmer(i, count, t, true), 0.);
        }
    }
    assert!(brightest > 0.9, "the light reaches full ink: {brightest}");
    assert_eq!(shimmer(0, 0, 1., false), 0.);
}

#[test]
fn the_counter_starts_after_a_second() {
    use std::time::Duration;

    use super::thinking::elapsed_label;
    assert_eq!(elapsed_label(Duration::from_millis(900)), None);
    let label = |millis| elapsed_label(Duration::from_millis(millis));
    assert_eq!(label(1400).as_deref(), Some("1s"));
    assert_eq!(label(12_000).as_deref(), Some("12s"));
}

#[test]
fn an_answer_notes_how_long_it_thought_once() {
    use std::time::{Duration, Instant};

    use super::Exchange;
    let start = Instant::now();
    let mut exchange = Exchange {
        question: "What did we decide?".into(),
        started_at: Some(start),
        ..Default::default()
    };
    assert!(exchange.thinking());
    exchange.first_words(start + Duration::from_secs(1));
    assert_eq!(exchange.thought_for, None, "nothing has arrived yet");

    exchange.answer = "Ana".into();
    exchange.first_words(start + Duration::from_millis(2400));
    assert!(!exchange.thinking());
    assert_eq!(exchange.thought_for, Some(Duration::from_millis(2400)));
    assert_eq!(exchange.thought_secs(), Some(2));

    exchange.answer = "Ana ships the designs.".into();
    exchange.first_words(start + Duration::from_secs(5));
    exchange.done = true;
    exchange.first_words(start + Duration::from_secs(6));
    assert_eq!(
        exchange.thought_for,
        Some(Duration::from_millis(2400)),
        "later words never move it"
    );

    let mut quick = Exchange {
        started_at: Some(start),
        ..Default::default()
    };
    quick.answer = "Yes.".into();
    quick.first_words(start + Duration::from_millis(600));
    assert_eq!(quick.thought_secs(), None, "under a second says nothing");

    let failed = Exchange {
        thought_for: Some(Duration::from_secs(3)),
        error: Some(crate::meetings::NotesError::NotFound),
        answer: "Ana".into(),
        ..Default::default()
    };
    assert_eq!(failed.thought_secs(), None);
}

#[test]
fn frames_run_only_while_a_question_thinks() {
    use super::{Exchange, Lock, animates};
    let thinking = Exchange {
        started_at: Some(std::time::Instant::now()),
        ..Default::default()
    };
    let alone = std::slice::from_ref(&thinking);
    assert!(animates(alone, false));
    assert!(!animates(alone, true), "reduced motion");
    assert!(!animates(&[], false));
    let ended = [
        Exchange {
            answer: "Ana".into(),
            ..thinking.clone()
        },
        Exchange {
            done: true,
            ..thinking.clone()
        },
        Exchange {
            canceled: true,
            ..thinking.clone()
        },
        Exchange {
            error: Some(crate::meetings::NotesError::NotFound),
            ..thinking.clone()
        },
        Exchange {
            locked: Some(Lock::Upgrade),
            ..thinking.clone()
        },
    ];
    for exchange in &ended {
        let alone = std::slice::from_ref(exchange);
        assert!(!animates(alone, false), "{exchange:?}");
    }
    assert!(ended[1].completed());
    assert!(!ended[2].completed());
    assert!(
        !animates(&[thinking.clone(), ended[0].clone()], false),
        "only the latest exchange drives frames"
    );
}

#[test]
fn software_renderers_keep_thinking_still() {
    use super::stays_still;
    let specs = |software: bool, name: &str| gpui::GpuSpecs {
        is_software_emulated: software,
        device_name: name.into(),
        driver_name: String::new(),
        driver_info: String::new(),
    };
    assert!(!stays_still(false, None));
    assert!(stays_still(true, None));
    assert!(stays_still(
        false,
        Some(&specs(true, "llvmpipe (LLVM 20.1.2, 256 bits)"))
    ));
    assert!(stays_still(
        false,
        Some(&specs(false, "Microsoft Basic Render Driver"))
    ));
    assert!(!stays_still(false, Some(&specs(false, "Apple M3 Max"))));
}

#[gpui::test]
fn thinking_asks_for_frames_until_words_arrive_or_ask_closes(cx: &mut TestAppContext) {
    fn frames(cx: &mut VisualTestContext) -> usize {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx))
    }
    let (ask, cx) = ask_panel(cx);
    ask.update(cx, |a, cx| a.waiting("What did we decide?", cx));
    assert!(frames(cx) > 0, "it moves while it thinks");

    ask.update(cx, |a, cx| a.close(cx));
    frames(cx);
    assert_eq!(frames(cx), 0, "closing Ask stops it");

    cx.update(|_, cx| cx.set_reduce_motion(true));
    ask.update(cx, |a, cx| a.waiting("What did we decide?", cx));
    assert_eq!(frames(cx), 0, "reduced motion holds it still");

    ask.update(cx, |a, cx| a.progress("Ana ships the designs.", cx));
    assert_eq!(frames(cx), 0);
    let thought = ask.read_with(cx, |a, _| a.thread[0].thought_for);
    assert!(thought.is_some(), "the first words note the wait");
}

fn randomized_chunks(text: &str, state: &mut u64) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut chunks = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let take = (*state >> 33) as usize % 5 + 1;
        let end = (at + take).min(chars.len());
        chunks.push(chars[at..end].iter().collect());
        at = end;
    }
    chunks
}

fn check_incremental_matches(text: &str, state: &mut u64) {
    use super::{IncrementalDoc, answer_doc};
    let mut built = String::new();
    let mut incremental = IncrementalDoc::default();
    assert_eq!(incremental.doc(), &answer_doc("", None));
    for chunk in randomized_chunks(text, state) {
        built.push_str(&chunk);
        incremental.push(&chunk);
        assert_eq!(
            incremental.doc(),
            &answer_doc(&built, None),
            "streamed text {built:?} after chunk {chunk:?}"
        );
    }
}

#[test]
fn incremental_doc_matches_full_parse_across_markdown_and_delta_boundaries() {
    let corpus = [
        "### Follow-up\n\nHi team, **thanks** for today.\n\n- Ana ships the designs. Ben checks legal.\n- Sam sends the copy.\n\nCheers,\nDev",
        "## Action items\n\n- [ ] Ana: share the onboarding designs by Thursday\n- [ ] Ben: follow up with legal about the contract\n- You: write down the pricing decision",
        "Intro **bold** and *not bold* trailing.\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nAfter code. Still code?",
        "Line one\r\nLine two\r\n\r\n- bullet with **open bold\r\n- next. Sentence? Yes! Done.",
        "   indented\n  - nested bullet\n\t- tabbed text\n\n\nAfter blanks.",
        "",
        "\n\n\n",
        "**",
        "Hello.",
        "Hello. ",
        "Hello.\n",
        "Hello.\r",
        "Hello.\r\n",
        "One **two **three** four** five",
        "日本語の文。次の文！ Émoji 😀 works? Yes.",
    ];
    let mut state = 0x9e3779b97f4a7c15u64;
    for text in corpus {
        check_incremental_matches(text, &mut state);
    }
    let tokens = [
        "#", "##", " ", "  ", "\t", "- ", "* ", "- [ ] ", "\n", "\r\n", "\r", "\n\n", "Ana",
        "ships", "the", "designs", ".", "?", "!", "**", "**bold**", "legal", "café", "日本", "😀",
        "```", "rust", "fn", "()", "{", "}", ":", "0:12",
    ];
    for _ in 0..160 {
        let mut text = String::new();
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let count = (state >> 32) as usize % 40;
        for _ in 0..count {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let token = tokens[(state >> 33) as usize % tokens.len()];
            text.push_str(token);
        }
        check_incremental_matches(&text, &mut state);
    }
}

#[test]
fn cached_highlights_match_full_block_highlights_for_selection() {
    use super::{ShapedBlock, block_highlights, selected_highlights, selection_tint};
    let palette = Palette::new(&Theme::light());
    let links = draft_links();
    let doc = super::answer_doc(DRAFT, Some(&links));
    let mut state = 7u64;
    let tint = gpui::HighlightStyle {
        background_color: Some(selection_tint(&palette)),
        ..Default::default()
    };
    for block in &doc.blocks {
        let shaped = ShapedBlock::shape(block, &palette);
        assert_eq!(
            shaped.base,
            block_highlights(block, None, &palette),
            "base highlights are the selected-none highlights"
        );
        let len = block.text.len();
        for _ in 0..64 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let a = (state >> 33) as usize % (len + 1);
            let b = (state >> 13) as usize % (len + 1);
            let mut start = a.min(b);
            let mut end = a.max(b);
            while !block.text.is_char_boundary(start) {
                start -= 1;
            }
            while !block.text.is_char_boundary(end) {
                end -= 1;
            }
            let span = start..end;
            assert_eq!(
                selected_highlights(&shaped.base, span.clone(), tint),
                block_highlights(block, Some(span.clone()), &palette),
                "selection highlights for {:?}",
                span
            );
        }
    }
}

#[gpui::test]
fn progress_shapes_only_the_changed_line_and_completed_exchanges_shape_zero(
    cx: &mut TestAppContext,
) {
    use super::stats;
    let (ask, cx) = ask_panel(cx);
    cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
    ask.update(cx, |a, cx| {
        for k in 0..5 {
            a.answered(&format!("Earlier {k}"), DRAFT, None, cx);
        }
        a.waiting("What did we decide?", cx);
    });
    cx.run_until_parked();

    stats::reset();
    ask.update(cx, |a, cx| a.progress("Hello", cx));
    cx.run_until_parked();
    let first = stats::snapshot();
    assert_eq!(
        first.answer_doc_calls, 0,
        "completed exchanges never re-parse while the last streams"
    );
    assert_eq!(
        first.lines_parsed, 1,
        "only the streaming line parses on its first frame"
    );
    assert_eq!(
        first.lines_shaped, 1,
        "only the streaming line shapes on its first frame"
    );
    assert_eq!(
        first.blocks_shaped, 1,
        "only the streaming block lays out on its first frame"
    );
    assert_eq!(
        first.answers_reused, 5,
        "completed answers reuse their prepared blocks with no work"
    );

    stats::reset();
    ask.update(cx, |a, cx| a.progress(" world", cx));
    cx.run_until_parked();
    let appended = stats::snapshot();
    assert_eq!(
        appended.answer_doc_calls, 0,
        "no full reparse while streaming"
    );
    assert_eq!(
        appended.lines_parsed, 0,
        "appending inside a plain sentence extends its block without reparsing"
    );
    assert_eq!(
        appended.lines_shaped, 1,
        "only the changed last line reshapes"
    );
    assert_eq!(
        appended.blocks_shaped, 1,
        "only the changed last block lays out"
    );
    assert_eq!(
        appended.answers_reused, 5,
        "completed answers stay idle on every streaming frame"
    );
    assert_eq!(
        ask.read_with(cx, |a, _| a.thread.last().unwrap().answer.clone()),
        "Hello world"
    );

    stats::reset();
    ask.update(cx, |a, cx| a.progress("\n", cx));
    cx.run_until_parked();
    let ended = stats::snapshot();
    assert_eq!(ended.answer_doc_calls, 0);
    assert_eq!(
        ended.lines_parsed, 0,
        "finishing an unchanged line reuses its block"
    );
    assert_eq!(
        ended.lines_shaped, 0,
        "finishing an unchanged line reshapes nothing"
    );
    assert_eq!(
        ended.blocks_shaped, 0,
        "finishing an unchanged line lays out nothing"
    );

    stats::reset();
    ask.update(cx, |a, cx| a.progress("- next", cx));
    cx.run_until_parked();
    let next_line = stats::snapshot();
    assert_eq!(next_line.answer_doc_calls, 0);
    assert_eq!(next_line.lines_parsed, 1, "only the new open line parses");
    assert_eq!(next_line.lines_shaped, 1, "only the new open line shapes");
    assert_eq!(
        next_line.blocks_shaped, 1,
        "only the new open block lays out"
    );
}

#[gpui::test]
fn mouse_move_selection_and_copy_reuse_the_cached_doc(cx: &mut TestAppContext) {
    use super::{Pos, stats};
    let (ask, cx) = draft_panel(cx);
    let doc = super::answer_doc(DRAFT, Some(&draft_links()));
    let bounds = cx.debug_bounds("ask-answer-0").expect("answer is drawn");
    stats::reset();
    cx.simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    let moved = stats::snapshot();
    assert_eq!(moved.answer_doc_calls, 0, "hovering never re-parses");
    assert_eq!(moved.lines_parsed, 0);
    assert_eq!(moved.lines_shaped, 0);

    let line = &doc.blocks[2].text;
    let from = Pos::new(2, line.find("designs").unwrap());
    let to = Pos::new(2, line.find("Ben").unwrap() + 3);
    stats::reset();
    ask.update(cx, |a, cx| {
        a.press(0, press_at(from, 10.), cx);
        for _ in 0..8 {
            a.drag_to(to, gpui::point(gpui::px(90.), gpui::px(10.)), cx);
        }
        a.release(cx);
        a.copy_answer(0, cx);
    });
    cx.run_until_parked();
    let dragged = stats::snapshot();
    assert_eq!(
        dragged.answer_doc_calls, 0,
        "drag and copy reuse the cached doc"
    );
    assert_eq!(dragged.lines_parsed, 0);
    assert_eq!(dragged.lines_shaped, 0);
}

#[gpui::test]
fn queued_progress_deltas_coalesce_into_one_update(cx: &mut TestAppContext) {
    use super::stats;
    use std::time::Duration;
    let (ask, cx) = ask_panel(cx);
    ask.update(cx, |a, cx| {
        a.waiting("What did we decide?", cx);
        a.queue_progress("Hel", cx);
        a.queue_progress("lo, ", cx);
        a.queue_progress("team", cx);
    });
    assert_eq!(ask.read_with(cx, |a, _| a.thread[0].answer.clone()), "");
    cx.executor().advance_clock(Duration::from_millis(15));
    cx.run_until_parked();
    assert_eq!(ask.read_with(cx, |a, _| a.thread[0].answer.clone()), "");
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(
        ask.read_with(cx, |a, _| a.thread[0].answer.clone()),
        "Hello, team",
        "all deltas pending for the frame land together"
    );
    assert_eq!(
        ask.read_with(cx, |a, _| a.thread[0].answer_rev),
        1,
        "one revision for one flushed frame"
    );
    stats::reset();
    ask.update(cx, |a, cx| {
        a.queue_progress("\nSecond", cx);
    });
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.run_until_parked();
    assert_eq!(
        ask.read_with(cx, |a, _| a.thread[0].answer.clone()),
        "Hello, team\nSecond"
    );
    let snap = stats::snapshot();
    assert_eq!(snap.answer_doc_calls, 0);
    assert_eq!(snap.lines_parsed, 1);
    assert_eq!(snap.lines_shaped, 1);
}

fn bench_script() -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    let mut section = 1;
    while text.len() < 8192 {
        writeln!(text, "## Decision {section}\n").unwrap();
        writeln!(
            text,
            "The team agreed that **Ana** ships the onboarding designs by Thursday and Ben follows up with legal about the contract. Sam sends the copy after review.\n"
        )
        .unwrap();
        writeln!(
            text,
            "- Ana owns the rollout checklist and the launch note for the team.\n- Ben confirms the legal wording before Friday afternoon.\n- You write down the pricing decision for the next call.\n"
        )
        .unwrap();
        writeln!(
            text,
            "```rust\nfn section_{section}() -> usize {{ {section} }}\n```\n"
        )
        .unwrap();
        section += 1;
    }
    text
}

fn bench_chunks(text: &str, chars_per_chunk: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut count = 0;
    for (idx, ch) in text.char_indices() {
        count += 1;
        if count == chars_per_chunk {
            let end = idx + ch.len_utf8();
            chunks.push(text[start..end].to_string());
            start = end;
            count = 0;
        }
    }
    if start < text.len() {
        chunks.push(text[start..].to_string());
    }
    chunks
}

#[gpui::test]
#[ignore]
fn bench_ask_streaming_render(cx: &mut TestAppContext) {
    use super::stats;
    use std::{
        hint::black_box,
        time::{Duration, Instant},
    };
    let script = bench_script();
    let chunks = bench_chunks(&script, 4);
    println!(
        "bench_ask_streaming script_bytes={} chunks={}",
        script.len(),
        chunks.len()
    );
    for prior in [0usize, 5] {
        let (ask, cx) = ask_panel(cx);
        cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
        ask.update(cx, |a, cx| {
            for k in 0..prior {
                a.answered(&format!("Earlier question {k}"), &script, None, cx);
            }
            a.waiting("What did we decide?", cx);
        });
        cx.run_until_parked();
        stats::reset();
        let chunks_len = chunks.len() as u32;
        let mut total = Duration::ZERO;
        let mut max_frame = Duration::ZERO;
        for chunk in &chunks {
            let started = Instant::now();
            ask.update(cx, |a, cx| a.progress(chunk, cx));
            cx.run_until_parked();
            let elapsed = started.elapsed();
            total += elapsed;
            if elapsed > max_frame {
                max_frame = elapsed;
            }
        }
        let snap = stats::snapshot();
        let mode = if std::env::var_os("CAP_ASK_BENCH_LEGACY").is_some() {
            "legacy"
        } else {
            "answer_blocks"
        };
        println!(
            "bench_ask_streaming exchanges={} chunks={} total_ms={:.3} per_delta_us={:.2} max_frame_us={:.2} avg_frame_ms={:.3} answer_docs={} parsed={} shaped={} blocks={} reused={} mode={}",
            prior + 1,
            chunks.len(),
            total.as_secs_f64() * 1e3,
            total.as_secs_f64() * 1e6 / f64::from(chunks_len),
            max_frame.as_secs_f64() * 1e6,
            total.as_secs_f64() * 1e3 / f64::from(chunks_len),
            snap.answer_doc_calls,
            snap.lines_parsed,
            snap.lines_shaped,
            snap.blocks_shaped,
            snap.answers_reused,
            mode
        );
        black_box(&ask);
    }
}
