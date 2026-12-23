use super::*;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, size};

struct RecordingActions {
    settings: Entity<SettingsWindow>,
}

impl Render for RecordingActions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().children(
            self.settings
                .update(cx, |settings, cx| settings.render_recordings(cx)),
        )
    }
}

pub(crate) fn settings_fixture(
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> SettingsWindow {
    let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
    let scroll = ScrollHandle::new();
    SettingsWindow {
        theme: Theme::light(),
        page: Page::Recordings,
        settings: GeneralSettings::default(),
        menu: None,
        page_scroll: scroll.clone(),
        instant_quality_anchor: ScrollAnchor::for_handle(scroll.clone()),
        studio_quality_anchor: ScrollAnchor::for_handle(scroll.clone()),
        screenshot_shortcuts_anchor: ScrollAnchor::for_handle(scroll.clone()),
        screenshot_shortcuts_scroll_request: false,
        recording_anchor: ScrollAnchor::for_handle(scroll.clone()),
        recording_scroll_request: false,
        screenshots_anchor: ScrollAnchor::for_handle(scroll),
        screenshots_scroll_request: false,
        quality_scroll_request: None,
        has_cap_pro: false,
        open_at_login: false,
        plan_refresh_pending: false,
        plan_refresh_failed: false,
        tool_key_listening: None,
        instant_quality_notice: None,
        studio_quality_save_failed: false,
        studio_resolution: None,
        #[cfg(target_os = "linux")]
        studio_resolution_task: None,
        pages: crate::settings_pages::PagesState::new(window, cx),
        output: super::screenshot_output_page::OutputPageState::new(window, cx),
        project_name: String::new(),
        server_url: String::new(),
        project_name_input: input.clone(),
        server_url_input: input.clone(),
        _field_events: std::array::from_fn(|_| gpui::Subscription::new(|| {})),
        recordings: Recordings::new(input.clone(), cx.focus_handle(), cx.focus_handle()),
        screenshots: Screenshots::new(input),
        capture_output: Default::default(),
        placeholders: ui::CollapsibleState::new(false),
        placeholders_task: None,
        warnings_reset: None,
        slider_track: Rc::new(Cell::new(None)),
        slider_dragging: false,
        bitrate_slider_track: Rc::new(Cell::new(None)),
        bitrate_slider_dragging: false,
        screenshot_card: Default::default(),
        windows: Vec::new(),
        focus: cx.focus_handle(),
        _sign_in_subscriptions: std::array::from_fn(|_| gpui::Subscription::new(|| {})),
        user_profile: None,
        profile_image: None,
        keyboard_nav: false,
        _keyboard_nav: gpui::Subscription::new(|| {}),
    }
}

fn row(root: &str) -> RecordingRow {
    RecordingRow {
        item: RecordingItem {
            path: PathBuf::from(root).join("same-name.cap"),
            pretty_name: "Same name".into(),
            mode: RecordingMode::Studio,
            status: library::RecordingStatus::Complete,
            upload: None,
            clip_count: 1,
            sharing: Some(format!("https://cap.test/{root}")),
            sort_time_millis: 0.,
            thumbnail: None,
            thumbnail_version: None,
            audio_only: false,
        },
        thumbnail: None,
        thumbnail_stale: false,
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

fn share_link(
    settings: &Entity<SettingsWindow>,
    item: usize,
    cx: &mut VisualTestContext,
) -> gpui::Point<Pixels> {
    let row = settings
        .read_with(cx, |settings, _| {
            settings.recordings.list.bounds_for_item(item)
        })
        .unwrap();
    point(row.right() - px(CONTENT_PADDING_X + 163.), row.center().y)
}

fn open_two_recordings(cx: &mut TestAppContext) -> (Entity<SettingsWindow>, VisualTestContext) {
    let window = cx.open_window(
        size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT)),
        |window, cx| RecordingActions {
            settings: cx.new(|cx| {
                let mut settings = settings_fixture(window, cx);
                settings.recordings.items = Some(vec![row("first"), row("second")]);
                settings
            }),
        },
    );
    let settings = window
        .read_with(cx, |view, _| view.settings.clone())
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    draw(&mut visual);
    (settings, visual)
}

#[gpui::test]
fn held_recording_action_does_not_move_to_a_different_recording(cx: &mut TestAppContext) {
    let (settings, mut visual) = open_two_recordings(cx);
    let link = share_link(&settings, 1, &mut visual);
    visual.simulate_mouse_move(link, None, Modifiers::none());
    visual.simulate_mouse_down(link, MouseButton::Left, Modifiers::none());
    settings.update(&mut visual, |settings, _| {
        settings.recordings.items.as_mut().unwrap().remove(0);
    });
    draw(&mut visual);
    visual.simulate_mouse_up(link, MouseButton::Left, Modifiers::none());
    assert_eq!(visual.opened_url(), None);
    visual.simulate_click(link, Modifiers::none());
    assert_eq!(
        visual.opened_url().as_deref(),
        Some("https://cap.test/second")
    );
}

#[gpui::test]
fn held_recording_action_survives_an_unchanged_refresh(cx: &mut TestAppContext) {
    let (settings, mut visual) = open_two_recordings(cx);
    let link = share_link(&settings, 1, &mut visual);
    visual.simulate_mouse_move(link, None, Modifiers::none());
    visual.simulate_mouse_down(link, MouseButton::Left, Modifiers::none());
    settings.update(&mut visual, |settings, _| {
        settings.recordings.items = Some(vec![row("first"), row("second")]);
    });
    draw(&mut visual);
    visual.simulate_mouse_up(link, MouseButton::Left, Modifiers::none());
    assert_eq!(
        visual.opened_url().as_deref(),
        Some("https://cap.test/first")
    );
}

#[gpui::test]
fn held_recording_action_follows_the_same_recording_after_reordering(cx: &mut TestAppContext) {
    let (settings, mut visual) = open_two_recordings(cx);
    let old_link = share_link(&settings, 2, &mut visual);
    let new_link = share_link(&settings, 1, &mut visual);
    visual.simulate_mouse_move(old_link, None, Modifiers::none());
    visual.simulate_mouse_down(old_link, MouseButton::Left, Modifiers::none());
    settings.update(&mut visual, |settings, _| {
        settings.recordings.items.as_mut().unwrap().remove(0);
    });
    draw(&mut visual);
    visual.simulate_mouse_move(new_link, Some(MouseButton::Left), Modifiers::none());
    visual.simulate_mouse_up(new_link, MouseButton::Left, Modifiers::none());
    assert_eq!(
        visual.opened_url().as_deref(),
        Some("https://cap.test/second")
    );
}

#[gpui::test]
fn recording_settings_link_opens_general_at_recording_section(cx: &mut TestAppContext) {
    cx.update(SignIn::init);
    let window = cx.open_window(
        size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT)),
        |window, cx| {
            SettingsWindow::new_with_theme(Page::Recordings, Theme::light(), window, cx)
        },
    );
    let settings = window.entity(cx).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    draw(&mut visual);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.show_recording_settings(window, cx);
    });
    draw(&mut visual);
    let ran = visual.update(|window, cx| window.simulate_next_frame(cx));
    assert!(ran > 0);
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.recording_scroll_request);
        let viewport = settings.page_scroll.bounds();
        let offset = settings.page_scroll.offset();
        assert!(offset.y < px(0.));
        let recording = settings
            .page_scroll
            .bounds_for_item(3)
            .expect("recording section bounds");
        let top_in_view = recording.top() + offset.y;
        assert!(top_in_view >= viewport.top() - px(1.) && top_in_view < viewport.bottom());
    });
}
