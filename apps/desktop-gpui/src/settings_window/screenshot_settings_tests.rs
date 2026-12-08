use super::*;
use gpui::{TestAppContext, VisualTestContext, point, size};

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

#[gpui::test]
fn screenshots_tab_settings_link_opens_screenshot_settings_page(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::Screenshots, cx);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::Screenshots);
        assert!(settings.page_scroll.bounds_for_item(0).is_some());
        assert!(settings.page_scroll.bounds_for_item(1).is_none());
    });
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.set_page(Page::ScreenshotSettings, window, cx);
    });
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert!(settings.screenshots.scan.is_none());
        assert_eq!(settings.page_scroll.offset().y, px(0.));
        assert!(settings.page_scroll.bounds_for_item(6).is_some());
        assert_section_in_view(settings, 0);
    });
}

#[gpui::test]
fn after_capture_link_opens_screenshot_settings_with_anchor_in_view(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::Shortcuts, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_after_capture(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert!(!settings.screenshot_card.scroll_requested());
        assert_section_in_view(settings, 0);
    });
}

#[gpui::test]
fn after_capture_scroll_brings_anchor_back_into_view_on_screenshot_settings(
    cx: &mut TestAppContext,
) {
    let (settings, mut visual) = open(Page::ScreenshotSettings, cx);
    settings.update(&mut visual, |settings, _| {
        settings.page_scroll.set_offset(point(px(0.), px(-600.)));
    });
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert!(settings.page_scroll.offset().y <= px(-400.));
    });
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_after_capture(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert!(!settings.screenshot_card.scroll_requested());
        assert!(settings.page_scroll.offset().y > px(-100.));
        assert_section_in_view(settings, 0);
    });
}

#[gpui::test]
fn wallpaper_link_opens_screenshot_settings_with_wallpaper_anchor_in_view(
    cx: &mut TestAppContext,
) {
    let (settings, mut visual) = open(Page::General, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.open_wallpaper_settings(window, cx);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert!(!settings.capture_output.wallpaper_scroll_requested());
        assert!(settings.page_scroll.offset().y < px(0.));
        assert_section_in_view(settings, 6);
    });
}

#[gpui::test]
fn screenshot_wiring_after_capture_targets_screenshot_settings_with_after_capture_in_view(
    cx: &mut TestAppContext,
) {
    assert_eq!(
        crate::screenshot_wiring::AFTER_CAPTURE_SETTINGS_PAGE,
        Page::ScreenshotSettings
    );
    let (settings, mut visual) = open(Page::Screenshots, cx);
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.set_page(
            crate::screenshot_wiring::AFTER_CAPTURE_SETTINGS_PAGE,
            window,
            cx,
        );
    });
    draw(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert_eq!(settings.page_scroll.offset().y, px(0.));
        assert_section_in_view(settings, 0);
    });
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
fn screenshots_list_and_wallpaper_guards_stay_scoped_to_their_own_pages(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::ScreenshotSettings, cx);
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
    settings.update_in(&mut visual, |settings, window, cx| {
        settings.set_page(Page::ScreenshotSettings, window, cx);
    });
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert!(settings.screenshots.scan.is_none());
        assert!(!settings.capture_output.wallpaper_scroll_requested());
    });
}

#[gpui::test]
fn settings_scroll_y_seam_targets_screenshot_settings_page(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::ScreenshotSettings, cx);
    settings.update_in(&mut visual, |settings, window, _| {
        schedule_settings_scroll_y(Page::Meetings, &settings.page_scroll, 100., window);
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page_scroll.offset().y, px(0.));
    });
    settings.update_in(&mut visual, |settings, window, _| {
        schedule_settings_scroll_y(
            Page::ScreenshotSettings,
            &settings.page_scroll,
            400.,
            window,
        );
    });
    settle_scroll(&mut visual);
    settings.read_with(&visual, |settings, _| {
        assert_eq!(settings.page, Page::ScreenshotSettings);
        assert_eq!(settings.page_scroll.offset().y, px(-400.));
    });
}
