use std::path::{Path, PathBuf};

use cap_project::RecordingMeta;
use clap::Args;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::io::ReaderStream;

use crate::{OutputFormat, caps::AgentClient, credentials, export, resolve_format, write_json};

#[derive(Args)]
pub struct UploadArgs {
    /// Path to a video file (.mp4), an image (.png, .jpg), a self-contained HTML page (.html) or a '.cap' project directory to upload
    file: PathBuf,
    /// Title for the uploaded video
    #[arg(long)]
    name: Option<String>,
    /// Reuse an existing video id instead of creating a new one
    #[arg(long)]
    video_id: Option<String>,
    /// If the input is a '.cap' project with no exported video yet, export it first
    #[arg(long)]
    export: bool,
    /// Days until the link expires (1-30); defaults to the sharing setting
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=30))]
    expires_in_days: Option<u32>,
    /// Brand the share wears on a sharing server that knows it (jacks, sengi, mezze, potluck)
    #[arg(long)]
    brand: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum UploadEvent<'a> {
    Uploaded { id: &'a str, link: &'a str },
}

struct VideoMeta {
    duration_in_secs: f64,
    width: u32,
    height: u32,
    fps: f64,
}

fn prefer_agent_upload_sources(
    agent: credentials::AgentCredentialSource,
    legacy: Option<credentials::CredentialSource>,
) -> bool {
    match agent {
        credentials::AgentCredentialSource::Env => true,
        credentials::AgentCredentialSource::Keyring | credentials::AgentCredentialSource::File => {
            legacy != Some(credentials::CredentialSource::Env)
        }
        credentials::AgentCredentialSource::LegacyEnv
        | credentials::AgentCredentialSource::Desktop => false,
    }
}

fn prefer_agent_upload() -> bool {
    let Ok(agent) = credentials::resolve_agent() else {
        return false;
    };
    prefer_agent_upload_sources(
        agent.source,
        credentials::resolve().ok().map(|legacy| legacy.source),
    )
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum AgentUploadTarget {
    Put {
        url: String,
        headers: std::collections::BTreeMap<String, String>,
    },
    DriveResumable {
        url: String,
        headers: std::collections::BTreeMap<String, String>,
    },
    S3Post {
        url: String,
        fields: std::collections::BTreeMap<String, String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentUploadResponse {
    id: String,
    share_url: String,
    raw_file_key: String,
    upload: AgentUploadTarget,
}

fn rational_fps(rate: ffmpeg::Rational) -> Option<f64> {
    (rate.denominator() != 0 && rate.numerator() > 0)
        .then(|| f64::from(rate.numerator()) / f64::from(rate.denominator()))
}

fn shared_file_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => Some("text/html"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        _ => None,
    }
}

const PAGE_LIMIT: u64 = 8 * 1024 * 1024;

fn check_page(path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|_| "Could not read the page.".to_string())?;
    if bytes.len() as u64 > PAGE_LIMIT {
        return Err("An HTML page can be at most 8 MiB. Nothing was uploaded.".to_string());
    }
    if std::str::from_utf8(&bytes).is_err() {
        return Err("An HTML page must be saved as UTF-8. Nothing was uploaded.".to_string());
    }
    Ok(())
}

fn is_mp4(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
}

impl UploadArgs {
    pub async fn run(self, json: bool) -> Result<(), String> {
        let format = resolve_format(json, self.format);
        match self.run_inner(format).await {
            Ok(()) => Ok(()),
            Err(error) => {
                if format == OutputFormat::Json {
                    let _ = write_json(&json!({ "error": error }));
                }
                Err(error)
            }
        }
    }

    async fn run_inner(self, format: OutputFormat) -> Result<(), String> {
        if cfg!(feature = "ux-walk") {
            if self.video_id.is_some() {
                return Err(fork_brand::text(
                    "Cap creates a new expiring link for each share. Use cap sharing revoke to revoke a previous link.",
                ));
            }
            let mut client = cap_cloud_sharing::SharingClient::configured()?;
            if let Some(days) = self.expires_in_days {
                client = client.expiring_in_days(days);
            }
            client = client.with_brand(self.brand.clone());
            let (file_path, content_type) = match shared_file_type(&self.file) {
                Some(content_type) if self.file.is_file() => (self.file.clone(), content_type),
                _ => (self.resolve_upload_file().await?, "video/mp4"),
            };
            if content_type == "text/html" {
                check_page(&file_path)?;
            }
            let title = self
                .name
                .as_deref()
                .or_else(|| file_path.file_stem()?.to_str())
                .unwrap_or(fork_brand::text_static("Cap recording"));
            let item = client
                .upload_file(
                    &file_path,
                    title,
                    content_type,
                    |_| {},
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .await?;
            return match format {
                OutputFormat::Json => write_json(&item),
                OutputFormat::Text => {
                    println!("{}", item.link);
                    Ok(())
                }
            };
        }
        if self.expires_in_days.is_some() {
            return Err("--expires-in-days needs a sharing server.".to_string());
        }
        if self.brand.is_some() {
            return Err("--brand needs a sharing server.".to_string());
        }
        let file_path = self.resolve_upload_file().await?;
        let meta = probe_video_meta(&file_path)?;
        let use_agent = prefer_agent_upload();
        // The agent upload API always creates a new Cap, so honoring --video-id there would
        // silently upload to the wrong place. Fail loudly instead of scattering new videos.
        if use_agent && self.video_id.is_some() {
            return Err(
                "--video-id is not supported with a CLI API key (cap_cli_) or agent login; it \
                 requires Cap Desktop login or a legacy desktop CAP_API_KEY."
                    .to_string(),
            );
        }
        let (video_id, link) = if use_agent {
            upload_file_with_agent(&file_path, self.name.as_deref(), &meta)
                .await
                .map_err(|error| {
                    format!(
                        "{error} Run `cap auth login` or sign in to Cap Desktop, or set CAP_API_KEY/CAP_AGENT_TOKEN."
                    )
                })?
        } else {
            match credentials::resolve() {
                Ok(creds) => {
                    let server = creds.server.clone();
                    let http = Client::new();
                    let auth = format!("Bearer {}", creds.api_key);
                    let video_id =
                        create_video(&http, &server, &auth, &self.name, self.video_id, &meta)
                            .await?;
                    let put_url = presign_put(&http, &server, &auth, &video_id, &meta).await?;
                    upload_file(&http, &put_url, &file_path).await?;
                    let link = format!("{server}/s/{video_id}");
                    (video_id, link)
                }
                Err(legacy_error) => {
                    if self.video_id.is_some() {
                        return Err(format!(
                            "{legacy_error} --video-id currently requires Cap Desktop login or a legacy desktop CAP_API_KEY"
                        ));
                    }
                    upload_file_with_agent(&file_path, self.name.as_deref(), &meta)
                        .await
                        .map_err(|error| {
                            format!(
                                "{error} Run `cap auth login` or sign in to Cap Desktop, or set CAP_API_KEY/CAP_AGENT_TOKEN."
                            )
                        })?
                }
            }
        };

        let is_project = self.file.is_dir()
            || self
                .file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cap"));
        if is_project {
            crate::automation::run_upload_completed(&self.file, &link, &video_id).await;
        }

        match format {
            OutputFormat::Json => write_json(&UploadEvent::Uploaded {
                id: &video_id,
                link: &link,
            })?,
            OutputFormat::Text => println!("{link}"),
        }

        Ok(())
    }

    async fn resolve_upload_file(&self) -> Result<PathBuf, String> {
        let input = &self.file;
        let is_project = input.is_dir()
            || input
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cap"));

        if is_project {
            let meta = RecordingMeta::load_for_project(input)
                .map_err(|e| format!("Failed to load project at {}: {e}", input.display()))?;
            let output = meta.output_path();
            if output.exists() {
                return Ok(output);
            }
            if self.export {
                return export::export_project_default(input.clone()).await;
            }
            Err(format!(
                "Project has no exported video at {}; run `cap export {}` first, or pass --export to export it automatically",
                output.display(),
                input.display()
            ))
        } else if input.exists() {
            // The video is stored under (and played back from) a canonical `result.mp4` key, so the
            // bytes must actually be MP4. A `.cap` project always resolves to an MP4 output above, but a
            // directly-passed file could be a gif/mov from `cap export`; reject it rather than store it
            // mislabeled.
            if !is_mp4(input) {
                return Err(format!(
                    "cap upload only supports MP4 files; {} is not an .mp4. \
                     Export to MP4 first with `cap export <project.cap> --format mp4`.",
                    input.display()
                ));
            }
            Ok(input.clone())
        } else {
            Err(format!("File not found: {}", input.display()))
        }
    }
}

/// Upload an existing MP4 video file and return its shareable link. Reuses the same credential
/// resolution and signed-upload flow as `cap upload`, so automation-driven uploads behave identically.
pub async fn upload_video_path(file_path: &Path, name: Option<String>) -> Result<String, String> {
    if !is_mp4(file_path) {
        return Err(format!(
            "Automation upload only supports MP4 files; {} is not an .mp4",
            file_path.display()
        ));
    }

    let meta = probe_video_meta(file_path)?;
    if prefer_agent_upload() {
        return upload_file_with_agent(file_path, name.as_deref(), &meta)
            .await
            .map(|(_, link)| link);
    }
    match credentials::resolve() {
        Ok(creds) => {
            let server = creds.server.clone();
            let http = Client::new();
            let auth = format!("Bearer {}", creds.api_key);
            let video_id = create_video(&http, &server, &auth, &name, None, &meta).await?;
            let put_url = presign_put(&http, &server, &auth, &video_id, &meta).await?;
            upload_file(&http, &put_url, file_path).await?;
            Ok(format!("{server}/s/{video_id}"))
        }
        Err(_) => upload_file_with_agent(file_path, name.as_deref(), &meta)
            .await
            .map(|(_, link)| link),
    }
}

fn agent_upload_payload(
    file_name: &str,
    name: Option<&str>,
    content_length: u64,
    meta: &VideoMeta,
) -> serde_json::Value {
    let mut payload = json!({
        "fileName": file_name,
        "contentType": "video/mp4",
        "contentLength": content_length,
        "durationSeconds": meta.duration_in_secs,
        "width": meta.width,
        "height": meta.height,
        "fps": meta.fps,
    });
    if let Some(name) = name {
        payload["title"] = json!(name);
    }
    payload
}

async fn upload_file_with_agent(
    file_path: &Path,
    name: Option<&str>,
    meta: &VideoMeta,
) -> Result<(String, String), String> {
    let content_length = tokio::fs::metadata(file_path)
        .await
        .map_err(|error| format!("Failed to read {}: {error}", file_path.display()))?
        .len();
    let file_name = file_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("upload.mp4");
    let client = AgentClient::from_credentials().map_err(|error| error.to_string())?;
    let response = client
        .mutate_json(
            Method::POST,
            "/uploads",
            &agent_upload_payload(file_name, name, content_length, meta),
        )
        .await
        .map_err(|error| error.to_string())?;
    let upload: AgentUploadResponse = serde_json::from_value(response)
        .map_err(|error| format!("Unexpected agent upload response: {error}"))?;
    upload_agent_target(&Client::new(), &upload.upload, file_path, content_length).await?;
    client
        .mutate_json(
            Method::POST,
            &format!("/uploads/{}/complete", upload.id),
            &json!({
                "rawFileKey": upload.raw_file_key,
                "contentLength": content_length,
            }),
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok((upload.id, upload.share_url))
}

async fn upload_agent_target(
    http: &Client,
    target: &AgentUploadTarget,
    path: &Path,
    content_length: u64,
) -> Result<(), String> {
    let (url, headers) = match target {
        AgentUploadTarget::Put { url, headers }
        | AgentUploadTarget::DriveResumable { url, headers } => (url, headers),
        AgentUploadTarget::S3Post { url, fields } => {
            let _ = (url, fields);
            return Err("Cap returned an unsupported S3 POST upload target".to_string());
        }
    };
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|error| format!("Failed to open {}: {error}", path.display()))?;
    let mut request = http
        .put(url)
        .header(reqwest::header::CONTENT_LENGTH, content_length)
        .body(reqwest::Body::wrap_stream(ReaderStream::new(file)));
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Upload failed: {error}"))?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("Storage upload failed ({})", response.status()))
    }
}

fn probe_video_meta(path: &Path) -> Result<VideoMeta, String> {
    ffmpeg::init().map_err(|e| format!("Failed to initialise FFmpeg: {e}"))?;

    let input = ffmpeg::format::input(path)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| "No video stream found in file".to_string())?;
    // The codec context's frame_rate is often unset for mp4, which made uploads send fps=null and
    // the signed-URL endpoint reject them. The stream's r_frame_rate is the reliable source; fall
    // back to the decoder, then a sane default so a probe gap never blocks an upload.
    let stream_rate = stream.rate();
    let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .map_err(|e| format!("Unable to read video codec: {e}"))?
        .decoder()
        .video()
        .map_err(|e| format!("Unable to read video decoder: {e}"))?;

    let fps = rational_fps(stream_rate)
        .or_else(|| decoder.frame_rate().and_then(rational_fps))
        .unwrap_or(30.0);

    let width = decoder.width();
    let height = decoder.height();
    if width == 0 || height == 0 {
        return Err(format!(
            "{} has invalid video dimensions ({width}x{height})",
            path.display()
        ));
    }

    // ffmpeg reports AV_NOPTS_VALUE (a large negative) for the container duration of a streamed or
    // fragmented MP4; fall back to the video stream's own duration and clamp, so a probe gap never
    // sends a negative durationInSecs to the server (which stores it verbatim).
    let container_duration = input.duration();
    let duration_in_secs = if container_duration > 0 {
        container_duration as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE)
    } else {
        let stream_duration = stream.duration();
        let time_base = stream.time_base();
        if stream_duration > 0 && time_base.denominator() != 0 {
            stream_duration as f64 * f64::from(time_base.numerator())
                / f64::from(time_base.denominator())
        } else {
            0.0
        }
    };

    Ok(VideoMeta {
        duration_in_secs,
        width,
        height,
        fps,
    })
}

async fn create_video(
    http: &Client,
    server: &str,
    auth: &str,
    name: &Option<String>,
    video_id: Option<String>,
    meta: &VideoMeta,
) -> Result<String, String> {
    #[derive(Deserialize)]
    struct CreateResponse {
        id: String,
    }

    let mut params: Vec<(&str, String)> = vec![
        ("recordingMode", "desktopMP4".to_string()),
        ("durationInSecs", meta.duration_in_secs.to_string()),
        ("width", meta.width.to_string()),
        ("height", meta.height.to_string()),
    ];
    params.push(("fps", meta.fps.to_string()));
    if let Some(name) = name {
        params.push(("name", name.clone()));
    }
    if let Some(id) = &video_id {
        params.push(("videoId", id.clone()));
    }

    let response = http
        .get(format!("{server}/api/desktop/video/create"))
        .header("Authorization", auth)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Failed to reach Cap: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("Video creation failed ({status}): {body}"));
    }

    response
        .json::<CreateResponse>()
        .await
        .map(|r| r.id)
        .map_err(|e| format!("Unexpected video-create response: {e}"))
}

async fn presign_put(
    http: &Client,
    server: &str,
    auth: &str,
    video_id: &str,
    meta: &VideoMeta,
) -> Result<String, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SignedResponse {
        presigned_put_data: PresignedPutData,
    }
    #[derive(Deserialize)]
    struct PresignedPutData {
        url: String,
    }

    let response = http
        .post(format!("{server}/api/upload/signed"))
        .header("Authorization", auth)
        .json(&json!({
            "videoId": video_id,
            // The web player resolves a desktopMP4 video from the canonical `<id>/result.mp4` key, and
            // the server only marks the upload complete when the key ends in `result.mp4` — so this is
            // fixed, and `cap upload` guards its input to MP4 to keep the stored bytes consistent.
            "subpath": "result.mp4",
            "method": "put",
            "durationInSecs": meta.duration_in_secs,
            "width": meta.width,
            "height": meta.height,
            "fps": meta.fps,
        }))
        .send()
        .await
        .map_err(|e| format!("Failed to request upload URL: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("Upload URL request failed ({status}): {body}"));
    }

    response
        .json::<SignedResponse>()
        .await
        .map(|r| r.presigned_put_data.url)
        .map_err(|e| format!("Unexpected upload-URL response: {e}"))
}

async fn upload_file(http: &Client, put_url: &str, path: &Path) -> Result<(), String> {
    // Stream the file rather than buffering it into memory — recordings can be gigabytes, so a
    // `tokio::fs::read` would OOM on exactly the long unattended recordings agents produce. S3 PUT
    // needs an explicit Content-Length for a streamed body (it rejects chunked transfer encoding),
    // mirroring the desktop's singlepart uploader.
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
    let total_size = file
        .metadata()
        .await
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?
        .len();
    let body = reqwest::Body::wrap_stream(ReaderStream::new(file));

    let response = http
        .put(put_url)
        .header(reqwest::header::CONTENT_LENGTH, total_size)
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Upload failed: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("Storage upload failed ({status}): {body}"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        VideoMeta, agent_upload_payload, check_page, prefer_agent_upload_sources, shared_file_type,
    };
    use crate::credentials::{AgentCredentialSource, CredentialSource};
    use std::path::Path;

    #[test]
    fn pages_must_be_utf8_and_at_most_8_mib() {
        let dir = std::env::temp_dir().join(format!("page-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("ok.html");
        std::fs::write(&ok, "<p>Jos\u{e9}</p>").unwrap();
        assert!(check_page(&ok).is_ok());
        let latin1 = dir.join("latin1.html");
        std::fs::write(&latin1, b"<p>Jos\xe9</p>").unwrap();
        assert!(check_page(&latin1).unwrap_err().contains("UTF-8"));
        let big = dir.join("big.html");
        std::fs::write(&big, vec![b'a'; 8 * 1024 * 1024 + 1]).unwrap();
        assert!(check_page(&big).unwrap_err().contains("8 MiB"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sharing_uploads_pages_and_images_by_extension_and_leaves_the_rest_to_mp4_checks() {
        assert_eq!(
            shared_file_type(Path::new("a/page.html")),
            Some("text/html")
        );
        assert_eq!(shared_file_type(Path::new("page.HTM")), Some("text/html"));
        assert_eq!(shared_file_type(Path::new("shot.png")), Some("image/png"));
        assert_eq!(shared_file_type(Path::new("shot.JPEG")), Some("image/jpeg"));
        for path in ["clip.mp4", "page.svg", "page.xhtml", "notes", "walk.cap"] {
            assert_eq!(shared_file_type(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn agent_upload_payload_only_includes_a_requested_title() {
        let meta = VideoMeta {
            duration_in_secs: 1.0,
            width: 640,
            height: 360,
            fps: 30.0,
        };
        for name in [None, Some("Demo"), Some("")] {
            let payload = agent_upload_payload("demo.mp4", name, 1024, &meta);
            match name {
                Some(name) => assert_eq!(payload["title"], name),
                None => assert!(payload.get("title").is_none()),
            }
        }
    }

    #[test]
    fn explicit_agent_environment_credential_has_highest_upload_priority() {
        assert!(prefer_agent_upload_sources(
            AgentCredentialSource::Env,
            Some(CredentialSource::Env),
        ));
    }

    #[test]
    fn explicit_legacy_environment_credential_precedes_stored_agent_credential() {
        assert!(!prefer_agent_upload_sources(
            AgentCredentialSource::Keyring,
            Some(CredentialSource::Env),
        ));
    }

    #[test]
    fn stored_agent_credential_precedes_desktop_credential() {
        assert!(prefer_agent_upload_sources(
            AgentCredentialSource::File,
            Some(CredentialSource::Desktop),
        ));
    }

    #[test]
    fn legacy_agent_resolution_uses_legacy_upload() {
        assert!(!prefer_agent_upload_sources(
            AgentCredentialSource::Desktop,
            Some(CredentialSource::Desktop),
        ));
    }
}
