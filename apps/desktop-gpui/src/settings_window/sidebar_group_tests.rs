use super::*;
use gpui::{
    Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext, TouchPhase, VisualTestContext, point,
    size,
};

const SIDEBAR: &[(NavEntry, &str)] = &[
    (
        NavEntry::Group(NavGroup::Preferences),
        "settings-nav-group-preferences",
    ),
    (NavEntry::Page(Page::General), "settings-nav-item-general"),
    (NavEntry::Page(Page::Quality), "settings-nav-item-quality"),
    (NavEntry::Page(Page::Shortcuts), "settings-nav-item-hotkeys"),
    (NavEntry::Page(Page::Annotate), "settings-nav-item-annotate"),
    (
        NavEntry::Group(NavGroup::Library),
        "settings-nav-group-library",
    ),
    (
        NavEntry::Page(Page::Recordings),
        "settings-nav-item-recordings",
    ),
    (
        NavEntry::Page(Page::Screenshots),
        "settings-nav-item-screenshots",
    ),
    (
        NavEntry::Group(NavGroup::Workflows),
        "settings-nav-group-workflows",
    ),
    (NavEntry::Page(Page::Meetings), "settings-nav-item-meetings"),
    (
        NavEntry::Page(Page::Automations),
        "settings-nav-item-automations",
    ),
    (
        NavEntry::Page(Page::Transcription),
        "settings-nav-item-transcription",
    ),
    (
        NavEntry::Page(Page::Integrations),
        "settings-nav-item-integrations",
    ),
    (
        NavEntry::Group(NavGroup::Advanced),
        "settings-nav-group-advanced",
    ),
    (NavEntry::Page(Page::Cli), "settings-nav-item-cli"),
    (
        NavEntry::Page(Page::Experimental),
        "settings-nav-item-experimental",
    ),
    (
        NavEntry::Group(NavGroup::AccountSupport),
        "settings-nav-group-account-support",
    ),
    (NavEntry::Page(Page::License), "settings-nav-item-license"),
    (NavEntry::Page(Page::Feedback), "settings-nav-item-feedback"),
    (
        NavEntry::Page(Page::Changelog),
        "settings-nav-item-changelog",
    ),
];

const GROUP_LABELS: &[(&str, [&str; 7])] = &[
    (
        "settings.nav.group.preferences",
        [
            "Preferences",
            "偏好设置",
            "環境設定",
            "Préférences",
            "Preferencias",
            "Präferenzen",
            "प्राथमिकताएँ",
        ],
    ),
    (
        "settings.nav.group.library",
        [
            "Library",
            "资料库",
            "ライブラリ",
            "Bibliothèque",
            "Biblioteca",
            "Bibliothek",
            "लाइब्रेरी",
        ],
    ),
    (
        "settings.nav.group.workflows",
        [
            "Workflows",
            "工作流",
            "ワークフロー",
            "Flux de travail",
            "Flujos de trabajo",
            "Workflows",
            "वर्कफ़्लो",
        ],
    ),
    (
        "settings.nav.group.advanced",
        [
            "Advanced",
            "高级",
            "詳細設定",
            "Avancé",
            "Avanzado",
            "Erweitert",
            "एडवांस्ड",
        ],
    ),
    (
        "settings.nav.group.account_support",
        [
            "Account & support",
            "账户与支持",
            "アカウントとサポート",
            "Compte et assistance",
            "Cuenta y soporte",
            "Konto & Support",
            "खाता और सपोर्ट",
        ],
    ),
];

fn open(
    page: Page,
    height: f32,
    cx: &mut TestAppContext,
) -> (Entity<SettingsWindow>, VisualTestContext) {
    cx.update(SignIn::init);
    let window = cx.open_window(size(px(SETTINGS_WIDTH), px(height)), |window, cx| {
        SettingsWindow::new_with_theme(page, Theme::light(), window, cx)
    });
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

fn bounds(visual: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is rendered"))
}

fn press(visual: &mut VisualTestContext, key: &str) {
    visual.simulate_keystrokes(key);
    visual.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse(key).unwrap(),
    });
    draw(visual);
}

fn assert_every_entry_is_visible_in_order(height: f32, cx: &mut TestAppContext) {
    let (_settings, mut visual) = open(Page::General, height, cx);
    let nav = bounds(&mut visual, "settings-nav");
    let mut previous_bottom = nav.top();
    let mut row_height = None;
    for (entry, selector) in SIDEBAR {
        let entry_bounds = bounds(&mut visual, selector);
        assert!(
            entry_bounds.top() >= previous_bottom,
            "{selector} top {:?} overlaps the entry above it ({previous_bottom:?})",
            entry_bounds.top()
        );
        assert!(
            entry_bounds.bottom() <= nav.bottom(),
            "{selector} bottom {:?} is below the list ({:?}) at a {height}px window",
            entry_bounds.bottom(),
            nav.bottom()
        );
        match entry {
            NavEntry::Group(_) => {
                assert!(
                    entry_bounds.size.height >= px(13.),
                    "{selector} is {:?} tall, less than its line of text",
                    entry_bounds.size.height
                );
            }
            NavEntry::Page(_) => {
                let height = entry_bounds.size.height;
                assert!(
                    height >= px(21.) && height <= px(30.),
                    "{selector} is {height:?} tall"
                );
                let first = *row_height.get_or_insert(height);
                assert!(
                    (height - first).abs() <= px(0.5),
                    "{selector} is {height:?} tall, the first row {first:?}"
                );
            }
        }
        previous_bottom = entry_bounds.bottom();
    }
}

#[test]
fn every_page_is_listed_once_under_its_group() {
    let expected: Vec<NavEntry> = SIDEBAR.iter().map(|(entry, _)| *entry).collect();
    assert_eq!(nav_entries().collect::<Vec<_>>(), expected);

    let pages: Vec<Page> = nav_entries()
        .filter_map(|entry| match entry {
            NavEntry::Page(page) => Some(page),
            NavEntry::Group(_) => None,
        })
        .collect();
    for page in Page::ALL {
        assert!(pages.contains(page));
    }
    assert_eq!(pages.len(), 15);

    let groups: Vec<NavGroup> = nav_entries()
        .filter_map(|entry| match entry {
            NavEntry::Group(group) => Some(group),
            NavEntry::Page(_) => None,
        })
        .collect();
    assert_eq!(groups, NavGroup::ALL);
}

#[test]
fn grouping_keeps_every_route_and_label() {
    let rows: Vec<(&str, &str)> = nav_entries()
        .filter_map(|entry| match entry {
            NavEntry::Group(_) => None,
            NavEntry::Page(page) => Some((page.slug(), page.label())),
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("general", "General"),
            ("quality", "Recording quality"),
            ("hotkeys", "Shortcuts"),
            ("annotate", "Image editor"),
            ("recordings", "Recordings"),
            ("screenshots", "Screenshots"),
            ("meetings", "Notes"),
            ("automations", "Automations"),
            ("transcription", "Dictionary"),
            ("integrations", "Integrations"),
            ("cli", "MCP & CLI"),
            ("experimental", "Experimental"),
            ("license", "Plan & license"),
            ("feedback", "Feedback"),
            ("changelog", "Changelog"),
        ]
    );
    assert_eq!(Page::ALL[3], Page::Cli);
    assert_eq!(Page::ALL[11], Page::License);
    for page in Page::ALL {
        assert_eq!(Page::from_slug(page.slug()), Some(*page));
    }

    let labels: Vec<&str> = NavGroup::ALL.iter().map(|group| group.label()).collect();
    assert_eq!(
        labels,
        [
            "Preferences",
            "Library",
            "Workflows",
            "Advanced",
            "Account & support"
        ]
    );
}

#[test]
fn group_labels_are_translated_in_every_language() {
    let locales: Vec<&str> = i18n::Locale::ALL
        .iter()
        .map(|locale| locale.code())
        .filter(|code| *code != "pseudo")
        .collect();
    assert_eq!(locales, ["en", "zh-CN", "ja", "fr", "es", "de", "hi"]);

    assert_eq!(GROUP_LABELS.len(), NavGroup::ALL.len());
    for (key, expected) in GROUP_LABELS {
        let fit = i18n::FITS
            .iter()
            .find(|fit| fit.key == *key)
            .unwrap_or_else(|| panic!("{key} has a width budget"));
        assert_eq!((fit.max_px, fit.size), (195., 11.), "{key}");
        assert_eq!(&fit.text[..locales.len()], expected, "{key}");
    }
}

#[gpui::test]
fn every_group_and_page_is_visible_at_the_default_size(cx: &mut TestAppContext) {
    assert_every_entry_is_visible_in_order(SETTINGS_HEIGHT, cx);
}

#[cfg(not(target_os = "windows"))]
#[gpui::test]
fn every_group_and_page_is_visible_under_a_windows_caption_bar(cx: &mut TestAppContext) {
    assert_every_entry_is_visible_in_order(SETTINGS_HEIGHT - 36., cx);
}

#[gpui::test]
fn a_group_label_spans_the_width_its_translations_are_budgeted_for(cx: &mut TestAppContext) {
    let (_settings, mut visual) = open(Page::General, SETTINGS_HEIGHT, cx);
    let label = bounds(&mut visual, "settings-nav-group-account-support");
    assert_eq!(label.size.width - px(12.), px(195.));
}

#[gpui::test]
fn the_list_still_scrolls_in_a_short_window(cx: &mut TestAppContext) {
    let (_settings, mut visual) = open(Page::General, SETTINGS_MIN_HEIGHT, cx);
    let nav = bounds(&mut visual, "settings-nav");
    let first = bounds(&mut visual, "settings-nav-group-preferences");
    let last = bounds(&mut visual, "settings-nav-item-changelog");
    assert!(first.top() >= nav.top());
    assert!(
        last.top() >= nav.bottom(),
        "Changelog starts at {:?}, inside the {:?} tall list",
        last.top(),
        nav.bottom()
    );

    visual.simulate_event(ScrollWheelEvent {
        position: nav.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    draw(&mut visual);

    let first = bounds(&mut visual, "settings-nav-group-preferences");
    let last = bounds(&mut visual, "settings-nav-item-changelog");
    assert!(first.bottom() <= nav.top(), "the first label scrolled away");
    assert!(
        last.top() >= nav.top() && last.bottom() <= nav.bottom(),
        "Changelog {last:?} scrolled into the list {nav:?}"
    );
}

#[gpui::test]
fn clicking_a_row_opens_its_page(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::General, SETTINGS_HEIGHT, cx);
    for (page, selector) in [
        (Page::Experimental, "settings-nav-item-experimental"),
        (Page::Annotate, "settings-nav-item-annotate"),
        (Page::General, "settings-nav-item-general"),
    ] {
        let row = bounds(&mut visual, selector);
        visual.simulate_click(row.center(), Modifiers::none());
        draw(&mut visual);
        assert_eq!(
            settings.read_with(&visual, |settings, _| settings.page),
            page
        );
    }

    let label = bounds(&mut visual, "settings-nav-group-advanced");
    visual.simulate_click(label.center(), Modifiers::none());
    draw(&mut visual);
    assert_eq!(
        settings.read_with(&visual, |settings, _| settings.page),
        Page::General,
        "a group label is not a control"
    );
}

#[gpui::test]
fn tab_walks_the_pages_in_sidebar_order_and_skips_group_labels(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::General, SETTINGS_MIN_HEIGHT, cx);
    visual.update(|window, cx| settings.update(cx, |settings, cx| settings.focus_root(window, cx)));
    draw(&mut visual);

    visual.simulate_keystrokes("tab");
    for _ in 0..2 {
        visual.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        draw(&mut visual);
    }
    assert!(visual.update(|window, cx| ui::keyboard_nav::active(window, cx)));

    #[cfg(windows)]
    for caption in ["caption-minimize", "caption-maximize", "caption-close"] {
        assert!(visual.debug_bounds(caption).is_some());
        press(&mut visual, "tab");
    }
    visual.update(|window, cx| {
        assert!(settings.read(cx).nav_focus[Page::General as usize].is_focused(window));
    });

    let position = |page: Page| {
        nav_entries()
            .filter(|entry| matches!(entry, NavEntry::Page(_)))
            .position(|entry| entry == NavEntry::Page(page))
            .unwrap()
    };
    let mut focused = position(Page::General);
    for page in [Page::Annotate, Page::Experimental, Page::Changelog] {
        for _ in focused..position(page) {
            press(&mut visual, "tab");
        }
        focused = position(page);
        let nav = bounds(&mut visual, "settings-nav");
        let row = bounds(
            &mut visual,
            SIDEBAR
                .iter()
                .find(|(item, _)| *item == NavEntry::Page(page))
                .unwrap()
                .1,
        );
        assert!(
            row.top() >= nav.top() && row.bottom() <= nav.bottom(),
            "{page:?} {row:?} outside {nav:?}"
        );
        if page != Page::Changelog {
            press(&mut visual, "enter");
            assert_eq!(
                settings.read_with(&visual, |settings, _| settings.page),
                page
            );
        }
    }
    for _ in 0..focused {
        press(&mut visual, "shift-tab");
    }
    let row = bounds(&mut visual, "settings-nav-item-general");
    assert!(row.top() >= bounds(&mut visual, "settings-nav").top());
    visual.update(|window, cx| {
        settings.update(cx, |settings, cx| {
            assert!(settings.nav_focus[Page::General as usize].is_focused(window));
            settings.set_page(Page::Experimental, window, cx);
            assert!(settings.nav_focus[Page::Experimental as usize].is_focused(window));
        });
    });
    draw(&mut visual);
    let row = bounds(&mut visual, "settings-nav-item-experimental");
    assert!(row.bottom() <= bounds(&mut visual, "settings-nav").bottom());
}

#[gpui::test]
fn opening_a_page_reveals_its_row_in_a_short_window(cx: &mut TestAppContext) {
    let (settings, mut visual) = open(Page::Changelog, SETTINGS_MIN_HEIGHT, cx);
    visual.update(|window, cx| window.simulate_next_frame(cx));
    draw(&mut visual);
    let nav = bounds(&mut visual, "settings-nav");
    let last = bounds(&mut visual, "settings-nav-item-changelog");
    assert!(last.bottom() <= nav.bottom());
    for (page, selector) in [
        (Page::General, "settings-nav-item-general"),
        (Page::Experimental, "settings-nav-item-experimental"),
    ] {
        visual.update(|window, cx| {
            settings.update(cx, |settings, cx| settings.set_page(page, window, cx))
        });
        draw(&mut visual);
        let row = bounds(&mut visual, selector);
        assert!(
            row.top() >= nav.top() && row.bottom() <= nav.bottom(),
            "{page:?} {row:?} outside {nav:?}"
        );
    }
}
