use crate::{EditorInstance, editor::RendererTransitionInput};
use cap_project::{ProjectConfiguration, XY};
use cap_rendering::{
    PrecomputedCursorTimeline, ProjectUniforms, RenderedFrame, ZoomTransformTimeline,
};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

const THUMBNAIL_SIZE: XY<u32> = XY { x: 640, y: 640 };
const THUMBNAIL_FPS: u32 = 30;
static THUMBNAIL_RENDER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static THUMBNAIL_SIGNATURE_CACHE: LazyLock<Mutex<Vec<CachedThumbnailSignature>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
const THUMBNAIL_SIGNATURE_CACHE_CAPACITY: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
struct ConfigFileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed_seconds: i64,
    #[cfg(unix)]
    changed_nanoseconds: i64,
}

fn config_file_stamp(metadata: &std::fs::Metadata) -> ConfigFileStamp {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    ConfigFileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
        #[cfg(unix)]
        changed_seconds: metadata.ctime(),
        #[cfg(unix)]
        changed_nanoseconds: metadata.ctime_nsec(),
    }
}

struct CachedThumbnailSignature {
    config_path: PathBuf,
    stamp: ConfigFileStamp,
    fingerprint: u128,
    signature: Arc<[u8]>,
}

fn config_fingerprint(bytes: &[u8]) -> u128 {
    let mut first = DefaultHasher::new();
    let mut second = DefaultHasher::new();
    0x9e37_79b9_7f4a_7c15_u64.hash(&mut second);
    bytes.len().hash(&mut first);
    bytes.len().hash(&mut second);
    for chunk in bytes.chunks(64 * 1024) {
        first.write(chunk);
        second.write(chunk);
    }
    (u128::from(first.finish()) << 64) | u128::from(second.finish())
}

fn cached_signature_by_stamp(config_path: &Path, stamp: ConfigFileStamp) -> Option<Arc<[u8]>> {
    let cache = THUMBNAIL_SIGNATURE_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .iter()
        .find(|entry| entry.config_path == config_path && entry.stamp == stamp)
        .map(|entry| Arc::clone(&entry.signature))
}

fn cached_signature_by_fingerprint(config_path: &Path, fingerprint: u128) -> Option<Arc<[u8]>> {
    let cache = THUMBNAIL_SIGNATURE_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .iter()
        .find(|entry| entry.config_path == config_path && entry.fingerprint == fingerprint)
        .map(|entry| Arc::clone(&entry.signature))
}

#[cfg(test)]
pub(crate) fn clear_signature_cache() {
    THUMBNAIL_SIGNATURE_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

fn store_signature(
    config_path: PathBuf,
    stamp: ConfigFileStamp,
    fingerprint: u128,
    signature: Arc<[u8]>,
) {
    let mut cache = THUMBNAIL_SIGNATURE_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|entry| entry.config_path != config_path);
    if cache.len() >= THUMBNAIL_SIGNATURE_CACHE_CAPACITY {
        cache.remove(0);
    }
    cache.push(CachedThumbnailSignature {
        config_path,
        stamp,
        fingerprint,
        signature,
    });
}

struct RawConfigRead {
    bytes: Vec<u8>,
    fingerprint: u128,
    stable_stamp: Option<ConfigFileStamp>,
}

fn read_config_with_stamp(
    config_path: &Path,
    stamp_before: ConfigFileStamp,
) -> Result<RawConfigRead, String> {
    let bytes = std::fs::read(config_path).map_err(|e| e.to_string())?;
    let metadata_after = std::fs::metadata(config_path).map_err(|e| e.to_string())?;
    let stamp_after = config_file_stamp(&metadata_after);
    Ok(RawConfigRead {
        fingerprint: config_fingerprint(&bytes),
        stable_stamp: (stamp_after == stamp_before).then_some(stamp_before),
        bytes,
    })
}

fn read_thumbnail_signature(project_path: &Path) -> Result<Arc<[u8]>, String> {
    let config_path = project_path.join("project-config.json");
    let metadata = std::fs::metadata(&config_path).map_err(|e| e.to_string())?;
    let stamp = config_file_stamp(&metadata);
    if let Some(signature) = cached_signature_by_stamp(&config_path, stamp) {
        return Ok(signature);
    }
    let raw = read_config_with_stamp(&config_path, stamp)?;
    if let Some(signature) = cached_signature_by_fingerprint(&config_path, raw.fingerprint) {
        if let Some(stable_stamp) = raw.stable_stamp {
            store_signature(
                config_path,
                stable_stamp,
                raw.fingerprint,
                Arc::clone(&signature),
            );
        }
        return Ok(signature);
    }
    let mut project = ProjectConfiguration::load_from_bytes(project_path, &raw.bytes)
        .map_err(|e| e.to_string())?;
    let signature: Arc<[u8]> = thumbnail_signature(&mut project)
        .map_err(|e| e.to_string())?
        .into();
    if let Some(stable_stamp) = raw.stable_stamp {
        store_signature(
            config_path,
            stable_stamp,
            raw.fingerprint,
            Arc::clone(&signature),
        );
    }
    Ok(signature)
}

impl EditorInstance {
    pub(super) async fn refresh_thumbnail(&self) -> Result<bool, String> {
        let _permit = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            THUMBNAIL_RENDER.acquire(),
        )
        .await
        .map_err(|_| "Thumbnail renderer is busy".to_string())?
        .map_err(|e| e.to_string())?;
        let pending = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.render_pending_thumbnail(),
        )
        .await
        .map_err(|_| "Recording thumbnail render timed out".to_string())??;
        let Some((signature, source, frame)) = pending else {
            return Ok(false);
        };
        let project_path = self.project_path.clone();
        tokio::task::spawn_blocking(move || {
            save_thumbnail_with_source(&project_path, &signature, &source, &frame)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn render_pending_thumbnail(
        &self,
    ) -> Result<Option<(Arc<[u8]>, Vec<u8>, RenderedFrame)>, String> {
        let project_path = self.project_path.clone();
        let pending = tokio::task::spawn_blocking(move || {
            let config_path = project_path.join("project-config.json");
            let metadata = std::fs::metadata(&config_path).map_err(|e| e.to_string())?;
            let stamp = config_file_stamp(&metadata);
            let mut cached = cached_signature_by_stamp(&config_path, stamp);
            let mut cached_by_content = false;
            let mut raw = None;
            if cached.is_none() {
                let read = read_config_with_stamp(&config_path, stamp)?;
                if let Some(signature) =
                    cached_signature_by_fingerprint(&config_path, read.fingerprint)
                {
                    if let Some(stable_stamp) = read.stable_stamp {
                        store_signature(
                            config_path.clone(),
                            stable_stamp,
                            read.fingerprint,
                            Arc::clone(&signature),
                        );
                    }
                    cached = Some(signature);
                    cached_by_content = true;
                }
                raw = Some(read);
            }
            let screenshots = project_path.join("screenshots");
            let thumbnail_current = |signature: &[u8]| {
                screenshots.join("preview.jpg").is_file()
                    && std::fs::read(screenshots.join("preview-config.json"))
                        .ok()
                        .as_ref()
                        .is_some_and(|saved| saved.as_slice() == signature)
            };
            if let Some(signature) = &cached
                && thumbnail_current(signature)
            {
                return Ok::<_, String>(None);
            }
            let raw = match raw {
                Some(raw) => raw,
                None => read_config_with_stamp(&config_path, stamp)?,
            };
            let RawConfigRead {
                bytes,
                fingerprint,
                stable_stamp,
            } = raw;
            let (mut project, source) =
                ProjectConfiguration::load_from_bytes_with_source(&project_path, bytes)
                    .map_err(|e| e.to_string())?;
            let signature = if cached_by_content && let Some(signature) = cached {
                signature
            } else {
                let signature: Arc<[u8]> = thumbnail_signature(&mut project)
                    .map_err(|e| e.to_string())?
                    .into();
                if let Some(stable_stamp) = stable_stamp {
                    store_signature(
                        config_path,
                        stable_stamp,
                        fingerprint,
                        Arc::clone(&signature),
                    );
                }
                signature
            };
            if thumbnail_current(&signature) {
                return Ok(None);
            }
            Ok(Some((project, signature, source)))
        })
        .await
        .map_err(|e| e.to_string())??;
        let Some((project, signature, source)) = pending else {
            return Ok(None);
        };
        let project = Arc::new(project);
        let (source_time, segment) = project
            .get_segment_time(0.0)
            .ok_or("No first frame in the edited timeline")?;
        let media = self
            .segment_medias
            .get(segment.recording_clip as usize)
            .ok_or("First thumbnail clip is unavailable")?;
        let offsets = project
            .clips
            .iter()
            .find(|clip| clip.index == segment.recording_clip)
            .map(|clip| clip.offsets)
            .unwrap_or_default();
        let frames = media
            .decoders
            .get_frames_initial(source_time as f32, project.requires_camera(), true, offsets)
            .await
            .ok_or("Could not decode the first thumbnail frame")?;
        let duration = project
            .timeline
            .as_ref()
            .map(|timeline| timeline.duration())
            .unwrap_or(0.0);
        let mut zoom = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &media.cursor,
            duration,
            self.render_constants.options.screen_size,
            self.render_constants
                .options
                .camera_size
                .filter(|_| media.decoders.has_camera()),
            segment.recording_clip,
        );
        zoom.ensure_precomputed_until(1.0 / THUMBNAIL_FPS as f32);
        let cursor_timeline = media
            .cursor_timelines
            .cached(&media.hover_changes, &project.cursor)
            .unwrap_or_else(|| {
                Arc::new(
                    if thumbnail_uses_windowed_cursor(&project, frames.recording_time) {
                        PrecomputedCursorTimeline::from_project_until(
                            &media.cursor,
                            &media.hover_changes.times_ms(),
                            &project,
                            frames.recording_time.max(0.0),
                        )
                    } else {
                        PrecomputedCursorTimeline::from_project(
                            &media.cursor,
                            &media.hover_changes.times_ms(),
                            &project,
                        )
                    },
                )
            });
        let uniforms = ProjectUniforms::new_with_precomputed_cursor(
            &self.render_constants,
            &project,
            0,
            THUMBNAIL_FPS,
            THUMBNAIL_SIZE,
            &media.cursor,
            &frames,
            duration,
            &zoom,
            &cursor_timeline,
        );
        let frame = self
            .renderer
            .render_thumbnail(RendererTransitionInput {
                segment_frames: frames,
                uniforms,
                cursor: media.cursor.clone(),
            })
            .await?;
        Ok(Some((signature, source, frame)))
    }
}

/// The project as the thumbnail sees it. Markers never change a frame, so
/// they are left out and editing them keeps the saved thumbnail. A project
/// without markers serializes exactly as it did before markers existed, so
/// saved signatures stay valid.
pub fn thumbnail_signature(project: &mut ProjectConfiguration) -> serde_json::Result<Vec<u8>> {
    let markers = std::mem::take(&mut project.markers);
    let signature = serde_json::to_vec(project);
    project.markers = markers;
    signature
}

fn project_matches(project_path: &Path, signature: &[u8], source: &[u8]) -> Result<bool, String> {
    let config_path = project_path.join("project-config.json");
    if std::fs::read(&config_path).ok().as_deref() == Some(source) {
        return Ok(true);
    }
    Ok(&*read_thumbnail_signature(project_path)? == signature)
}

pub fn thumbnail_signature_for_project(project_path: &Path) -> Result<Arc<[u8]>, String> {
    read_thumbnail_signature(project_path)
}

#[cfg(test)]
fn save_thumbnail(
    project_path: &Path,
    signature: &[u8],
    frame: &RenderedFrame,
) -> Result<bool, String> {
    let (mut current, source) =
        ProjectConfiguration::load_with_source(project_path).map_err(|e| e.to_string())?;
    if thumbnail_signature(&mut current).map_err(|e| e.to_string())? != signature {
        return Ok(false);
    }
    save_thumbnail_with_source(project_path, signature, &source, frame)
}

fn save_thumbnail_with_source(
    project_path: &Path,
    signature: &[u8],
    source: &[u8],
    frame: &RenderedFrame,
) -> Result<bool, String> {
    if !project_matches(project_path, signature, source)? {
        return Ok(false);
    }
    let width = frame.width as usize;
    let height = frame.height as usize;
    let stride = frame.padded_bytes_per_row as usize;
    if width == 0
        || height == 0
        || width > 640
        || height > 640
        || stride < width * 4
        || frame.data.len() < stride * height
    {
        return Err("Invalid recording thumbnail dimensions".into());
    }
    let mut rgb = Vec::with_capacity(width * height * 3);
    for row in frame.data.chunks_exact(stride).take(height) {
        for pixel in row[..width * 4].chunks(4) {
            rgb.extend_from_slice(&pixel[..3]);
        }
    }
    let screenshots = project_path.join("screenshots");
    if !screenshots.is_dir() {
        std::fs::create_dir(&screenshots).map_err(|e| e.to_string())?;
    }
    let mut image = tempfile::NamedTempFile::new_in(&screenshots).map_err(|e| e.to_string())?;
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut image, 75)
        .encode(
            &rgb,
            frame.width,
            frame.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    let mut config = tempfile::NamedTempFile::new_in(&screenshots).map_err(|e| e.to_string())?;
    config.write_all(signature).map_err(|e| e.to_string())?;
    if !project_matches(project_path, signature, source)? {
        return Ok(false);
    }
    image
        .persist(screenshots.join("preview.jpg"))
        .map_err(|e| e.to_string())?;
    config
        .persist(screenshots.join("preview-config.json"))
        .map_err(|e| e.to_string())?;
    Ok(true)
}

fn thumbnail_uses_windowed_cursor(project: &ProjectConfiguration, recording_time: f32) -> bool {
    // Trailing follow plans against upcoming anchors, so a non-zero recording
    // time (trimmed or offset first frame) needs the full timeline horizon.
    project.cursor.follow != cap_project::CursorFollow::Trailing || recording_time <= 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, Vec<u8>) {
        let root = tempfile::tempdir().unwrap();
        ProjectConfiguration::default().write(root.path()).unwrap();
        let project = ProjectConfiguration::load(root.path()).unwrap();
        (root, serde_json::to_vec(&project).unwrap())
    }

    fn frame() -> RenderedFrame {
        let mut data = vec![0; 256 * 8];
        for row in data.chunks_exact_mut(256) {
            for pixel in row[..16 * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[220, 40, 20, 255]);
            }
        }
        RenderedFrame {
            data: Arc::new(data),
            width: 16,
            height: 8,
            padded_bytes_per_row: 256,
            frame_number: 0,
            target_time_ns: 0,
        }
    }

    #[test]
    fn saves_padded_rgba_without_replacing_the_original_capture() {
        let (root, signature) = project();
        let screenshots = root.path().join("screenshots");
        std::fs::create_dir(&screenshots).unwrap();
        let original = screenshots.join("display.jpg");
        std::fs::write(&original, b"original capture").unwrap();
        assert!(save_thumbnail(root.path(), &signature, &frame()).unwrap());
        let image = image::open(screenshots.join("preview.jpg"))
            .unwrap()
            .into_rgb8();
        assert_eq!(image.dimensions(), (16, 8));
        let pixel = image.get_pixel(8, 4).0;
        assert!(pixel[0] > 210 && pixel[1] < 50 && pixel[2] < 30);
        assert_eq!(std::fs::read(original).unwrap(), b"original capture");
        assert_eq!(
            std::fs::read(screenshots.join("preview-config.json")).unwrap(),
            signature
        );
        assert_eq!(std::fs::read_dir(screenshots).unwrap().count(), 3);
    }

    #[test]
    fn superseded_edits_cannot_publish_an_old_thumbnail() {
        let (root, signature) = project();
        let mut changed = ProjectConfiguration::load(root.path()).unwrap();
        changed.background.padding = 42.0;
        changed.write(root.path()).unwrap();
        assert!(!save_thumbnail(root.path(), &signature, &frame()).unwrap());
        assert!(!root.path().join("screenshots").exists());
    }

    #[test]
    fn invalid_frames_preserve_an_existing_thumbnail() {
        let (root, signature) = project();
        assert!(save_thumbnail(root.path(), &signature, &frame()).unwrap());
        let path = root.path().join("screenshots/preview.jpg");
        let before = std::fs::read(&path).unwrap();
        let mut invalid = frame();
        invalid.data = Arc::new(vec![0; 4]);
        assert!(save_thumbnail(root.path(), &signature, &invalid).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn markers_neither_block_nor_invalidate_a_thumbnail() {
        let root = tempfile::tempdir().unwrap();
        let mut project = ProjectConfiguration {
            markers: vec![cap_project::TimelineMarker::new(0, 1.5)],
            ..ProjectConfiguration::default()
        };
        project.write(root.path()).unwrap();
        let mut loaded = ProjectConfiguration::load(root.path()).unwrap();
        let signature = thumbnail_signature(&mut loaded).unwrap();
        assert_eq!(loaded.markers.len(), 1);
        assert!(save_thumbnail(root.path(), &signature, &frame()).unwrap());

        project
            .markers
            .push(cap_project::TimelineMarker::new(0, 3.0));
        project.write(root.path()).unwrap();
        assert!(save_thumbnail(root.path(), &signature, &frame()).unwrap());

        project.markers.clear();
        let unmarked = serde_json::to_vec(&project).unwrap();
        assert_eq!(thumbnail_signature(&mut project).unwrap(), unmarked);
    }

    #[test]
    fn snapshot_validation_skips_reparse_until_the_project_changes() {
        let (root, signature) = project();
        let (mut loaded, source) = ProjectConfiguration::load_with_source(root.path()).unwrap();
        assert_eq!(thumbnail_signature(&mut loaded).unwrap(), signature);
        assert!(project_matches(root.path(), &signature, &source).unwrap());
        assert!(save_thumbnail_with_source(root.path(), &signature, &source, &frame()).unwrap());
        assert_eq!(
            std::fs::read(root.path().join("screenshots/preview-config.json")).unwrap(),
            signature
        );

        let mut changed = ProjectConfiguration::load(root.path()).unwrap();
        changed.background.padding = 42.0;
        changed.write(root.path()).unwrap();
        assert!(!project_matches(root.path(), &signature, &source).unwrap());
        assert!(!save_thumbnail_with_source(root.path(), &signature, &source, &frame()).unwrap());
    }

    #[test]
    fn marker_only_edits_after_the_snapshot_still_publish() {
        let root = tempfile::tempdir().unwrap();
        let mut project = ProjectConfiguration {
            markers: vec![cap_project::TimelineMarker::new(0, 1.5)],
            ..ProjectConfiguration::default()
        };
        project.write(root.path()).unwrap();
        let (mut loaded, source) = ProjectConfiguration::load_with_source(root.path()).unwrap();
        let signature = thumbnail_signature(&mut loaded).unwrap();
        project
            .markers
            .push(cap_project::TimelineMarker::new(0, 3.0));
        project.write(root.path()).unwrap();
        assert!(save_thumbnail_with_source(root.path(), &signature, &source, &frame()).unwrap());
        assert_eq!(
            std::fs::read(root.path().join("screenshots/preview-config.json")).unwrap(),
            signature
        );
    }

    #[test]
    fn snapshot_validation_does_not_recreate_deleted_projects() {
        let (root, signature) = project();
        let missing = root.path().join("deleted.cap");
        assert!(project_matches(&missing, &signature, &signature).is_err());
        assert!(!missing.exists());
    }

    #[test]
    fn cached_signatures_match_direct_serialization_and_track_external_edits() {
        let (root, _) = project();
        let direct = |mut loaded: ProjectConfiguration| thumbnail_signature(&mut loaded).unwrap();
        let first = thumbnail_signature_for_project(root.path()).unwrap();
        assert_eq!(
            first.as_ref(),
            direct(ProjectConfiguration::load(root.path()).unwrap()).as_slice()
        );

        let mut edited = ProjectConfiguration::load(root.path()).unwrap();
        edited.background.padding = 42.0;
        std::fs::write(
            root.path().join("project-config.json"),
            serde_json::to_vec(&edited).unwrap(),
        )
        .unwrap();
        let second = thumbnail_signature_for_project(root.path()).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            second.as_ref(),
            direct(ProjectConfiguration::load(root.path()).unwrap()).as_slice()
        );

        edited.markers = vec![cap_project::TimelineMarker::new(0, 3.0)];
        edited.write(root.path()).unwrap();
        let with_markers = thumbnail_signature_for_project(root.path()).unwrap();
        assert_eq!(second, with_markers);
    }

    #[test]
    fn deleted_projects_are_not_recreated() {
        let (root, signature) = project();
        let missing = root.path().join("deleted.cap");
        assert!(save_thumbnail(&missing, &signature, &frame()).is_err());
        assert!(!missing.exists());
    }

    #[tokio::test]
    #[ignore = "Requires CAP_THUMBNAIL_TEST_PROJECT pointing to the synthetic red then blue video fixture and a GPU"]
    async fn native_thumbnail_tracks_edits_and_reuses_unchanged_projects() {
        let source = std::path::PathBuf::from(std::env::var("CAP_THUMBNAIL_TEST_PROJECT").unwrap());
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().to_path_buf();
        std::fs::create_dir(path.join("content")).unwrap();
        std::fs::copy(
            source.join("content/display.mp4"),
            path.join("content/display.mp4"),
        )
        .unwrap();
        std::fs::write(path.join("recording-meta.json"), serde_json::to_vec(&serde_json::json!({
            "platform": "MacOS",
            "pretty_name": "Thumbnail verification",
            "segments": [{"display": {"path": "content/display.mp4", "fps": 30, "start_time": 0}}],
            "status": {"status": "Complete"}
        })).unwrap()).unwrap();
        ffmpeg::init().unwrap();
        for format in [
            crate::EditorFrameFormat::Rgba,
            #[cfg(target_os = "macos")]
            crate::EditorFrameFormat::BgraSurface,
        ] {
            let mut project = ProjectConfiguration::default();
            project.background.source = cap_project::BackgroundSource::Color {
                value: [20, 200, 40],
                alpha: 255,
            };
            project.write(&path).unwrap();
            let (frames, mut rendered) = tokio::sync::mpsc::unbounded_channel();
            let editor = EditorInstance::new_with_frame_format(
                path.clone(),
                |_| {},
                Box::new(move |_, _| {
                    let _ = frames.send(());
                }),
                None,
                format,
            )
            .await
            .unwrap();
            editor
                .preview_tx
                .send(Some((0, 30, THUMBNAIL_SIZE)))
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(20), rendered.recv())
                .await
                .unwrap()
                .unwrap();
            let start = std::time::Instant::now();
            assert!(editor.refresh_thumbnail().await.unwrap());
            let image_path = path.join("screenshots/preview.jpg");
            let first = std::fs::read(&image_path).unwrap();
            println!(
                "initial thumbnail: {:?}, {} bytes",
                start.elapsed(),
                first.len()
            );
            let before = std::fs::metadata(&image_path).unwrap().modified().unwrap();
            assert!(!editor.refresh_thumbnail().await.unwrap());
            assert_eq!(
                std::fs::metadata(&image_path).unwrap().modified().unwrap(),
                before
            );
            project = ProjectConfiguration::load(&path).unwrap();
            let first_clip = &mut project.timeline.as_mut().unwrap().segments[0];
            first_clip.start = 1.2;
            first_clip.end = 1.9;
            project.write(&path).unwrap();
            let start = std::time::Instant::now();
            assert!(editor.dispose_with_thumbnail().await);
            let image = image::open(&image_path).unwrap().into_rgb8();
            let pixel = image.get_pixel(image.width() / 2, image.height() / 2).0;
            assert!(
                pixel[2] > 180 && pixel[0] < 80,
                "trimmed first frame must be blue: {pixel:?}"
            );
            assert!(image.width() <= 640 && image.height() <= 640);
            assert_ne!(std::fs::read(&image_path).unwrap(), first);
            println!(
                "close and trimmed thumbnail: {:?}, {}x{}, {} bytes",
                start.elapsed(),
                image.width(),
                image.height(),
                std::fs::metadata(image_path).unwrap().len()
            );
        }
    }
    #[test]
    fn trailing_follow_with_a_trimmed_first_clip_uses_full_cursor_timeline() {
        let mut project = ProjectConfiguration::default();
        project.cursor.follow = cap_project::CursorFollow::Trailing;
        assert!(thumbnail_uses_windowed_cursor(&project, 0.0));
        assert!(!thumbnail_uses_windowed_cursor(&project, 1.2));
        project.cursor.follow = cap_project::CursorFollow::OnPointer;
        assert!(thumbnail_uses_windowed_cursor(&project, 1.2));
    }
}
