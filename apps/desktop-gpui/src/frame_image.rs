//! Frame to image: the video editor's current frame as an image.
//!
//! The frame goes through the export's render loop at the size and frame
//! rate an export would use now ([`cap_export::still`]), so it has the same
//! background, cursor, zoom and camera as that export's frame. The image then
//! goes to the screenshot pieces: the clipboard, a capture in the library
//! (Recent, the image editor, pins) and text recognition.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use cap_export::ExporterBase;
use cap_project::{ProjectConfiguration, XY};
use gpui::{App, Task};
use image::RgbaImage;

use crate::i18n::tr;
use crate::screenshot_output::{self, CaptureInfo, FileFormat};
use crate::text_capture::Clip;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Edit,
    CopyText,
    Pin,
}

impl Action {
    const ALL: [Self; 4] = [Self::Copy, Self::Edit, Self::CopyText, Self::Pin];

    /// The menu's rows on this platform, in order. Text recognition and pins
    /// only exist on macOS and Windows.
    pub fn available() -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|action| action.supported())
            .collect()
    }

    fn supported(self) -> bool {
        match self {
            Self::Copy | Self::Edit => true,
            Self::CopyText => crate::text_capture::SUPPORTED,
            Self::Pin => crate::pinned_screenshots::SUPPORTED,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => tr::editor::window::frame_image::copy(),
            Self::Edit => tr::editor::window::frame_image::edit(),
            Self::CopyText => tr::editor::window::frame_image::copy_text(),
            Self::Pin => tr::editor::window::frame_image::pin(),
        }
    }

    /// The letter that runs it with ⇧⌘ (Ctrl+Shift elsewhere).
    fn key(self) -> &'static str {
        match self {
            Self::Copy => "c",
            Self::Edit => "e",
            Self::CopyText => "t",
            Self::Pin => "p",
        }
    }

    /// The action a keystroke runs: the letter with Shift and Cmd (Ctrl
    /// elsewhere), and nothing else held.
    pub fn for_keystroke(keystroke: &gpui::Keystroke) -> Option<Self> {
        let modifiers = keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") {
            modifiers.platform && !modifiers.control
        } else {
            modifiers.control && !modifiers.platform
        };
        if !primary || !modifiers.shift || modifiers.alt || modifiers.function {
            return None;
        }
        let key = keystroke.key.to_ascii_lowercase();
        Self::available()
            .into_iter()
            .find(|action| action.key() == key)
    }

    pub fn keys_hint(self) -> String {
        let letter = self.key().to_ascii_uppercase();
        if cfg!(target_os = "macos") {
            format!("⇧⌘{letter}")
        } else {
            format!("Ctrl+Shift+{letter}")
        }
    }
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Held while a frame is being rendered and handed on. Each render builds
/// its own decoders and GPU pipelines, so requests do not stack up.
pub struct Running(());

impl Running {
    pub fn start() -> Option<Self> {
        RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

/// What the export would render with right now; see
/// `EditorWindow::still_export_settings`.
#[derive(Clone)]
pub struct StillSettings {
    pub project: ProjectConfiguration,
    pub fps: u32,
    pub resolution_base: XY<u32>,
    pub force_ffmpeg_decoder: bool,
}

/// Renders the export frame shown at `time` seconds.
pub fn render(
    project_path: PathBuf,
    settings: StillSettings,
    time: f64,
    cx: &mut App,
) -> Task<anyhow::Result<RgbaImage>> {
    gpui_tokio::Tokio::spawn_result(cx, async move {
        let started = std::time::Instant::now();
        let StillSettings {
            project,
            fps,
            resolution_base,
            force_ffmpeg_decoder,
        } = settings;
        let base = ExporterBase::builder(project_path)
            .with_config(project)
            .with_force_ffmpeg_decoder(force_ffmpeg_decoder)
            .keep_playback_audio()
            .build_video_only()
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let frame = cap_export::still::frame_at(time, fps, base.total_frames(fps));
        let image = base
            .render_still(frame, fps, resolution_base)
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        tracing::info!(
            frame,
            fps,
            width = image.width(),
            height = image.height(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "frame to image rendered"
        );
        Ok(image)
    })
}

/// The frame as a lossless PNG marked sRGB, which the renderer's output is.
pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    screenshot_output::encode::encode(image, FileFormat::Png, 100, true)
}

/// Puts the frame on the clipboard: PNG, plus TIFF on macOS.
pub fn copy(image: RgbaImage, cx: &mut App) -> Task<Result<(), String>> {
    let copy = screenshot_output::clipboard::begin_copy();
    cx.spawn(async move |cx| {
        let png = cx
            .background_executor()
            .spawn(async move { encode_png(&image) })
            .await?;
        #[cfg(not(target_os = "macos"))]
        let png = cx
            .background_executor()
            .spawn(async move { crate::platform::prepare_clipboard_image(png) })
            .await?;
        if !screenshot_output::clipboard::is_latest(copy) {
            return Ok(());
        }
        cx.update(|cx| {
            #[cfg(target_os = "macos")]
            {
                let _ = cx;
                screenshot_output::clipboard::write_png_and_tiff(&png)
            }
            #[cfg(not(target_os = "macos"))]
            {
                crate::platform::write_clipboard_image(png, cx)
            }
        })
    })
}

/// The capture's name: the recording's name and where in it the frame is.
pub fn capture_name(recording: &str, time: f64) -> String {
    tr::editor::window::frame_image::capture_name(recording, timecode(time))
}

/// `m:ss`, or `h:mm:ss` from an hour on.
fn timecode(time: f64) -> String {
    let total = if time.is_finite() {
        time.max(0.0).floor() as u64
    } else {
        0
    };
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Writes the frame as a screenshot capture in `dir`, the shape the library,
/// Recent and the image editor read. Returns the capture's PNG. No
/// background preset is applied: the frame already has the video's look.
pub fn write_capture(dir: &Path, pretty_name: &str, image: &RgbaImage) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    let filename = crate::recording::project_bundle_filename(pretty_name);
    let filename = cap_utils::ensure_unique_filename(&filename, dir)?;
    let bundle = dir.join(filename);
    std::fs::create_dir(&bundle)
        .map_err(|error| format!("Could not create {}: {error}", bundle.display()))?;
    match write_bundle(&bundle, pretty_name, image) {
        Ok(png) => Ok(png),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&bundle);
            Err(error)
        }
    }
}

fn write_bundle(bundle: &Path, pretty_name: &str, image: &RgbaImage) -> Result<PathBuf, String> {
    let meta = cap_project::RecordingMeta {
        platform: Some(cap_project::Platform::default()),
        project_path: bundle.to_path_buf(),
        pretty_name: pretty_name.to_string(),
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
    };
    meta.save_for_project()
        .map_err(|error| format!("Could not save the capture details: {error}"))?;

    let mut config = ProjectConfiguration::default();
    config.background.source = cap_project::BackgroundSource::Color {
        value: [255, 255, 255],
        alpha: 0,
    };
    config.background.shadow = 0.0;
    config
        .write(bundle)
        .map_err(|error| format!("Could not save the capture settings: {error}"))?;

    let info = CaptureInfo {
        captured_at: Some(chrono::Local::now().fixed_offset().to_rfc3339()),
        scale: Some(1.0),
        srgb: true,
        ..CaptureInfo::default()
    };
    let info = serde_json::to_vec_pretty(&info).map_err(|error| error.to_string())?;
    std::fs::write(bundle.join(screenshot_output::CAPTURE_INFO_FILE), info)
        .map_err(|error| format!("Could not save the capture details: {error}"))?;

    let png = bundle.join("original.png");
    std::fs::write(&png, encode_png(image)?)
        .map_err(|error| format!("Could not write {}: {error}", png.display()))?;
    Ok(png)
}

/// A new capture is in the library: the lists that show captures pick it up.
pub fn capture_added(cx: &mut App) {
    crate::tray::refresh_previous(cx);
    let main = cx.global::<crate::app_windows::AppWindows>().main;
    main.update(cx, |view, window, cx| view.refresh_open_library(window, cx))
        .ok();
}

/// Reads the text in the frame with the text capture settings (language,
/// line breaks, links). `Ok(None)` when there is no text.
pub fn recognize(image: &RgbaImage) -> Result<Option<Clip>, String> {
    let dir = tempfile::Builder::new()
        .prefix("cap-frame-text")
        .tempdir()
        .map_err(|error| format!("Could not make a folder for the frame: {error}"))?;
    let path = dir.path().join("frame.png");
    std::fs::write(&path, encode_png(image)?)
        .map_err(|error| format!("Could not write the frame: {error}"))?;
    crate::text_capture::clip_from_file(&path)
}

/// What the editor says after Copy Text in Frame.
pub fn text_result(clip: &Clip) -> String {
    match clip {
        Clip::Link(_) | Clip::CodeLink(_) => tr::editor::window::frame_image::link_copied().into(),
        Clip::Text(text) => {
            tr::editor::window::frame_image::words_copied(text.split_whitespace().count())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keystroke(text: &str) -> gpui::Keystroke {
        gpui::Keystroke::parse(text).unwrap()
    }

    #[test]
    fn each_action_has_its_own_shortcut_and_plain_keys_do_nothing() {
        let primary = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        for action in Action::available() {
            let combo = format!("{primary}-shift-{}", action.key());
            assert_eq!(
                Action::for_keystroke(&keystroke(&combo)),
                Some(action),
                "{combo}"
            );
        }
        for text in ["c", "shift-c", "alt-shift-c", "e", "p", "t"] {
            assert_eq!(Action::for_keystroke(&keystroke(text)), None, "{text}");
        }
        // Copy and cut keep their own meaning without Shift.
        assert_eq!(
            Action::for_keystroke(&keystroke(&format!("{primary}-c"))),
            None
        );
        assert_eq!(
            Action::for_keystroke(&keystroke(&format!("{primary}-alt-shift-c"))),
            None
        );
    }

    #[test]
    fn copy_and_edit_are_offered_everywhere() {
        let available = Action::available();
        assert_eq!(&available[..2], &[Action::Copy, Action::Edit]);
        assert_eq!(
            available.contains(&Action::CopyText),
            crate::text_capture::SUPPORTED
        );
        assert_eq!(
            available.contains(&Action::Pin),
            crate::pinned_screenshots::SUPPORTED
        );
    }

    #[test]
    fn one_frame_at_a_time() {
        let first = Running::start().expect("nothing is running yet");
        assert!(Running::start().is_none());
        drop(first);
        assert!(Running::start().is_some());
    }

    #[test]
    fn timecodes_read_like_the_player() {
        assert_eq!(timecode(0.0), "0:00");
        assert_eq!(timecode(12.9), "0:12");
        assert_eq!(timecode(65.0), "1:05");
        assert_eq!(timecode(3600.0 + 62.0), "1:01:02");
        assert_eq!(timecode(-3.0), "0:00");
        assert_eq!(timecode(f64::NAN), "0:00");
    }

    #[test]
    fn a_frame_becomes_a_capture_the_library_lists_with_its_pixels_intact() {
        let dir = tempfile::tempdir().unwrap();
        let mut image = RgbaImage::from_pixel(32, 18, image::Rgba([12, 200, 99, 255]));
        image.put_pixel(3, 4, image::Rgba([250, 1, 2, 255]));

        let png = write_capture(dir.path(), "Demo: take 2 (0:12)", &image).unwrap();
        assert_eq!(png.file_name().unwrap(), "original.png");
        let bundle = png.parent().unwrap();
        assert_eq!(bundle.extension().unwrap(), "cap");

        let bytes = std::fs::read(&png).unwrap();
        // Marked sRGB, right after IHDR.
        assert_eq!(&bytes[37..41], b"sRGB");
        let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(decoded.as_raw(), image.as_raw());

        let info = CaptureInfo::load(bundle);
        assert!(info.srgb);
        assert_eq!(info.scale(), 1.0);

        let listed = crate::library::list_screenshots_in(dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].pretty_name, "Demo: take 2 (0:12)");
        assert_eq!(listed[0].path, png);

        // A second frame with the same name gets its own capture.
        let again = write_capture(dir.path(), "Demo: take 2 (0:12)", &image).unwrap();
        assert_ne!(again, png);
        assert_eq!(crate::library::list_screenshots_in(dir.path()).len(), 2);
    }

    #[test]
    fn translucent_frames_keep_their_alpha() {
        let image = RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 128]));
        let png = encode_png(&image).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(decoded.as_raw(), image.as_raw());
    }

    #[test]
    fn the_text_result_counts_words() {
        assert_eq!(
            text_result(&Clip::Text("let x = 1;\nprint(x)".into())),
            "Copied 5 words"
        );
        assert_eq!(text_result(&Clip::Text("Hello".into())), "Copied 1 word");
        assert_eq!(
            text_result(&Clip::Link("https://cap.so".into())),
            "Copied the link"
        );
    }
}
