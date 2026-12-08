//! Where catalogue wallpapers live on disk.
//!
//! A project stores the absolute path of the wallpaper it was given. Older
//! apps shipped the wallpapers inside the app bundle, so those paths point
//! into an install that no longer carries them; newer apps download them into
//! [`downloaded_assets_dir`]. Both layouts end in
//! `assets/backgrounds/<theme>/<name>.jpg`, so a missing path is looked up by
//! that tail in the download folder and in any extra folder the app registers.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};

const MARKER: &str = "assets/backgrounds/";

static EXTRA_DIRS: LazyLock<RwLock<Vec<PathBuf>>> = LazyLock::new(|| RwLock::new(Vec::new()));
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The folder downloaded assets go in: `CAP_ASSETS_DIR` when set, else
/// `assets` in the desktop app's local data folder.
pub fn downloaded_assets_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CAP_ASSETS_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("so.cap.desktop")
        .join("assets")
}

/// Adds a folder that holds `<theme>/<name>.jpg`, searched after the
/// download folder.
pub fn register_wallpaper_dir(dir: PathBuf) {
    let mut dirs = EXTRA_DIRS
        .write()
        .unwrap_or_else(|error| error.into_inner());
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

/// Bumped whenever an asset lands on disk, so a path that was missing is
/// looked up again.
pub fn asset_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub fn bump_asset_generation() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// `theme/name.jpg` from a stored wallpaper path, when it names one: an
/// old bundle path, or one in the download folder, which `CAP_ASSETS_DIR`
/// can move somewhere without `assets/backgrounds/` in it.
pub fn catalogue_wallpaper_tail(path: &str) -> Option<String> {
    catalogue_wallpaper_tail_in(path, &downloaded_assets_dir().join("backgrounds"))
}

fn catalogue_wallpaper_tail_in(path: &str, downloads: &Path) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let downloads = format!(
        "{}/",
        downloads
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
    );
    let tail = match normalized.rfind(MARKER) {
        Some(index) => &normalized[index + MARKER.len()..],
        None => normalized.strip_prefix(&downloads)?,
    };
    let mut parts = tail.split('/');
    let (theme, file) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || !file.ends_with(".jpg") || file.ends_with("-thumbnail.jpg") {
        return None;
    }
    let safe = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (safe(theme) && safe(file)).then(|| format!("{theme}/{file}"))
}

/// The file a missing catalogue wallpaper path stands for, if a copy exists.
pub fn locate_catalogue_wallpaper(path: &str) -> Option<PathBuf> {
    let tail = catalogue_wallpaper_tail(path)?;
    let extra = EXTRA_DIRS
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    std::iter::once(downloaded_assets_dir().join("backgrounds"))
        .chain(extra)
        .map(|dir| dir.join(Path::new(&tail)))
        .find(|candidate| candidate.is_file())
}

/// The catalogue wallpapers a render of `project` draws that are on neither
/// their stored path nor a known copy, as `theme/name.jpg`. A render without
/// them would draw white where the wallpaper goes, so an export stops on them.
pub fn missing_catalogue_wallpapers(project: &cap_project::ProjectConfiguration) -> Vec<String> {
    let mut missing = Vec::new();
    for source in drawn_background_sources(project) {
        let (cap_project::BackgroundSource::Wallpaper { path: Some(path) }
        | cap_project::BackgroundSource::Image { path: Some(path) }) = source
        else {
            continue;
        };
        if let Some(tail) = catalogue_wallpaper_tail(path)
            && crate::clean_background_path(path).is_none()
            && !missing.contains(&tail)
        {
            missing.push(tail);
        }
    }
    missing
}

/// The backgrounds an output of `project` draws. Which one a frame draws
/// only changes where a style section starts or ends, so resolving each of
/// those times the way the renderer does finds every one, and leaves out a
/// background no frame shows: the project's own when sections cover the
/// whole timeline, or a section another one always outranks.
pub fn drawn_background_sources(
    project: &cap_project::ProjectConfiguration,
) -> Vec<&cap_project::BackgroundSource> {
    let Some(timeline) = &project.timeline else {
        return vec![&project.background.source];
    };
    let sections = timeline
        .style_segments
        .iter()
        .filter(|segment| segment.enabled && segment.overrides.background.is_some());
    let duration = timeline.duration();
    let measurable = duration.is_finite() && duration > 0.0;
    if !measurable {
        return std::iter::once(&project.background.source)
            .chain(
                sections
                    .filter_map(|segment| segment.overrides.background.as_ref())
                    .map(|background| &background.source),
            )
            .collect();
    }
    let mut times = vec![0.0_f64];
    times.extend(
        sections
            .flat_map(|segment| [segment.start, segment.end])
            .filter(|time| time.is_finite() && *time > 0.0 && *time < duration),
    );
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut sources: Vec<&cap_project::BackgroundSource> = Vec::new();
    for time in times {
        let source = project
            .style_background_at(time)
            .map_or(&project.background.source, |background| &background.source);
        if !sources.iter().any(|known| std::ptr::eq(*known, source)) {
            sources.push(source);
        }
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_comes_from_every_platform_layout() {
        for path in [
            "/Applications/Cap.app/Contents/Resources/assets/backgrounds/macOS/tahoe-dark.jpg",
            "C:\\Program Files\\Cap\\assets\\backgrounds\\macOS\\tahoe-dark.jpg",
            "/tmp/.mount_CapXyZ/usr/lib/Cap/assets/backgrounds/macOS/tahoe-dark.jpg",
            "/home/a/.local/share/so.cap.desktop/assets/backgrounds/macOS/tahoe-dark.jpg",
        ] {
            assert_eq!(
                catalogue_wallpaper_tail(path).as_deref(),
                Some("macOS/tahoe-dark.jpg"),
                "{path}"
            );
        }
    }

    #[test]
    fn tail_rejects_anything_outside_the_catalogue_shape() {
        for path in [
            "/Users/a/Pictures/beach.jpg",
            "/x/assets/backgrounds/macOS/tahoe-dark-thumbnail.jpg",
            "/x/assets/backgrounds/../secret.jpg",
            "/x/assets/backgrounds/macOS/../../etc.jpg",
            "/x/assets/backgrounds/a/b/c.jpg",
            "/x/assets/backgrounds/macOS/tahoe-dark.png",
            "/x/assets/backgrounds/macOS/",
        ] {
            assert_eq!(catalogue_wallpaper_tail(path), None, "{path}");
        }
    }

    #[test]
    fn a_missing_path_finds_a_registered_copy() {
        let root = tempfile::tempdir().unwrap();
        let theme = root.path().join("remap-test");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(theme.join("one.jpg"), b"x").unwrap();
        register_wallpaper_dir(root.path().to_path_buf());

        assert_eq!(
            locate_catalogue_wallpaper(
                "/Applications/Cap.app/Contents/Resources/assets/backgrounds/remap-test/one.jpg"
            ),
            Some(theme.join("one.jpg"))
        );
        assert_eq!(
            locate_catalogue_wallpaper("/gone/assets/backgrounds/remap-test/two.jpg"),
            None
        );
    }

    #[test]
    fn missing_catalogue_wallpapers_names_only_catalogue_files_not_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let theme = root.path().join("missing-test");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(theme.join("here.jpg"), b"x").unwrap();
        register_wallpaper_dir(root.path().to_path_buf());

        let mut project = cap_project::ProjectConfiguration::default();
        let gone = "/gone/assets/backgrounds/missing-test/gone.jpg";
        project.background.source = cap_project::BackgroundSource::Wallpaper {
            path: Some(gone.to_string()),
        };
        assert_eq!(
            missing_catalogue_wallpapers(&project),
            vec!["missing-test/gone.jpg".to_string()]
        );

        project.background.source = cap_project::BackgroundSource::Wallpaper {
            path: Some("/gone/assets/backgrounds/missing-test/here.jpg".to_string()),
        };
        assert!(missing_catalogue_wallpapers(&project).is_empty());

        project.background.source = cap_project::BackgroundSource::Image {
            path: Some("/Users/a/Pictures/beach.jpg".to_string()),
        };
        assert!(missing_catalogue_wallpapers(&project).is_empty());

        project.background.source = cap_project::BackgroundSource::default();
        assert!(missing_catalogue_wallpapers(&project).is_empty());
    }

    #[test]
    fn tail_comes_from_a_moved_download_folder() {
        let downloads = Path::new("/tmp/cap-downloads/backgrounds");
        assert_eq!(
            catalogue_wallpaper_tail_in("/tmp/cap-downloads/backgrounds/macOS/one.jpg", downloads)
                .as_deref(),
            Some("macOS/one.jpg")
        );
        assert_eq!(
            catalogue_wallpaper_tail_in("/tmp/elsewhere/backgrounds/macOS/one.jpg", downloads),
            None
        );
        assert_eq!(
            catalogue_wallpaper_tail_in("/tmp/cap-downloads/backgrounds/../one.jpg", downloads),
            None
        );
    }

    fn section(start: f64, end: f64, color: [u16; 3]) -> cap_project::StyleSegment {
        let mut segment = cap_project::StyleSegment {
            start,
            end,
            ..Default::default()
        };
        segment.overrides.background = Some(cap_project::BackgroundConfiguration {
            source: cap_project::BackgroundSource::Color {
                value: color,
                alpha: 255,
            },
            ..Default::default()
        });
        segment
    }

    #[test]
    fn a_background_hidden_for_the_whole_timeline_is_not_drawn() {
        let mut project = cap_project::ProjectConfiguration::default();
        project.background.source = cap_project::BackgroundSource::Wallpaper {
            path: Some("/gone/assets/backgrounds/hidden-test/base.jpg".to_string()),
        };
        let mut timeline: cap_project::TimelineConfiguration = serde_json::from_value(
            serde_json::json!({
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": []
            }),
        )
        .unwrap();
        assert_eq!(timeline.duration(), 10.0);
        timeline.style_segments = vec![section(0.0, 4.0, [1, 2, 3]), section(4.0, 10.0, [4, 5, 6])];
        project.timeline = Some(timeline.clone());
        assert_eq!(drawn_background_sources(&project).len(), 2);
        assert!(missing_catalogue_wallpapers(&project).is_empty());

        timeline.style_segments = vec![section(0.0, 4.0, [1, 2, 3]), section(5.0, 10.0, [4, 5, 6])];
        project.timeline = Some(timeline.clone());
        assert_eq!(drawn_background_sources(&project).len(), 3);
        assert_eq!(
            missing_catalogue_wallpapers(&project),
            vec!["hidden-test/base.jpg".to_string()]
        );

        let mut hidden = section(0.0, 10.0, [0, 0, 0]);
        hidden.overrides.background.as_mut().unwrap().source =
            cap_project::BackgroundSource::Wallpaper {
                path: Some("/gone/assets/backgrounds/hidden-test/section.jpg".to_string()),
            };
        let mut above = section(0.0, 10.0, [7, 8, 9]);
        above.track = 1;
        timeline.style_segments = vec![hidden, above];
        project.timeline = Some(timeline.clone());
        assert_eq!(drawn_background_sources(&project).len(), 1);
        assert!(missing_catalogue_wallpapers(&project).is_empty());

        timeline.style_segments = vec![section(0.0, 10.0, [1, 2, 3])];
        timeline.style_segments[0].enabled = false;
        project.timeline = Some(timeline);
        assert_eq!(
            missing_catalogue_wallpapers(&project),
            vec!["hidden-test/base.jpg".to_string()]
        );
    }
}
