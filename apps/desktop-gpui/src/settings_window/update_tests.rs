use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext, point, size};

#[gpui::test]
fn auto_install_switch_is_opt_in_and_turning_it_off_restores_the_earlier_policy(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    store::set_test_tauri_store_path(Some(directory.path().join("store")));
    cx.update(SignIn::init);
    assert_eq!(
        GeneralSettings::load().update_download_policy,
        UpdateDownloadPolicy::Manual
    );
    for (theme, before) in [
        (Theme::light(), UpdateDownloadPolicy::Auto),
        (Theme::dark(), UpdateDownloadPolicy::Manual),
        (Theme::light(), UpdateDownloadPolicy::Never),
    ] {
        assert!(store::set_store_setting(
            GENERAL_SETTINGS,
            "updateDownloadPolicy",
            Value::from(before.as_json())
        ));
        let window = cx.open_window(
            size(px(SETTINGS_MIN_WIDTH), px(SETTINGS_HEIGHT)),
            |window, cx| SettingsWindow::new_with_theme(Page::General, theme, window, cx),
        );
        let settings = window.entity(cx).unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        let draw = |visual: &mut VisualTestContext| {
            visual.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            })
        };
        draw(&mut visual);
        settings.read_with(&visual, |settings, _| {
            assert_eq!(settings.settings.update_download_policy, before);
            let scroll = &settings.page_scroll;
            let updates = scroll
                .bounds_for_item(6 + usize::from(SHOWS_EXCLUDED_WINDOWS))
                .unwrap();
            scroll.set_offset(point(px(0.), scroll.bounds().top() - updates.top()));
        });
        for expected in [UpdateDownloadPolicy::AutoInstall, before] {
            draw(&mut visual);
            let toggle = visual
                .debug_bounds("auto-install-updates")
                .expect("auto install switch");
            visual.simulate_click(toggle.center(), Modifiers::none());
            assert_eq!(GeneralSettings::load().update_download_policy, expected);
            settings.read_with(&visual, |settings, _| {
                assert_eq!(settings.settings.update_download_policy, expected);
            });
        }
    }
    store::set_test_tauri_store_path(None);
}
