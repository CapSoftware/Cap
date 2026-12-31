use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext, point, size};

fn open(page: Page, cx: &mut TestAppContext) -> (Entity<SettingsWindow>, VisualTestContext) {
    cx.update(SignIn::init);
    let window = cx.open_window(
        size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT)),
        |window, cx| SettingsWindow::new_with_theme(page, Theme::light(), window, cx),
    );
    let settings = window.entity(cx).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    draw(&mut visual);
    (settings, visual)
}

fn draw(visual: &mut VisualTestContext) {
    visual.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

fn settle_scroll(visual: &mut VisualTestContext) {
    draw(visual);
    let ran = visual.update(|window, cx| window.simulate_next_frame(cx));
    assert!(ran > 0);
    draw(visual);
}

fn assert_section_in_view(settings: &SettingsWindow, index: usize) {
    let viewport = settings.page_scroll.bounds();
    let offset = settings.page_scroll.offset();
    let section = settings
        .page_scroll
        .bounds_for_item(index)
        .expect("section bounds");
    let top_in_view = section.top() + offset.y;
    assert!(
        top_in_view >= viewport.top() - px(1.) && top_in_view < viewport.bottom(),
        "section {index} top {top_in_view:?} outside viewport {viewport:?} (offset {offset:?})"
    );
}

fn assert_debug_in_view(
    settings: &Entity<SettingsWindow>,
    visual: &mut VisualTestContext,
    selector: &'static str,
) {
    let viewport = settings.read_with(visual, |settings, _| settings.page_scroll.bounds());
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} bounds"));
    assert!(
        bounds.top() >= viewport.top() - px(1.) && bounds.top() < viewport.bottom(),
        "{selector} top {:?} outside viewport {viewport:?}",
        bounds.top()
    );
}

#[gpui::test]
fn screenshots_tab_settings_button_opens_general_at_screenshots_group(cx: &mut TestAppContext) {
    assert_eq!(Page::ALL.len(), 15);
    assert_eq!(Page::from_slug("screenshot-settings"), None);

    let (settings, mut visual) = open(Page::Screenshots, cx);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::Screenshots);
        assert!(settings.page_scroll.bounds_for_item(0).is_some());
        assert!(settings.page_scroll.bounds_for_item(1).is_none());
    });
    assert!(visual.debug_bounds("settings-screenshots-section").is_none());
    assert!(visual.debug_bounds("settings-after-capture").is_none());

    let button = visual
        .debug_bounds("screenshots-settings")
        .expect("Screenshot settings button rendered");
    visual.simulate_click(button.center(), Modifiers::none());
    settle_scroll(&mut visual);

    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.screenshots_scroll_request);
        assert!(settings.screenshots.scan.is_none());
        assert!(settings.page_scroll.offset().y < px(0.));
    });
    assert_debug_in_view(&settings, &mut visual, "settings-screenshots-section");
}

#[gpui::test]
fn general_renders_all_ten_screenshot_settings_sections_in_exact_order(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::General, cx);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(settings.page_scroll.bounds_for_item(3).is_some());
        let last = 11 + usize::from(super::SHOWS_EXCLUDED_WINDOWS);
        assert!(settings.page_scroll.bounds_for_item(last).is_some());
        assert!(settings.page_scroll.bounds_for_item(last + 1).is_none());
    });

    let group = visual
        .debug_bounds("settings-screenshots-section")
        .expect("screenshots group bounds");
    let mut expected = vec![
        "settings-after-capture",
        "settings-screenshots-files",
        "settings-screenshots-capture",
        "settings-screenshots-all-in-one",
        "settings-screenshots-capture-output",
    ];
    if crate::text_capture::SUPPORTED {
        expected.push("settings-screenshots-text-recognition");
    }
    if crate::pinned_screenshots::available() {
        expected.push("settings-screenshots-pinned");
    }
    expected.extend([
        "settings-screenshots-history",
        "settings-screenshots-card",
        "settings-screenshots-sounds",
    ]);

    let mut previous_top = group.top();
    for selector in expected {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} bounds"));
        assert!(
            bounds.top() > previous_top,
            "{selector} top {:?} should be below {:?}",
            bounds.top(),
            previous_top
        );
        previous_top = bounds.top();
    }

    let output = visual
        .debug_bounds("settings-screenshots-capture-output")
        .expect("capture output bounds");
    let wallpaper = visual
        .debug_bounds("capture-wallpaper-section")
        .expect("wallpaper bounds");
    assert!(wallpaper.top() > output.top());
}

#[gpui::test]
fn main_window_after_capture_hook_targets_general_after_capture(cx: &mut TestAppContext) {
    let expected: fn(&mut gpui::App) = crate::app_windows::open_after_capture_settings;
    assert!(std::ptr::fn_addr_eq(
        crate::screenshot_wiring::AFTER_CAPTURE_SETTINGS_OPEN,
        expected,
    ));

    let (settings, mut visual) = open(Page::Screenshots, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_after_capture(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.screenshot_card.scroll_requested());
        assert!(settings.screenshots.scan.is_none());
        assert!(settings.page_scroll.offset().y < px(0.));
    });
    assert_debug_in_view(&settings, &mut visual, "settings-after-capture");
}

#[gpui::test]
fn shortcuts_after_capture_link_opens_general_and_scrolls_to_after_capture(
    cx: &mut TestAppContext,
) {
    let (settings, mut visual) = open(Page::Shortcuts, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_after_capture(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.screenshot_card.scroll_requested());
        assert!(settings.page_scroll.offset().y < px(0.));
    });
    assert_debug_in_view(&settings, &mut visual, "settings-after-capture");

    settings.update(&mut visual, |settings, _| {
        settings.page_scroll.set_offset(point(px(0.), px(0.)));
    });
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page_scroll.offset().y, px(0.));
    });
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_after_capture(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.screenshot_card.scroll_requested());
        assert!(settings.page_scroll.offset().y < px(0.));
    });
    assert_debug_in_view(&settings, &mut visual, "settings-after-capture");
}

#[gpui::test]
fn wallpaper_link_opens_general_and_scrolls_to_wallpaper_anchor(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::Screenshots, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_wallpaper_settings(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.capture_output.wallpaper_scroll_requested());
        assert!(settings.page_scroll.offset().y < px(0.));
    });
    assert_debug_in_view(&settings, &mut visual, "capture-wallpaper-section");

    settings.update(&mut visual, |settings, _| {
        settings.page_scroll.set_offset(point(px(0.), px(0.)));
    });
    draw(&mut visual);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_wallpaper_settings(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(!settings.capture_output.wallpaper_scroll_requested());
        assert!(settings.page_scroll.offset().y < px(0.));
    });
    assert_debug_in_view(&settings, &mut visual, "capture-wallpaper-section");
}

#[gpui::test]
fn screenshot_shortcuts_jump_lands_on_shortcuts_with_screenshots_group_in_view(
    cx: &mut TestAppContext,
) {
    let (settings, mut visual) = open(Page::Screenshots, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.show_screenshot_shortcuts(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::Shortcuts);
        assert!(!settings.screenshot_shortcuts_scroll_request);
        assert_section_in_view(settings, 2);
    });
}

#[gpui::test]
fn direct_screenshots_page_and_scroll_guards_stay_scoped(cx: &mut TestAppContext) {
    assert_eq!(Page::from_slug("screenshots"), Some(Page::Screenshots));

    let (settings, mut visual) = open(Page::General, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.refresh_screenshots(window, cx);
    });
    settings.read_with(&visual, |settings, _| {
        assert!(settings.screenshots.scan.is_none());
    });

    settings.update_in(&mut visual, |settings, window, cx| {
        settings.set_page(Page::Screenshots, window, cx);
        settings.capture_output.request_wallpaper_scroll();
    });
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::Screenshots);
        assert!(settings.screenshots.scan.is_some());
        assert!(settings.capture_output.wallpaper_scroll_requested());
        assert_eq!(settings.page_scroll.offset().y, px(0.));
    });
    assert!(visual.debug_bounds("screenshots-settings").is_some());
    assert!(visual.debug_bounds("settings-screenshots-section").is_none());

    settings.update_in(&mut visual, |settings, window, cx| {
        settings.set_page(Page::General, window, cx);
    });
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert!(settings.screenshots.scan.is_none());
        assert!(!settings.capture_output.wallpaper_scroll_requested());
    });
}

fn open_at_width(
    width: f32,
    items: Option<Vec<ScreenshotRow>>,
    cx: &mut TestAppContext,
) -> (Entity<SettingsWindow>, VisualTestContext) {
    cx.update(SignIn::init);
    let page = Page::Screenshots;
    let window = cx.open_window(
        size(px(width), px(SETTINGS_HEIGHT)),
        |window, cx| SettingsWindow::new_with_theme(page, Theme::light(), window, cx),
    );
    let settings = window.entity(cx).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    settings.update(&mut visual, |settings, _| {
        settings.screenshots.scan = None;
        settings.screenshots.items = items;
    });
    draw(&mut visual);
    (settings, visual)
}

fn screenshot_row(name: &str) -> ScreenshotRow {
    ScreenshotRow {
        item: ScreenshotItem {
            path: PathBuf::from(format!("/s/{name}.cap/original.png")),
            hdr_original: None,
            bundle: PathBuf::from(format!("/s/{name}.cap")),
            pretty_name: name.into(),
            sort_time_millis: 0.,
            thumbnail: None,
            thumbnail_version: None,
        },
        thumbnail: None,
    }
}

fn assert_screenshots_header_layout(cx: &mut TestAppContext) {
    for width in [SETTINGS_MIN_WIDTH, SETTINGS_WIDTH] {
        let (settings, mut visual) = open_at_width(width, Some(vec![screenshot_row("first")]), cx);
        settings.read_with(&visual, |settings, _| {
            assert!(settings.page_scroll.bounds_for_item(0).is_some());
            assert!(settings.page_scroll.bounds_for_item(1).is_none());
        });
        let viewport = settings.read_with(&visual, |settings, _| settings.page_scroll.bounds());
        let header = visual
            .debug_bounds("screenshots-settings")
            .expect("Screenshot settings button");
        let search = visual
            .debug_bounds("screenshots-search")
            .expect("search field");
        let import = visual
            .debug_bounds("screenshots-import")
            .expect("Import image button");

        assert_eq!(header.size.height, px(28.), "{width}");
        assert_eq!(search.size.height, px(32.), "{width}");
        assert_eq!(import.size.height, px(32.), "{width}");
        assert_eq!(search.top(), import.top(), "{width}");
        assert!(
            header.bottom() <= search.top(),
            "{width}: {header:?} {search:?}"
        );
        assert!(
            search.right() <= import.left(),
            "{width}: {search:?} {import:?}"
        );
        assert!(search.size.width >= px(240.), "{width}: {search:?}");
        assert!(import.right() <= viewport.right(), "{width}: {import:?}");
        assert!(header.right() <= import.right(), "{width}: {header:?}");
        assert!(
            import.right() - header.right() <= px(4.),
            "{width}: {header:?} {import:?}"
        );

        let (_, mut visual) = open_at_width(width, None, cx);
        assert!(visual.debug_bounds("screenshots-search").is_none());
        let header = visual
            .debug_bounds("screenshots-settings")
            .expect("Screenshot settings button");
        let import = visual
            .debug_bounds("screenshots-import")
            .expect("Import image in the empty state");
        assert!(
            header.bottom() <= import.top(),
            "{width}: {header:?} {import:?}"
        );
    }
}

#[gpui::test]
fn screenshots_header_and_toolbar_line_up_at_both_widths(cx: &mut TestAppContext) {
    assert_screenshots_header_layout(cx);
}

#[gpui::test]
fn screenshots_header_and_toolbar_line_up_in_german(cx: &mut TestAppContext) {
    const CHILD: &str = "CAP_GPUI_TEST_SCREENSHOTS_HEADER_DE";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "settings_window::screenshot_settings_tests::screenshots_header_and_toolbar_line_up_in_german",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(i18n::LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    i18n::init(Some(i18n::Locale::De.code()));
    assert_eq!(
        tr::settings::screenshots::screenshot_settings(),
        "Bildschirmfoto-Optionen"
    );
    assert_eq!(tr::settings::screenshots::import(), "Bild importieren");
    assert_screenshots_header_layout(cx);
    i18n::init(Some(i18n::Locale::En.code()));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn settings_scroll_y_seam_targets_general_and_skips_meetings(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::General, cx);
    settings.update_in(&mut visual, |settings, window, _| {
        schedule_settings_scroll_y(Page::Meetings, &settings.page_scroll, 100., window);
    });
    draw(&mut visual);
    visual.update(|window, cx| window.simulate_next_frame(cx));
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page_scroll.offset().y, px(0.));
    });

    settings.update_in(&mut visual, |settings, window, _| {
        schedule_settings_scroll_y(Page::General, &settings.page_scroll, 400., window);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::General);
        assert_eq!(settings.page_scroll.offset().y, px(-400.));
    });
}
