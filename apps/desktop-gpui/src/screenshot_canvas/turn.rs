//! Turning, flipping and resizing a capture with no editor open on it (the
//! card's menu): the same canvas edit the editor's crop mode makes, with the
//! annotations moved the way the editor moves them, then the finished image
//! written where Done writes it.

use std::path::{Path, PathBuf};

use cap_project::ProjectConfiguration;

use super::apply;
use super::model::{self, CanvasEdit, IRect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    TurnLeft,
    TurnRight,
    FlipHorizontal,
    FlipVertical,
    /// Percent of the current output size.
    Scale(u32),
}

/// `edit` after `change`, for a capture whose composed image (the original
/// and any images added to it) is `composed` pixels.
pub fn changed_edit(edit: &CanvasEdit, composed: (u32, u32), change: Change) -> CanvasEdit {
    let canvas = model::turned_size(composed, edit.quarter_turns);
    let rect = edit.crop.unwrap_or_else(|| IRect::of_size(canvas));
    let mut next = edit.clone();
    match change {
        Change::TurnLeft | Change::TurnRight => {
            let clockwise = change == Change::TurnRight;
            let flipped_once = edit.flip_horizontal != edit.flip_vertical;
            let step = if clockwise != flipped_once { 1 } else { 3 };
            next.quarter_turns = (edit.quarter_turns + step) % 4;
            let rect = model::turn_rect(rect, canvas, clockwise);
            let full = IRect::of_size(model::turned_size(composed, next.quarter_turns));
            next.crop = (rect != full).then_some(rect);
            next.resize = edit.resize.map(|(width, height)| (height, width));
        }
        Change::FlipHorizontal | Change::FlipVertical => {
            let horizontal = change == Change::FlipHorizontal;
            let rect = model::flip_rect(rect, canvas, horizontal);
            if horizontal {
                next.flip_horizontal = !next.flip_horizontal;
            } else {
                next.flip_vertical = !next.flip_vertical;
            }
            next.crop = (rect != IRect::of_size(canvas)).then_some(rect);
        }
        Change::Scale(percent) => {
            let (width, height) = edit.resize.unwrap_or((rect.width, rect.height));
            let scale = |side: u32| {
                ((u64::from(side) * u64::from(percent) + 50) / 100).clamp(1, u64::from(u32::MAX))
                    as u32
            };
            let size = (scale(width), scale(height));
            next.resize = (size != (rect.width, rect.height)).then_some(size);
        }
    }
    next
}

/// Applies `change` to the capture at `bundle` and writes the image as Done
/// would (`edited.png`), returning its path. The original stays in the
/// bundle, and the editor opens on the change with every annotation where it
/// was on the image.
pub async fn change_capture(bundle: PathBuf, change: Change) -> Result<PathBuf, String> {
    let prepared = bundle.clone();
    // Editors wait until the image is written or the change is rolled back.
    let (_held, before, drawn_from) = tokio::task::spawn_blocking(move || {
        let held = hold(&prepared);
        change_canvas(&prepared, change).map(|(before, digest)| (held, before, digest))
    })
    .await
    .map_err(|error| error.to_string())??;
    let written = async {
        let image = crate::screenshot_output::render_bundle_unedited(bundle.clone()).await?;
        let target = bundle.clone();
        let drawn_from = drawn_from.clone();
        tokio::task::spawn_blocking(move || {
            loaded_canvas(&target)?;
            check_project(&target, drawn_from.as_deref())?;
            super::output::write_edit_from(&image, &target, drawn_from.as_deref())
        })
        .await
        .map_err(|error| error.to_string())?
    }
    .await;
    if written.is_err()
        && let Some(before) = before
    {
        // The card still shows the image from before, so the editor must too.
        let _ =
            tokio::task::spawn_blocking(move || before.put_back(&bundle, drawn_from.as_deref()))
                .await;
    }
    written
}

/// The canvas edit and project file a change replaced, for putting back when
/// its image cannot be written.
struct Before {
    edit: CanvasEdit,
    project: Option<Vec<u8>>,
    inverse: Option<super::stale_edit::CanvasSource>,
}

impl Before {
    fn put_back(self, bundle: &Path, written: Option<&str>) {
        let original = self.project.as_deref().map(super::output::digest);
        if original.as_deref() == written {
            if !restore_canvas(bundle, &self.edit) {
                block_incomplete_change(bundle, self.inverse);
            }
            return;
        }
        // An unreadable project may still contain the transformed mask coordinates.
        let Ok(Some(current)) = read_project(bundle) else {
            block_incomplete_change(bundle, self.inverse);
            return;
        };
        if Some(super::output::digest(&current).as_str()) != written {
            if !restore_canvas(bundle, &self.edit) {
                block_incomplete_change(bundle, None);
            }
            return;
        }
        if replace_project(bundle, self.project.as_deref(), written).is_err() {
            block_incomplete_change(bundle, self.inverse);
            return;
        }
        if !restore_canvas(bundle, &self.edit) {
            let paired = replace_project(bundle, Some(&current), original.as_deref()).is_ok();
            block_incomplete_change(bundle, self.inverse.filter(|_| paired));
        }
    }
}

fn replace_project(
    bundle: &Path,
    bytes: Option<&[u8]>,
    expected: Option<&str>,
) -> std::io::Result<()> {
    use std::io::Write as _;

    let path = bundle.join(PROJECT_FILE);
    let Some(bytes) = bytes else {
        check_project(bundle, expected).map_err(std::io::Error::other)?;
        return std::fs::remove_file(path);
    };
    let mut staged = tempfile::NamedTempFile::new_in(bundle)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    check_project(bundle, expected).map_err(std::io::Error::other)?;
    staged.persist(path)?;
    Ok(())
}

fn block_incomplete_change(bundle: &Path, inverse: Option<super::stale_edit::CanvasSource>) {
    super::stale_edit::supersede_attempt(
        bundle,
        false,
        Some(inverse.unwrap_or(super::stale_edit::CanvasSource::Edited)),
    );
}

fn restore_canvas(bundle: &Path, edit: &CanvasEdit) -> bool {
    if edit.save(bundle).is_err() {
        return false;
    }
    super::infos()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(bundle);
    true
}

const PROJECT_FILE: &str = "project-config.json";

fn read_project(bundle: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(bundle.join(PROJECT_FILE)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn check_project(bundle: &Path, expected: Option<&str>) -> Result<(), String> {
    let project = read_project(bundle)?;
    if project.as_deref().map(super::output::digest).as_deref() != expected {
        return Err("The screenshot project changed".into());
    }
    Ok(())
}

/// Editor loads wait while a change rewrites a capture's canvas edit and
/// project, so none reads one file changed and the other not.
pub struct Held(PathBuf);

fn held() -> &'static (std::sync::Mutex<Vec<PathBuf>>, std::sync::Condvar) {
    static HELD: std::sync::OnceLock<(std::sync::Mutex<Vec<PathBuf>>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    HELD.get_or_init(Default::default)
}

/// Waits for any change to `bundle` to finish, then holds it until dropped.
pub fn hold(bundle: &Path) -> Held {
    let key = bundle
        .canonicalize()
        .unwrap_or_else(|_| bundle.to_path_buf());
    let (lock, changed) = held();
    let mut held = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while held.contains(&key) {
        held = changed
            .wait(held)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    held.push(key.clone());
    Held(key)
}

impl Drop for Held {
    fn drop(&mut self) {
        let (lock, changed) = held();
        let mut held = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.retain(|key| key != &self.0);
        changed.notify_all();
    }
}

fn loaded_canvas(bundle: &Path) -> Result<super::CanvasInfo, String> {
    super::canvas_info(bundle)
        .filter(|info| super::stale_edit::canvas_source_matches(bundle, Some(&info.edit)))
        .ok_or_else(|| "The canvas edit did not load".into())
}

/// Saves the new canvas edit and the project with its annotations moved,
/// returning the previous state and the digest that the image must match.
/// On a failure the canvas edit is put back.
fn change_canvas(
    bundle: &Path,
    change: Change,
) -> Result<(Option<Before>, Option<String>), String> {
    if !super::stale_edit::canvas_source_matches(bundle, Some(&CanvasEdit::load(bundle))) {
        return Err("The canvas edit did not load".into());
    }
    let mut project = read_project(bundle)?;
    let load = |bytes: Option<&[u8]>| {
        let expected = bytes.map(super::output::digest);
        crate::screenshot_editor::load_canvas_source(bundle, None, expected.as_deref())
    };
    let mut before = load(project.as_deref())?;
    if before.project_lost {
        return Err("The screenshot project did not load".into());
    }
    let loaded = read_project(bundle)?;
    if project.is_some() && loaded.is_none() {
        return Err("The screenshot project changed".into());
    }
    if loaded != project {
        project = loaded;
        before = load(project.as_deref())?;
        if before.project_lost || read_project(bundle)? != project {
            return Err("The screenshot project changed".into());
        }
    }
    let old = loaded_canvas(bundle)?;
    let digest = project.as_deref().map(super::output::digest);
    let layers: Vec<_> = old
        .edit
        .layers
        .iter()
        .zip(&old.layer_sizes)
        .map(|(layer, size)| (*size, layer.x, layer.y))
        .collect();
    let composed = model::composed_bounds(old.original, &layers);
    let next = changed_edit(&old.edit, (composed.width, composed.height), change);
    if next == old.edit {
        return Ok((None, digest));
    }
    next.save(bundle)
        .map_err(|error| format!("Could not save the canvas edit: {error}"))?;
    let moved = move_annotations(
        bundle,
        before.config,
        (before.width, before.height),
        &old,
        digest,
    );
    if moved.is_err() && !restore_canvas(bundle, &old.edit) {
        block_incomplete_change(bundle, None);
    }
    moved.map(|written| {
        (
            Some(Before {
                edit: old.edit,
                project,
                inverse: written
                    .as_deref()
                    .and_then(|digest| super::stale_edit::inverse_source(&next, digest)),
            }),
            written,
        )
    })
}

/// What the editor does to its project when a canvas edit reloads the
/// image, written to the bundle's own project file.
fn move_annotations(
    bundle: &Path,
    mut project: ProjectConfiguration,
    old_size: (u32, u32),
    old: &super::CanvasInfo,
    digest: Option<String>,
) -> Result<Option<String>, String> {
    let (frame_size, _) = apply::frame_layout(old_size, &project);
    let after =
        crate::screenshot_editor::load_canvas_source(bundle, Some(old.inset), digest.as_deref())?;
    if after.project_lost || project.to_file_json().ok() != after.config.to_file_json().ok() {
        return Err("The screenshot project did not load".into());
    }
    let new = loaded_canvas(bundle)?;
    let previous = serde_json::to_value(&project.annotations).map_err(|error| error.to_string())?;
    apply::drop_display_position(&mut project, frame_size);
    let to_original = apply::frame_to_original(&project, old_size, frame_size, old);
    project.background.crop = None;
    project.background.inset = new.inset;
    let image_size = (after.width, after.height);
    let (_, transform) = apply::frame_layout(image_size, &project);
    if let Some(to_original) = to_original {
        apply::remap_onto(&mut project, image_size, &transform, &new, &to_original);
    }
    // Only what a canvas edit changes goes back, onto the file as stored: the
    // editor's own reading of it (an unstyled capture opens with no
    // background) stays the editor's.
    let mut stored = match ProjectConfiguration::load(bundle) {
        Ok(config) => config,
        Err(error) if digest.is_none() && error.kind() == std::io::ErrorKind::NotFound => {
            ProjectConfiguration::default()
        }
        Err(error) => return Err(error.to_string()),
    };
    check_project(bundle, digest.as_deref())?;
    if serde_json::to_value(&stored.annotations).map_err(|error| error.to_string())? != previous {
        return Err("The screenshot project changed".into());
    }
    let unchanged = stored.annotations.len() == project.annotations.len()
        && serde_json::to_value(&stored.annotations).ok()
            == serde_json::to_value(&project.annotations).ok()
        && stored.background.crop.is_none()
        && stored.background.display_position.is_none()
        && stored.background.inset == project.background.inset;
    if unchanged {
        return Ok(digest);
    }
    stored.annotations = project.annotations;
    stored.background.crop = None;
    stored.background.display_position = None;
    stored.background.inset = project.background.inset;
    let json = stored.to_file_json().map_err(|error| error.to_string())?;
    check_project(bundle, digest.as_deref())?;
    stored
        .write(bundle)
        .map_err(|error| format!("Could not save the project: {error}"))?;
    Ok(Some(super::output::digest(json.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSED: (u32, u32) = (400, 200);

    fn apply_all(changes: &[Change]) -> CanvasEdit {
        changes.iter().fold(CanvasEdit::default(), |edit, change| {
            changed_edit(&edit, COMPOSED, *change)
        })
    }

    #[tokio::test]
    async fn a_rolled_back_turn_can_be_exported_again() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        let original = image::RgbaImage::new(40, 20);
        original.save(bundle.join("original.png")).unwrap();
        let before = Before {
            edit: CanvasEdit::default(),
            project: None,
            inverse: None,
        };
        changed_edit(&before.edit, (40, 20), Change::TurnRight)
            .save(bundle)
            .unwrap();
        let render = || crate::screenshot_output::render_bundle_unedited(bundle.to_path_buf());
        assert_eq!(render().await.unwrap().dimensions(), (20, 40));
        before.put_back(bundle, None);
        assert!(!CanvasEdit::path(bundle).exists());
        assert_eq!(render().await.unwrap(), original);
    }

    #[test]
    fn four_turns_and_two_flips_are_no_change() {
        assert!(apply_all(&[Change::TurnRight; 4]).is_identity());
        assert!(apply_all(&[Change::TurnLeft; 4]).is_identity());
        assert!(apply_all(&[Change::TurnLeft, Change::TurnRight]).is_identity());
        assert!(apply_all(&[Change::FlipHorizontal; 2]).is_identity());
        assert!(apply_all(&[Change::FlipVertical; 2]).is_identity());
    }

    #[test]
    fn a_turn_swaps_the_sides_and_keeps_a_crop_on_its_pixels() {
        let turned = apply_all(&[Change::TurnRight]);
        assert_eq!(turned.quarter_turns, 1);
        assert_eq!(turned.crop, None);
        let cropped = CanvasEdit {
            crop: Some(IRect::new(0, 0, 100, 50)),
            ..CanvasEdit::default()
        };
        let turned = changed_edit(&cropped, COMPOSED, Change::TurnRight);
        let crop = turned.crop.unwrap();
        assert_eq!((crop.width, crop.height), (50, 100));
        let back = changed_edit(&turned, COMPOSED, Change::TurnLeft);
        assert_eq!(back, cropped);
    }

    #[test]
    fn a_turn_after_a_flip_turns_the_way_it_looks() {
        let flipped = apply_all(&[Change::FlipHorizontal]);
        let turned = changed_edit(&flipped, COMPOSED, Change::TurnRight);
        assert_eq!(turned.quarter_turns, 3);
        assert!(turned.flip_horizontal);
    }

    #[test]
    fn scaling_halves_the_output_and_turns_carry_it() {
        let half = apply_all(&[Change::Scale(50)]);
        assert_eq!(half.resize, Some((200, 100)));
        let quarter = changed_edit(&half, COMPOSED, Change::Scale(50));
        assert_eq!(quarter.resize, Some((100, 50)));
        let turned = changed_edit(&quarter, COMPOSED, Change::TurnLeft);
        assert_eq!(turned.resize, Some((50, 100)));
        assert_eq!(apply_all(&[Change::Scale(100)]).resize, None);
    }

    fn capture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("turn.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        let mut image = image::RgbaImage::from_pixel(40, 20, image::Rgba([10, 10, 10, 255]));
        image.put_pixel(0, 0, image::Rgba([250, 0, 0, 255]));
        image.save(bundle.join("original.png")).unwrap();
        cap_project::RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: bundle.clone(),
            pretty_name: "Turn".into(),
            sharing: None,
            inner: cap_project::RecordingMetaInner::Studio(Box::new(
                cap_project::StudioRecordingMeta::SingleSegment {
                    segment: cap_project::SingleSegment {
                        display: cap_project::VideoMeta {
                            path: "original.png".into(),
                            fps: 0,
                            start_time: Some(0.0),
                            device_id: None,
                        },
                        camera: None,
                        audio: None,
                        cursor: None,
                    },
                },
            )),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        (dir, bundle)
    }

    #[tokio::test]
    async fn a_turn_can_return_to_the_original_after_recovery() {
        use super::super::{output, stale_edit};

        let (_dir, bundle) = capture();
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let path = change_capture(bundle.clone(), Change::TurnRight)
            .await
            .unwrap();
        assert!(stale_edit::supersede(&bundle, true));
        assert!(
            change_capture(bundle.clone(), Change::TurnLeft)
                .await
                .is_err()
        );
        assert_eq!(CanvasEdit::load(&bundle).quarter_turns, 1);
        let current = image::open(&path).unwrap().to_rgba8();
        output::write_edit(&current, &bundle).unwrap();
        change_capture(bundle.clone(), Change::TurnLeft)
            .await
            .unwrap();
        assert!(CanvasEdit::load(&bundle).is_identity());
        assert_eq!(
            image::open(path).unwrap().to_rgba8(),
            image::open(bundle.join("original.png")).unwrap().to_rgba8()
        );
    }

    #[tokio::test]
    async fn changes_keep_the_saved_canvas_source() {
        use super::super::output::{display_image, write_edit};
        use super::super::stale_edit;

        let (_dir, bundle) = capture();
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let previous = image::RgbaImage::new(40, 20);
        let path = write_edit(&previous, &bundle).unwrap();
        let source = bundle.join("flattened-1.png");
        CanvasEdit {
            base: Some("flattened-1.png".into()),
            crop: Some(IRect::new(4, 0, 32, 20)),
            ..Default::default()
        }
        .save(&bundle)
        .unwrap();
        let saved = CanvasEdit::load(&bundle);
        let project = std::fs::read(bundle.join(PROJECT_FILE)).unwrap();
        for change in [Change::TurnRight, Change::FlipHorizontal, Change::Scale(50)] {
            assert!(change_capture(bundle.clone(), change).await.is_err());
            assert_eq!(CanvasEdit::load(&bundle), saved);
            assert_eq!(std::fs::read(bundle.join(PROJECT_FILE)).unwrap(), project);
            assert_eq!(image::open(&path).unwrap().to_rgba8(), previous);
            std::fs::write(&source, b"invalid").unwrap();
        }

        let color = image::Rgba([0, 100, 0, 255]);
        image::RgbaImage::from_pixel(40, 20, color)
            .save(source)
            .unwrap();
        assert!(stale_edit::supersede(&bundle, true));
        assert!(
            change_capture(bundle.clone(), Change::TurnRight)
                .await
                .is_err()
        );
        assert!(display_image(&bundle).is_none());
        assert_eq!(CanvasEdit::load(&bundle), saved);
        let restored = crate::screenshot_output::render_bundle_unedited(bundle.clone())
            .await
            .unwrap();
        write_edit(&restored, &bundle).unwrap();
        for (change, size) in [
            (Change::TurnRight, (20, 32)),
            (Change::FlipHorizontal, (20, 32)),
            (Change::Scale(50), (10, 16)),
        ] {
            let path = change_capture(bundle.clone(), change).await.unwrap();
            let image = image::open(&path).unwrap().to_rgba8();
            assert_eq!(image.dimensions(), size);
            assert!(image.pixels().all(|pixel| *pixel == color));
            assert_eq!(display_image(&bundle), Some(path));
        }
    }

    /// The whole path on a real bundle: the image comes out turned, the
    /// original stays as it was, and an arrow drawn over the image's top-left
    /// corner ends up over its top-right corner.
    #[test]
    fn turning_a_capture_turns_its_image_and_its_annotations() {
        let (_dir, bundle) = capture();
        let mut project = crate::screenshot_output::capture_config();
        project.annotations.push(cap_project::Annotation {
            id: "a".into(),
            annotation_type: cap_project::AnnotationType::Rectangle,
            x: 0.,
            y: 0.,
            width: 4.,
            height: 2.,
            stroke_color: "#ff0000".into(),
            stroke_width: 1.,
            fill_color: "transparent".into(),
            opacity: 1.,
            rotation: 0.,
            text: None,
            mask_type: None,
            mask_level: None,
            points: None,
            style: None,
        });
        project.write(&bundle).unwrap();
        let original = std::fs::read(bundle.join("original.png")).unwrap();

        let _ = change_canvas(&bundle, Change::TurnRight).unwrap();

        assert_eq!(
            std::fs::read(bundle.join("original.png")).unwrap(),
            original
        );
        assert_eq!(CanvasEdit::load(&bundle).quarter_turns, 1);
        let source = crate::screenshot_editor::load_source(&bundle).unwrap();
        assert_eq!((source.width, source.height), (20, 40));
        let turned = &ProjectConfiguration::load(&bundle).unwrap().annotations[0];
        assert!((turned.x - 18.).abs() < 0.01, "{turned:?}");
        assert!(turned.y.abs() < 0.01, "{turned:?}");
        assert!((turned.width - 2.).abs() < 0.01 && (turned.height - 4.).abs() < 0.01);
    }
}
