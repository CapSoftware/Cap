use super::*;

#[gpui::test]
fn coming_back_shows_a_setting_another_window_changed(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    store::set_test_tauri_store_path(Some(directory.path().join("store")));
    assert!(store::set_studio_sound_by_default(true));
    cx.update(SignIn::init);
    let cx = cx.add_empty_window();
    let settings = cx.update(|window, cx| {
        cx.new(|cx| SettingsWindow::new_with_theme(Page::General, Theme::light(), window, cx))
    });
    settings.read_with(cx, |settings, _| {
        assert!(settings.settings.studio_sound_by_default);
    });

    settings.update(cx, |settings, _| settings.slider_dragging = true);
    cx.deactivate_window();
    assert!(store::set_studio_sound_by_default(false));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    settings.read_with(cx, |settings, _| {
        assert!(!settings.settings.studio_sound_by_default);
        assert!(!settings.slider_dragging);
    });
    store::set_test_tauri_store_path(None);
}
