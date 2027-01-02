use std::{
    collections::HashSet,
    fs,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

use cap_project::{BackgroundSource, ProjectConfiguration};
use clap::Args;
use image::ImageDecoder;
use serde_json::{Value, json};

use crate::{OutputFormat, finish_json, resolve_format, write_json};

#[derive(Args)]
pub struct AssetArgs {
    project_path: PathBuf,
    #[arg(help = "Local image or audio file to copy into this Studio project")]
    source_path: PathBuf,
    #[arg(long, value_parser = ["image", "audio"], help = "Require this media type")]
    kind: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
}

impl AssetArgs {
    pub fn run(self, json: bool) -> Result<(), String> {
        let result = import(&self.project_path, &self.source_path, self.kind.as_deref());
        finish_json(
            resolve_format(json, self.format),
            result.and_then(|value| write_json(&value)),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image,
    Audio,
}

impl Kind {
    fn from_path(path: &Path) -> Result<(Self, String), String> {
        let suffix = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let kind = match suffix.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" => Self::Image,
            "mp3" | "wav" | "m4a" | "ogg" | "flac" | "aac" => Self::Audio,
            _ => {
                return Err(
                    "Use a PNG, JPEG, WebP, GIF, BMP, MP3, WAV, M4A, OGG, FLAC or AAC file".into(),
                );
            }
        };
        Ok((kind, suffix))
    }

    fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
        }
    }

    fn limit(self) -> u64 {
        match self {
            Self::Image => 64 * 1024 * 1024,
            Self::Audio => 512 * 1024 * 1024,
        }
    }

    fn check_size(self, path: &Path) -> Result<u64, String> {
        let metadata =
            fs::metadata(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > self.limit() {
            return Err(format!(
                "Expected a non-empty {} file up to {} MiB",
                self.name(),
                self.limit() / 1024 / 1024
            ));
        }
        Ok(metadata.len())
    }

    fn probe(self, path: &Path) -> Result<Value, String> {
        match self {
            Self::Image => probe_image(path),
            Self::Audio => probe_audio(path),
        }
        .map_err(|e| format!("Invalid {} {}: {e}", self.name(), path.display()))
    }
}

fn probe_image(path: &Path) -> Result<Value, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut reader = image::ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    if reader.format() != image::ImageFormat::from_path(path).ok() {
        return Err("File contents do not match the image extension".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > 64 * 1024 * 1024
        || decoder.total_bytes() > 256 * 1024 * 1024
    {
        return Err("Image exceeds Cap's pixel or memory limit".into());
    }
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut decoded = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    decoded.apply_orientation(orientation);
    Ok(json!({"width":decoded.width(),"height":decoded.height()}))
}

fn probe_audio(path: &Path) -> Result<Value, String> {
    path.to_str().ok_or("Audio path must be valid UTF-8")?;
    let mut options = ffmpeg::Dictionary::new();
    options.set("protocol_whitelist", "file");
    options.set(
        "format_whitelist",
        "mp3,wav,mov,mp4,m4a,3gp,3g2,mj2,ogg,flac,aac",
    );
    let mut input =
        ffmpeg::format::input_with_dictionary(path, options).map_err(|e| e.to_string())?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .ok_or("No audio stream")?;
    let index = stream.index();
    let duration = if stream.duration() > 0 {
        stream.duration() as f64 * f64::from(stream.time_base())
    } else {
        input.duration() as f64 / 1_000_000.0
    };
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Audio duration is unavailable".into());
    }
    let mut decoder = ffmpeg::codec::Context::from_parameters(stream.parameters())
        .and_then(|context| context.decoder().audio())
        .map_err(|e| e.to_string())?;
    for (stream, _, packet) in cap_enc_ffmpeg::remux::Packets::of(&mut input).take(256) {
        if stream != index {
            continue;
        }
        decoder.send_packet(&packet).map_err(|e| e.to_string())?;
        let mut frame = ffmpeg::frame::Audio::empty();
        if decoder.receive_frame(&mut frame).is_ok() && frame.samples() > 0 {
            return Ok(
                json!({"durationSeconds":duration,"sampleRate":frame.rate(),"channels":frame.channels()}),
            );
        }
    }
    Err("No decodable audio samples".into())
}

fn destination(project: &Path, directory: &str) -> Result<PathBuf, String> {
    let mut current = project.to_path_buf();
    for component in directory.split('/') {
        current.push(component);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Cannot create {}: {e}", current.display())),
        }
        let metadata = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
        if !metadata.is_dir() || current.canonicalize().map_err(|e| e.to_string())? != current {
            return Err(format!(
                "Expected a real directory at {}",
                current.display()
            ));
        }
    }
    Ok(current)
}

pub(crate) fn import(project: &Path, source: &Path, kind: Option<&str>) -> Result<Value, String> {
    let project = project
        .canonicalize()
        .map_err(|e| format!("Cannot open project: {e}"))?;
    crate::edit::load_meta(&project)?;
    let (media, extension) = Kind::from_path(source)?;
    if kind.is_some_and(|kind| kind != media.name()) {
        return Err("The requested kind does not match the file extension".into());
    }
    let size = media.check_size(source)?;
    let input = fs::File::open(source).map_err(|e| e.to_string())?;
    let mut staged = tempfile::Builder::new()
        .prefix(".import-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(&project)
        .map_err(|e| format!("Cannot stage the asset: {e}"))?;
    let bytes = io::copy(&mut input.take(media.limit() + 1), &mut staged)
        .map_err(|e| format!("Cannot copy asset: {e}"))?;
    if bytes != size {
        return Err("The asset changed size during import".into());
    }
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    let mut result = media.probe(staged.path())?;
    let directory = match media {
        Kind::Image => "content/images",
        Kind::Audio => "assets/audio",
    };
    let name = format!("{}.{extension}", uuid::Uuid::new_v4());
    let path = destination(&project, directory)?.join(&name);
    staged
        .persist_noclobber(&path)
        .map_err(|e| format!("Cannot save the asset: {e}"))?;
    result["path"] = json!(format!("{directory}/{name}"));
    result["name"] = json!(source.file_stem().unwrap_or_default().to_string_lossy());
    result["bytes"] = json!(bytes);
    result["kind"] = json!(media.name());
    Ok(result)
}

fn validate_file(project: &Path, path: &str, kind: Kind, new: bool) -> Result<Value, String> {
    let resolved = project.join(path);
    if Kind::from_path(&resolved)?.0 != kind {
        return Err(format!("Expected {} at {path}", kind.name()));
    }
    if new {
        kind.check_size(&resolved)?;
    }
    let resolved = resolved.canonicalize().map_err(|e| e.to_string())?;
    if !Path::new(path).is_absolute() && !resolved.starts_with(project) {
        return Err(format!("Relative path escapes the project: {path}"));
    }
    kind.probe(&resolved)
}

fn backgrounds(config: &mut ProjectConfiguration) -> impl Iterator<Item = &mut BackgroundSource> {
    std::iter::once(&mut config.background.source).chain(
        config
            .timeline
            .iter_mut()
            .flat_map(|timeline| &mut timeline.style_segments)
            .filter_map(|style| {
                style
                    .overrides
                    .background
                    .as_mut()
                    .map(|background| &mut background.source)
            }),
    )
}

pub(crate) fn validate_changes(
    project: &Path,
    before: &ProjectConfiguration,
    after: &mut ProjectConfiguration,
) -> Result<(), String> {
    let project = project.canonicalize().map_err(|e| e.to_string())?;
    if before.camera_picture != after.camera_picture
        && let Some(path) = &after.camera_picture
    {
        if !Path::new(path)
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            return Err("Camera picture must be a relative path inside the project".into());
        }
        validate_file(&project, path, Kind::Image, true)?;
    }
    let original = before.timeline.as_ref().ok_or("Missing timeline")?;
    let timeline = after.timeline.as_mut().ok_or("Missing timeline")?;
    let mut images = original
        .image_segments
        .iter()
        .map(|s| s.path.as_str())
        .collect::<HashSet<_>>();
    for image in &timeline.image_segments {
        if image.size.x <= 0.0 || image.size.y <= 0.0 || !(0.0..=1.0).contains(&image.opacity) {
            return Err("Image overlays need positive dimensions and opacity from 0 to 1".into());
        }
        if images.insert(&image.path) {
            validate_file(&project, &image.path, Kind::Image, true)?;
        }
    }
    for clip in &mut timeline.audio_segments {
        let mut same_path = original
            .audio_segments
            .iter()
            .filter(|s| s.path == clip.path)
            .peekable();
        let new = same_path.peek().is_none();
        let unchanged = same_path.any(|s| {
            s.duration == clip.duration
                && (clip.duration.is_some() || s.trim_start == clip.trim_start)
        });
        if !unchanged {
            let info = validate_file(&project, &clip.path, Kind::Audio, new)?;
            clip.duration = info["durationSeconds"].as_f64();
        }
        if clip.trim_start < 0.0
            || clip
                .duration
                .is_some_and(|d| d > 0.0 && clip.trim_start >= d)
        {
            return Err(format!("Audio trimStart falls outside {}", clip.path));
        }
    }
    let old_backgrounds = std::iter::once(&before.background.source)
        .chain(
            original
                .style_segments
                .iter()
                .filter_map(|s| s.overrides.background.as_ref().map(|b| &b.source)),
        )
        .filter_map(|s| match s {
            BackgroundSource::Image { path } | BackgroundSource::Wallpaper { path } => {
                Some(path.as_deref())
            }
            _ => None,
        })
        .collect::<HashSet<_>>();
    for source in backgrounds(after) {
        if let BackgroundSource::Image { path } | BackgroundSource::Wallpaper { path } = source
            && !old_backgrounds.contains(&path.as_deref())
        {
            let value = path.as_mut().ok_or("Specify a background image path")?;
            validate_file(&project, value, Kind::Image, true)?;
            *value = project
                .join(&*value)
                .to_str()
                .ok_or("Background path must be valid UTF-8")?
                .to_string();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("recording-meta.json"),
            json!({
                "pretty_name":"Asset test","display":{"path":"content/display.mp4","fps":30}
            })
            .to_string(),
        )
        .unwrap();
        dir
    }

    fn write_wav(path: &Path) {
        write_wav_seconds(path, 1);
    }

    fn write_wav_seconds(path: &Path, seconds: u32) {
        let bytes = seconds * 16_000;
        let mut data = b"RIFF".to_vec();
        data.extend_from_slice(&(bytes + 36).to_le_bytes());
        data.extend_from_slice(b"WAVEfmt ");
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&8_000u32.to_le_bytes());
        data.extend_from_slice(&16_000u32.to_le_bytes());
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(&16u16.to_le_bytes());
        data.extend_from_slice(b"data");
        data.extend_from_slice(&bytes.to_le_bytes());
        data.resize(bytes as usize + 44, 0);
        fs::write(path, data).unwrap();
    }

    #[test]
    fn image_and_music_imports_are_relative_unique_and_ready_for_the_editor() {
        let dir = project();
        let project = dir.path();
        let image = project.join("Logo.PNG");
        image::RgbaImage::new(23, 15).save(&image).unwrap();
        let logo = import(project, &image, Some("image")).unwrap();
        let repeated = import(project, &image, None).unwrap();
        assert_ne!(logo["path"], repeated["path"]);
        assert_eq!(logo["width"], 23);
        assert_eq!(logo["height"], 15);
        let path = logo["path"].as_str().unwrap();
        assert!(path.starts_with("content/images/"));
        assert_eq!(
            fs::read(project.join(path)).unwrap(),
            fs::read(image).unwrap()
        );

        let audio = project.join("Jingle.wav");
        write_wav(&audio);
        let music = import(project, &audio, Some("audio")).unwrap();
        assert_eq!(music["durationSeconds"], 1.0);
        assert_eq!(music["sampleRate"], 8_000);
        assert!(music["path"].as_str().unwrap().starts_with("assets/audio/"));

        let before = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(json!({"segments":[],"zoomSegments":[]})).unwrap(),
            ),
            ..Default::default()
        };
        let mut after: ProjectConfiguration = serde_json::from_value(json!({
            "background":{"source":{"type":"image","path":logo["path"]}},
            "cameraPicture":logo["path"],
            "timeline":{"segments":[],"zoomSegments":[],
                "imageSegments":[{"path":logo["path"],"start":0,"end":1}],
                "audioSegments":[{"path":music["path"],"start":0,"end":1}]
            }
        }))
        .unwrap();
        validate_changes(project, &before, &mut after).unwrap();
        for bad in [
            project.join(path).to_string_lossy().into_owned(),
            format!("content/../{path}"),
            "content/missing.png".into(),
            music["path"].as_str().unwrap().to_string(),
        ] {
            after.camera_picture = Some(bad);
            assert!(validate_changes(project, &before, &mut after).is_err());
        }
        after.camera_picture = None;
        assert_eq!(
            after.timeline.as_ref().unwrap().audio_segments[0].duration,
            Some(1.0)
        );
        let BackgroundSource::Image { path: Some(bg) } = &after.background.source else {
            panic!("missing background")
        };
        assert!(Path::new(bg).is_absolute() && Path::new(bg).is_file());
        after.timeline.as_mut().unwrap().audio_segments[0].path = path.into();
        assert!(validate_changes(project, &before, &mut after).is_err());
        after.timeline.as_mut().unwrap().audio_segments.clear();
        after.timeline.as_mut().unwrap().image_segments[0].path = "content/missing.png".into();
        assert!(validate_changes(project, &before, &mut after).is_err());
    }

    #[test]
    fn trim_edits_use_the_saved_duration_when_the_audio_file_is_offline() {
        let dir = project();
        let project = dir.path();
        let path = project.join("music.wav");
        write_wav_seconds(&path, 10);
        let before: ProjectConfiguration = serde_json::from_value(json!({
            "timeline":{"segments":[],"zoomSegments":[],"audioSegments":[
                {"path":"music.wav","start":0,"end":0.5,"trimStart":2.0,"duration":10.0}
            ]}
        }))
        .unwrap();
        fs::remove_file(path).unwrap();

        let mut edited = before.clone();
        edited.timeline.as_mut().unwrap().audio_segments[0].trim_start = 1.0;
        validate_changes(project, &before, &mut edited).unwrap();
        assert_eq!(
            edited.timeline.as_ref().unwrap().audio_segments[0].duration,
            Some(10.0)
        );

        let mut invalid = edited.clone();
        invalid.timeline.as_mut().unwrap().audio_segments[0].trim_start = 11.0;
        assert!(
            validate_changes(project, &edited, &mut invalid)
                .unwrap_err()
                .contains("trimStart")
        );
    }

    #[test]
    fn audio_moved_to_another_clip_file_uses_that_files_duration() {
        let dir = project();
        let project = dir.path();
        write_wav_seconds(&project.join("short.wav"), 1);
        write_wav_seconds(&project.join("long.wav"), 2);
        let config = |clips: Value| -> ProjectConfiguration {
            serde_json::from_value(json!({
                "timeline":{"segments":[],"zoomSegments":[],"audioSegments":clips}
            }))
            .unwrap()
        };
        let before = config(json!([
            {"path":"short.wav","start":0,"end":0.5,"duration":1.0},
            {"path":"long.wav","start":1,"end":1.5,"duration":2.0}
        ]));

        let mut longer = config(json!([
            {"path":"long.wav","start":0,"end":0.5,"trimStart":1.25,"duration":1.0},
            {"path":"long.wav","start":1,"end":1.5}
        ]));
        validate_changes(project, &before, &mut longer).unwrap();
        for clip in &longer.timeline.unwrap().audio_segments {
            assert_eq!(clip.duration, Some(2.0));
        }

        let mut shorter = config(json!([
            {"path":"short.wav","start":1,"end":1.5,"trimStart":1.25,"duration":2.0}
        ]));
        assert!(
            validate_changes(project, &before, &mut shorter)
                .unwrap_err()
                .contains("trimStart")
        );

        let legacy = config(json!([
            {"path":"short.wav","start":0,"end":0.5},
            {"path":"long.wav","start":1,"end":1.5,"trimStart":1.25}
        ]));
        let mut moved = config(json!([
            {"path":"short.wav","start":0,"end":0.5},
            {"path":"short.wav","start":1,"end":1.5,"trimStart":1.25}
        ]));
        assert!(validate_changes(project, &legacy, &mut moved).is_err());

        fs::remove_file(project.join("short.wav")).unwrap();
        for config in [before, legacy] {
            validate_changes(project, &config, &mut config.clone()).unwrap();
        }
    }

    #[test]
    fn invalid_or_oversized_assets_are_not_installed() {
        let dir = project();
        let project = dir.path();
        let invalid = project.join("bad.png");
        write_wav(&invalid);
        assert!(import(project, &invalid, Some("image")).is_err());
        assert!(import(project, &invalid, Some("audio")).is_err());
        let audio = project.join("bad.wav");
        image::RgbImage::new(2, 2)
            .save_with_format(&audio, image::ImageFormat::Png)
            .unwrap();
        assert!(import(project, &audio, None).is_err());
        fs::File::create(&invalid)
            .unwrap()
            .set_len(Kind::Image.limit() + 1)
            .unwrap();
        assert!(import(project, &invalid, None).is_err());
        assert!(!project.join("content").exists());
        assert!(!project.join("assets").exists());
        assert_eq!(fs::read_dir(project).unwrap().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn never_follow_project_links_for_asset_writes() {
        let dir = project();
        let project = dir.path();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), project.join("content")).unwrap();
        let source = project.join("logo.png");
        image::RgbImage::new(1, 1).save(&source).unwrap();
        assert!(import(project, &source, None).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
