use super::*;

fn background_path(source: &BackgroundSource) -> &str {
    match source {
        BackgroundSource::Wallpaper { path: Some(path) }
        | BackgroundSource::Image { path: Some(path) } => path,
        _ => panic!("expected an image background"),
    }
}

#[test]
fn moving_a_project_keeps_its_desktop_backgrounds() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original.cap");
    let moved = root.path().join("moved.cap");
    let assets = original.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let base = "current-desktop-background-1.jpg";
    let style = "current-desktop-background.png";
    std::fs::write(assets.join(base), b"base").unwrap();
    std::fs::write(assets.join(style), b"style").unwrap();
    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "background": {"source": {"type": "wallpaper", "path": assets.join(base)}},
        "timeline": {"segments": [], "zoomSegments": [], "styleSegments": [{
            "start": 1.0, "end": 3.0,
            "overrides": {"background": {"source": {"type": "image", "path": assets.join(style)}}}
        }]}
    }))
    .unwrap();
    config.write(&original).unwrap();
    std::fs::rename(&original, &moved).unwrap();

    let config_path = moved.join("project-config.json");
    let saved = std::fs::read(&config_path).unwrap();
    let preview = ProjectConfiguration::load_read_only(&moved).unwrap();
    assert_eq!(std::fs::read(&config_path).unwrap(), saved);
    assert_eq!(
        Path::new(background_path(&preview.background.source)),
        moved.join("assets").join(base)
    );
    assert_eq!(
        Path::new(background_path(&preview.style_at(2.0).background.source)),
        moved.join("assets").join(style)
    );

    let loaded = ProjectConfiguration::load(&moved).unwrap();

    assert_eq!(
        Path::new(background_path(&loaded.background.source)),
        moved.join("assets").join(base)
    );
    assert_eq!(
        Path::new(background_path(&loaded.style_at(2.0).background.source)),
        moved.join("assets").join(style)
    );
    loaded.write(&moved).unwrap();
    let reopened = ProjectConfiguration::load(&moved).unwrap();
    assert_eq!(
        background_path(&loaded.background.source),
        background_path(&reopened.background.source)
    );
}

#[test]
fn background_assets_resolve_from_relative_and_foreign_project_paths() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("copied.cap");
    let assets = project.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let name = "current-desktop-background-1.jpg";
    let local = assets.join(name);
    std::fs::write(&local, b"local").unwrap();
    for path in [
        format!("./assets/{name}"),
        format!("assets/{name}"),
        format!("C:\\Recordings\\original.cap\\assets\\{name}"),
        format!("C:\\Recordings\\original.cap\\.\\assets\\{name}"),
        format!("C:\\Recordings\\original.CAP\\assets\\{name}"),
    ] {
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Wallpaper { path: Some(path) };
        config.write(&project).unwrap();

        let loaded = ProjectConfiguration::load(&project).unwrap();

        assert_eq!(Path::new(background_path(&loaded.background.source)), local);
    }
}

#[test]
fn unrelated_or_missing_background_images_keep_their_saved_path() {
    let project = tempfile::tempdir().unwrap();
    let assets = project.path().join("assets");
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(assets.join("background.jpg"), b"local").unwrap();
    std::fs::create_dir(assets.join("background-directory.jpg")).unwrap();
    let external = project.path().join("external/assets/background.jpg");
    std::fs::create_dir_all(external.parent().unwrap()).unwrap();
    std::fs::write(&external, b"external").unwrap();

    for path in [
        external.to_string_lossy().into_owned(),
        "/external/background.jpg".to_string(),
        "/old.cap/assets/missing.jpg".to_string(),
        "/old.cap/assets/background-directory.jpg".to_string(),
    ] {
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Image {
            path: Some(path.clone()),
        };
        config.write(project.path()).unwrap();

        let loaded = ProjectConfiguration::load(project.path()).unwrap();

        assert_eq!(background_path(&loaded.background.source), path);
    }
}

fn load_background(project: &Path, path: &str) -> String {
    let mut config = ProjectConfiguration::default();
    config.background.source = BackgroundSource::Image {
        path: Some(path.to_owned()),
    };
    config.write(project).unwrap();
    let loaded = ProjectConfiguration::load_read_only(project).unwrap();
    background_path(&loaded.background.source).to_owned()
}

#[test]
fn a_relative_project_protects_the_same_background_the_renderer_opens() {
    let root = tempfile::tempdir_in(".").unwrap();
    let project = Path::new(root.path().file_name().unwrap()).join("moved.cap");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    let image = project.join("assets/background.gif");
    std::fs::write(&image, b"image").unwrap();

    let loaded = load_background(&project, "original.cap/assets/background.gif");
    assert!(Path::new(&loaded).is_absolute());
    assert_eq!(std::fs::read(&loaded).unwrap(), b"image");
    assert_eq!(
        project.join(&loaded).canonicalize().unwrap(),
        image.canonicalize().unwrap()
    );
}

#[test]
fn an_existing_background_in_another_recording_wins_over_a_local_namesake() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original.cap/assets/background.jpg");
    let moved = root.path().join("moved.cap");
    std::fs::create_dir_all(original.parent().unwrap()).unwrap();
    std::fs::create_dir_all(moved.join("assets")).unwrap();
    std::fs::write(&original, b"external").unwrap();
    std::fs::write(moved.join("assets/background.jpg"), b"local").unwrap();

    let selected = original.to_str().unwrap();
    assert_eq!(load_background(&moved, selected), selected);
    std::fs::remove_file(&original).unwrap();
    let recovered = load_background(&moved, selected);
    assert_eq!(std::fs::read(recovered).unwrap(), b"local");
}

#[test]
fn an_old_location_that_is_no_longer_an_image_uses_the_bundled_file() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original.cap");
    let saved = original.join("assets/background.jpg");
    let moved = root.path().join("moved.cap");
    let local = moved.join("assets/background.jpg");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(&local, b"local").unwrap();

    std::fs::write(&original, b"not a project").unwrap();
    let selected = saved.to_str().unwrap();
    assert_eq!(Path::new(&load_background(&moved, selected)), local);
    std::fs::remove_file(&original).unwrap();
    std::fs::create_dir_all(&saved).unwrap();
    assert_eq!(Path::new(&load_background(&moved, selected)), local);
}

#[test]
fn a_dot_between_the_bundle_and_assets_still_resolves() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("moved.cap");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    let local = project.join("assets/background.jpg");
    std::fs::write(&local, b"image").unwrap();

    let saved = root.path().join("original.cap/./assets/background.jpg");
    assert_eq!(
        Path::new(&load_background(&project, saved.to_str().unwrap())),
        local
    );
}

#[cfg(unix)]
#[test]
fn a_backslash_in_a_unix_filename_is_not_a_separator() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("moved.cap");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    let name = r"assets/background\image.jpg";
    let local = project.join(name);
    std::fs::write(&local, b"image").unwrap();

    let saved = root.path().join("original.cap").join(name);
    assert_eq!(
        Path::new(&load_background(&project, saved.to_str().unwrap())),
        local
    );
}

#[cfg(unix)]
#[test]
fn an_unrepresentable_local_path_never_replaces_the_saved_path() {
    use std::os::unix::ffi::OsStrExt;

    let project = Path::new(std::ffi::OsStr::from_bytes(b"/moved-\xff.cap"));
    let saved = Path::new("/original.cap/assets/background.jpg");
    assert_eq!(bundled_background(project, saved), None);
}

#[test]
fn only_timestamped_desktop_snapshots_can_replace_a_share_selection() {
    assert!(is_timestamped_desktop_snapshot(Path::new(
        "current-desktop-background-1234.jpg"
    )));
    for name in [
        "background.jpg",
        "current-desktop-background.png",
        "current-desktop-background.jpg",
        "current-desktop-background-personal.jpg",
        "current-desktop-background-1234.pending.jpg",
    ] {
        assert!(!is_timestamped_desktop_snapshot(Path::new(name)));
    }
}

#[test]
fn moving_from_a_share_recovers_imported_wallpapers_from_the_local_bundle() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("moved.cap");
    let assets = project.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    for (share, name) in [
        (r"\\server\share", "current-desktop-background-1234.jpg"),
        (
            r"\\?\UNC\server\share",
            "current-desktop-background-5678.jpg",
        ),
    ] {
        let saved = format!(r"{share}\original.cap\assets\{name}");
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Wallpaper {
            path: Some(saved.clone()),
        };
        config.write(&project).unwrap();
        let preview = ProjectConfiguration::load_read_only(&project).unwrap();
        assert_eq!(background_path(&preview.background.source), saved);

        let local = assets.join(name);
        std::fs::write(&local, b"wallpaper").unwrap();
        let preview = ProjectConfiguration::load_read_only(&project).unwrap();
        let loaded = ProjectConfiguration::load(&project).unwrap();
        for config in [preview, loaded] {
            assert_eq!(Path::new(background_path(&config.background.source)), local);
        }
    }
}

#[cfg(windows)]
#[test]
fn an_external_share_image_keeps_its_path_despite_a_local_namesake() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("moved.cap");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    for name in ["background.jpg", "current-desktop-background.png"] {
        std::fs::write(project.join("assets").join(name), b"local").unwrap();
        for share in [r"\\server\share", r"\\?\UNC\server\share"] {
            let saved = format!(r"{share}\other.cap\assets\{name}");
            assert_eq!(load_background(&project, &saved), saved);
            let mut config = ProjectConfiguration::default();
            config.background.source = BackgroundSource::Wallpaper {
                path: Some(saved.clone()),
            };
            config.write(&project).unwrap();
            let loaded = ProjectConfiguration::load(&project).unwrap();
            assert_eq!(background_path(&loaded.background.source), saved);
        }
    }
}

#[test]
fn missing_legacy_wallpapers_can_be_recovered_when_rendering() {
    let project = tempfile::tempdir().unwrap();
    let assets = project.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let source = BackgroundSource::Wallpaper {
        path: Some("original.cap/assets/current-desktop-background.png".into()),
    };
    assert!(source.bundled_wallpaper_fallback(project.path()).is_none());
    let local = assets.join("current-desktop-background.png");
    std::fs::write(&local, b"wallpaper").unwrap();
    assert_eq!(
        source.bundled_wallpaper_fallback(project.path()).as_deref(),
        local.to_str()
    );
}
