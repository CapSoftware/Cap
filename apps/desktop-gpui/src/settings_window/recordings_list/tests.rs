use gpui::{ListOffset, Modifiers, TestAppContext, WindowHandle, point, px};

use super::super::{
    AppTheme, CONTENT_PADDING_X, Page, RecordingsTab, SETTINGS_HEIGHT, SETTINGS_WIDTH,
    SettingsWindow, SignIn, render_bench::rows,
};

fn open(cx: &mut TestAppContext, count: usize) -> WindowHandle<SettingsWindow> {
    cx.update(|cx| {
        SignIn::init(cx);
        crate::ui::bind_text_input_keys(cx);
        crate::theme::init(AppTheme::Light, cx);
    });
    let handle = cx.open_window(
        gpui::size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT)),
        |window, cx| SettingsWindow::new(Page::Recordings, window, cx),
    );
    handle
        .update(cx, |view, _, cx| {
            view.recordings.items = Some(rows(count));
            cx.notify();
        })
        .unwrap();
    handle
}

fn draw(handle: WindowHandle<SettingsWindow>, cx: &mut TestAppContext) {
    cx.update(|cx| {
        handle.update(cx, |_, window, _| window.refresh()).unwrap();
        crate::draw_bench::timed_draw(handle.into(), cx).unwrap();
    });
}

#[gpui::test]
fn filtered_rows_keep_their_actions_after_scrolling(cx: &mut TestAppContext) {
    let handle = open(cx, 1000);
    handle
        .update(cx, |view, _, cx| {
            view.recordings.tab = RecordingsTab::Studio;
            view.recordings.search = "Recording".into();
            cx.notify();
        })
        .unwrap();
    draw(handle, cx);
    let list = handle
        .update(cx, |view, _, _| view.recordings.list.clone())
        .unwrap();
    assert_eq!(list.item_count(), 667);
    assert!(list.bounds_for_item(100).is_none());
    list.scroll_to(ListOffset {
        item_ix: 101,
        offset_in_item: px(0.),
    });
    draw(handle, cx);
    let row = list.bounds_for_item(101).unwrap();
    let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_click(
        point(row.right() - px(CONTENT_PADDING_X + 163.), row.center().y),
        Modifiers::default(),
    );
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://cap.so/s/recording-151")
    );

    handle
        .update(cx, |view, _, cx| {
            view.recordings.search = "not present".into();
            cx.notify();
        })
        .unwrap();
    draw(handle, cx);
    assert_eq!(list.item_count(), 2);
    assert!(list.bounds_for_item(1).is_some());
    assert!(list.bounds_for_item(2).is_none());
}

#[gpui::test]
fn load_more_keeps_the_footer_and_last_row_in_order(cx: &mut TestAppContext) {
    let handle = open(cx, 53);
    draw(handle, cx);
    let list = handle
        .update(cx, |view, _, _| view.recordings.list.clone())
        .unwrap();
    for (before, after) in [(22, 42), (42, 54)] {
        assert_eq!(list.item_count(), before);
        list.scroll_to_end();
        draw(handle, cx);
        let footer = list.bounds_for_item(before - 1).unwrap();
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.simulate_click(
            footer.center() - point(px(0.), px(14.)),
            Modifiers::default(),
        );
        draw(handle, cx);
        assert_eq!(list.item_count(), after);
    }
    handle
        .update(cx, |view, _, cx| {
            view.recordings.items = Some(Vec::new());
            cx.notify();
        })
        .unwrap();
    draw(handle, cx);
    assert_eq!(list.item_count(), 1);
    assert!(list.bounds_for_item(0).is_some());
}

#[gpui::test]
fn search_keeps_accepting_keys_when_the_header_is_offscreen(cx: &mut TestAppContext) {
    let handle = open(cx, 500);
    handle
        .update(cx, |view, window, cx| {
            view.recordings.search = "Recording".into();
            view.recordings.search_input.update(cx, |input, cx| {
                input.set_text("Recording", cx);
            });
            window.focus(&view.recordings.search_input.read(cx).focus_handle(), cx);
            cx.notify();
        })
        .unwrap();
    draw(handle, cx);
    let list = handle
        .update(cx, |view, _, _| view.recordings.list.clone())
        .unwrap();
    list.scroll_to(ListOffset {
        item_ix: 150,
        offset_in_item: px(0.),
    });
    draw(handle, cx);
    assert!(list.bounds_for_item(150).is_some());
    cx.simulate_keystrokes(handle.into(), "backspace");
    handle
        .update(cx, |view, _, _| {
            assert_eq!(view.recordings.search, "Recordin");
        })
        .unwrap();
}

#[gpui::test]
fn header_buttons_keep_their_focus_when_scrolled_offscreen(cx: &mut TestAppContext) {
    let handle = open(cx, 500);
    handle
        .update(cx, |view, _, cx| {
            view.recordings.search = "Recording".into();
            cx.notify();
        })
        .unwrap();
    draw(handle, cx);
    let (list, focused) = handle
        .update(cx, |view, window, cx| {
            window.focus(&view.recordings.header_focus, cx);
            window.focus_next(cx);
            assert!(view.recordings.header_focus.contains_focused(window, cx));
            assert!(!view.recordings.search_input.read(cx).is_focused(window));
            (view.recordings.list.clone(), window.focused(cx).unwrap())
        })
        .unwrap();
    list.scroll_to(ListOffset {
        item_ix: 150,
        offset_in_item: px(0.),
    });
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            assert!(focused.is_focused(window));
            window.focus_next(cx);
            assert!(!focused.is_focused(window));
            assert!(view.recordings.header_focus.contains_focused(window, cx));
        })
        .unwrap();
}

#[gpui::test]
fn tab_from_offscreen_search_reaches_load_more(cx: &mut TestAppContext) {
    let handle = open(cx, 53);
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            window.focus(&view.recordings.search_input.read(cx).focus_handle(), cx);
            view.recordings.list.scroll_to_end();
        })
        .unwrap();
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            assert!(view.recordings.list.logical_scroll_top().item_ix > 0);
            assert!(view.recordings.search_input.read(cx).is_focused(window));
            window.focus_next(cx);
            assert!(view.recordings.footer_focus.contains_focused(window, cx));
        })
        .unwrap();
    draw(handle, cx);
    cx.simulate_keystrokes(handle.into(), "shift-tab");
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            assert_eq!(view.recordings.list.logical_scroll_top().item_ix, 0);
            assert!(view.recordings.search_input.read(cx).is_focused(window));
        })
        .unwrap();
    cx.simulate_keystrokes(handle.into(), "tab");
    draw(handle, cx);
    handle
        .update(cx, |view, window, _| {
            assert!(view.recordings.footer_focus.is_focused(window));
            let list = &view.recordings.list;
            let footer = list.bounds_for_item(list.item_count() - 1).unwrap();
            assert!(footer.top() >= list.viewport_bounds().top());
            assert!(footer.bottom() <= list.viewport_bounds().bottom() + px(1.));
        })
        .unwrap();
}

#[gpui::test]
fn reverse_tab_keeps_visible_search_in_place(cx: &mut TestAppContext) {
    let handle = open(cx, 53);
    draw(handle, cx);
    let list = handle
        .update(cx, |view, window, cx| {
            window.focus(&view.recordings.search_input.read(cx).focus_handle(), cx);
            view.recordings.list.clone()
        })
        .unwrap();
    cx.simulate_keystrokes(handle.into(), "tab");
    draw(handle, cx);
    list.scroll_to(ListOffset {
        item_ix: 0,
        offset_in_item: px(12.),
    });
    draw(handle, cx);
    handle
        .update(cx, |view, window, _| {
            assert!(view.recordings.footer_focus.is_focused(window));
            assert!(
                view.recordings.search_bounds.get().unwrap().top() > list.viewport_bounds().top()
            );
        })
        .unwrap();
    cx.simulate_keystrokes(handle.into(), "shift-tab");
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            assert!(view.recordings.search_input.read(cx).is_focused(window));
            assert_eq!(list.logical_scroll_top().offset_in_item, px(12.));
        })
        .unwrap();
}

fn next_frame(handle: WindowHandle<SettingsWindow>, cx: &mut TestAppContext) {
    let ran = gpui::VisualTestContext::from_window(handle.into(), cx)
        .update(|window, cx| window.simulate_next_frame(cx));
    assert!(ran > 0);
    draw(handle, cx);
}

#[gpui::test]
fn first_tab_moves_focus_when_the_keyboard_stops_have_rendered(cx: &mut TestAppContext) {
    let handle = open(cx, 53);
    draw(handle, cx);
    handle.update(cx, |_, window, _| window.blur()).unwrap();
    cx.simulate_keystrokes(handle.into(), "tab");
    next_frame(handle, cx);
    handle
        .update(cx, |_, window, cx| assert!(window.focused(cx).is_none()))
        .unwrap();
    next_frame(handle, cx);
    handle
        .update(cx, |_, window, cx| assert!(window.focused(cx).is_some()))
        .unwrap();
}

#[gpui::test]
fn reverse_tab_supersedes_the_pending_first_tab_after_loading_more(cx: &mut TestAppContext) {
    let handle = open(cx, 53);
    draw(handle, cx);
    let list = handle
        .update(cx, |view, _, _| view.recordings.list.clone())
        .unwrap();
    list.scroll_to_end();
    draw(handle, cx);
    let footer = list.bounds_for_item(list.item_count() - 1).unwrap();
    gpui::VisualTestContext::from_window(handle.into(), cx).simulate_click(
        footer.center() - point(px(0.), px(14.)),
        Modifiers::default(),
    );
    draw(handle, cx);
    assert_eq!(list.item_count(), 42);
    handle
        .update(cx, |view, window, cx| {
            assert!(view.recordings.footer_focus.is_focused(window));
            assert!(!crate::ui::keyboard_nav::active(window, cx));
        })
        .unwrap();
    cx.simulate_keystrokes(handle.into(), "tab shift-tab");
    for _ in 0..2 {
        next_frame(handle, cx);
        handle
            .update(cx, |view, window, cx| {
                assert!(view.recordings.search_input.read(cx).is_focused(window));
            })
            .unwrap();
    }
}

#[gpui::test]
fn load_more_keeps_keyboard_activation_after_appending_a_page(cx: &mut TestAppContext) {
    let handle = open(cx, 53);
    draw(handle, cx);
    let list = handle
        .update(cx, |view, _, _| view.recordings.list.clone())
        .unwrap();
    list.scroll_to_end();
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            window.focus(&view.recordings.footer_focus, cx);
            assert!(view.recordings.footer_focus.is_focused(window));
        })
        .unwrap();
    draw(handle, cx);
    for expected in [42, 54] {
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        let keystroke = gpui::Keystroke::parse("space").unwrap();
        visual.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        visual.simulate_event(gpui::KeyUpEvent { keystroke });
        draw(handle, cx);
        assert_eq!(list.item_count(), expected);
    }
}

#[gpui::test]
fn tab_enters_a_scrolled_list_from_either_end(cx: &mut TestAppContext) {
    let handle = open(cx, 60);
    draw(handle, cx);
    let list = handle
        .update(cx, |view, window, cx| {
            window.focus(&view.recordings.account_focus, cx);
            view.recordings.list.clone()
        })
        .unwrap();
    let middle = ListOffset {
        item_ix: 10,
        offset_in_item: px(0.),
    };
    list.scroll_to(middle);
    draw(handle, cx);
    cx.simulate_keystrokes(handle.into(), "tab");
    draw(handle, cx);
    handle
        .update(cx, |view, window, _| {
            assert!(view.recordings.settings_focus.is_focused(window));
            assert_eq!(list.logical_scroll_top().item_ix, 0);
        })
        .unwrap();
    for _ in 0..2 {
        cx.simulate_keystrokes(handle.into(), "tab");
        draw(handle, cx);
    }
    handle
        .update(cx, |view, window, cx| {
            assert!(view.recordings.search_input.read(cx).is_focused(window));
            window.focus(&view.recordings.first_focus, cx);
        })
        .unwrap();
    list.scroll_to(middle);
    draw(handle, cx);
    cx.simulate_keystrokes(handle.into(), "shift-tab");
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            assert!(view.recordings.footer_focus.is_focused(window));
            view.recordings.search = "Recording".into();
            window.focus(&view.recordings.first_focus, cx);
            cx.notify();
        })
        .unwrap();
    list.scroll_to(middle);
    draw(handle, cx);
    cx.simulate_keystrokes(handle.into(), "shift-tab");
    draw(handle, cx);
    handle
        .update(cx, |view, window, cx| {
            assert!(view.recordings.search_input.read(cx).is_focused(window));
            assert_eq!(list.logical_scroll_top().item_ix, 0);
        })
        .unwrap();
}
