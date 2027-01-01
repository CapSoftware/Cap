use std::path::{Path, PathBuf};

use cap_project::RecordingMeta;
use clap::Args;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::io::ReaderStream;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    OutputFormat, caps::AgentClient, credentials, export, instant_integrity, resolve_format,
    write_json,
};

const MAX_TITLE_LENGTH: usize = 255;

#[derive(Args)]
pub struct UploadArgs {
    /// Path to a video file (.mp4) or a '.cap' project directory to upload
    file: PathBuf,
    /// Title for the uploaded video; a '.cap' project uses its own title by default
    #[arg(long)]
    name: Option<String>,
    /// Reuse an existing video id instead of creating a new one
    #[arg(long)]
    video_id: Option<String>,
    /// If the input is a '.cap' project with no exported video yet, export it first
    #[arg(long)]
    export: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum UploadEvent<'a> {
    Uploaded { id: &'a str, link: &'a str },
}

pub(crate) struct VideoMeta {
    pub(crate) duration_in_secs: f64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: f64,
}

fn uses_agent_upload(source: credentials::AgentCredentialSource) -> bool {
    match source {
        credentials::AgentCredentialSource::Env
        | credentials::AgentCredentialSource::Keyring
        | credentials::AgentCredentialSource::File => true,
        credentials::AgentCredentialSource::LegacyEnv
        | credentials::AgentCredentialSource::Desktop => false,
    }
}

fn prefer_agent_upload() -> Result<bool, String> {
    credentials::resolve_agent().map(|agent| uses_agent_upload(agent.source))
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
        let (file_path, project_name) = self.resolve_upload_file().await?;
        let name = self.name.or(project_name);
        let meta = probe_video_meta(&file_path)?;
        let use_agent = prefer_agent_upload()?;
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
            upload_file_with_agent(&file_path, name.as_deref(), &meta, None)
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
                    instant_integrity::require_uploadable_file(&file_path)?;
                    let video_id =
                        create_video(&http, &server, &auth, &name, self.video_id, &meta, None)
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
                    upload_file_with_agent(&file_path, name.as_deref(), &meta, None)
                        .await
                        .map_err(|error| {
                            format!(
                                "{error} Run `cap auth login` or sign in to Cap Desktop, or set CAP_API_KEY/CAP_AGENT_TOKEN."
                            )
                        })?
                }
            }
        };

        instant_integrity::require_uploadable_file(&file_path)?;
        let is_project = self.file.is_dir()
            || self
                .file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cap"));
        if is_project {
            crate::automation::run_upload_completed(&self.file, &link, &video_id).await;
        }

        instant_integrity::require_uploadable_file(&file_path)?;
        match format {
            OutputFormat::Json => write_json(&UploadEvent::Uploaded {
                id: &video_id,
                link: &link,
            })?,
            OutputFormat::Text => println!("{link}"),
        }

        Ok(())
    }

    async fn resolve_upload_file(&self) -> Result<(PathBuf, Option<String>), String> {
        let input = &self.file;
        let is_project = input.is_dir()
            || input
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cap"));

        if is_project {
            let meta = RecordingMeta::load_for_project(input)
                .map_err(|e| format!("Failed to load project at {}: {e}", input.display()))?;
            if meta.studio_meta().is_none() {
                instant_integrity::require_publishable_project(input)?;
            }
            let output = meta.output_path();
            if output.exists() {
                instant_integrity::require_uploadable_file(&output)?;
                return Ok((output, default_title(&meta.pretty_name)));
            }
            if self.export {
                let exported = export::export_project_default(input.clone()).await?;
                instant_integrity::require_uploadable_file(&exported)?;
                return Ok((exported, default_title(&meta.pretty_name)));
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
            instant_integrity::require_uploadable_file(input)?;
            Ok((input.clone(), None))
        } else {
            Err(format!("File not found: {}", input.display()))
        }
    }
}

/// Upload an existing MP4 video file and return its shareable link. Reuses the same credential
/// resolution and signed-upload flow as `cap upload`, so automation-driven uploads behave identically.
pub async fn upload_video_path(
    file_path: &Path,
    name: Option<String>,
    organization_id: Option<&str>,
) -> Result<String, String> {
    if !is_mp4(file_path) {
        return Err(format!(
            "Automation upload only supports MP4 files; {} is not an .mp4",
            file_path.display()
        ));
    }

    let meta = probe_video_meta(file_path)?;
    if prefer_agent_upload()? {
        return upload_file_with_agent(file_path, name.as_deref(), &meta, organization_id)
            .await
            .map(|(_, link)| link);
    }
    match credentials::resolve() {
        Ok(creds) => {
            let server = creds.server.clone();
            let http = Client::new();
            let auth = format!("Bearer {}", creds.api_key);
            instant_integrity::require_uploadable_file(file_path)?;
            let video_id =
                create_video(&http, &server, &auth, &name, None, &meta, organization_id).await?;
            let put_url = presign_put(&http, &server, &auth, &video_id, &meta).await?;
            upload_file(&http, &put_url, file_path).await?;
            Ok(format!("{server}/s/{video_id}"))
        }
        Err(_) => upload_file_with_agent(file_path, name.as_deref(), &meta, organization_id)
            .await
            .map(|(_, link)| link),
    }
}

fn agent_upload_payload(
    file_name: &str,
    name: Option<&str>,
    content_length: u64,
    meta: &VideoMeta,
    organization_id: Option<&str>,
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
    if let Some(organization_id) = organization_id {
        payload["organizationId"] = json!(organization_id);
    }
    payload
}

async fn upload_file_with_agent(
    file_path: &Path,
    name: Option<&str>,
    meta: &VideoMeta,
    organization_id: Option<&str>,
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
    instant_integrity::require_uploadable_file(file_path)?;
    let response = client
        .mutate_json(
            Method::POST,
            "/uploads",
            &agent_upload_payload(file_name, name, content_length, meta, organization_id),
        )
        .await
        .map_err(|error| error.to_string())?;
    let upload: AgentUploadResponse = serde_json::from_value(response)
        .map_err(|error| format!("Unexpected agent upload response: {error}"))?;
    upload_agent_target(&Client::new(), &upload.upload, file_path, content_length).await?;
    instant_integrity::require_uploadable_file(file_path)?;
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
    instant_integrity::require_uploadable_file(file_path)?;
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
    instant_integrity::require_uploadable_file(path)?;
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

pub(crate) fn probe_video_meta(path: &Path) -> Result<VideoMeta, String> {
    instant_integrity::require_uploadable_file(path)?;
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

fn default_title(project_name: &str) -> Option<String> {
    let mut length = 0;
    let title: String = project_name
        .trim()
        .graphemes(true)
        .take_while(|grapheme| {
            length += grapheme.encode_utf16().count();
            length <= MAX_TITLE_LENGTH
        })
        .collect();
    (!title.is_empty()).then_some(title)
}

async fn create_video(
    http: &Client,
    server: &str,
    auth: &str,
    name: &Option<String>,
    video_id: Option<String>,
    meta: &VideoMeta,
    organization_id: Option<&str>,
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
    if let Some(organization_id) = organization_id {
        params.push(("orgId", organization_id.to_string()));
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

    instant_integrity::require_uploadable_file(path)?;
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

    instant_integrity::require_uploadable_file(path)
}

#[cfg(test)]
mod tests {
    use super::{VideoMeta, agent_upload_payload, create_video, default_title, uses_agent_upload};
    use crate::credentials::AgentCredentialSource;

    #[tokio::test]
    async fn marked_instant_upload_stops_before_export_or_probing() {
        use cap_project::{InstantRecordingMeta, RecordingMeta, RecordingMetaInner};
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("saved.cap");
        let content = project.join("content");
        fs::create_dir_all(&content).unwrap();
        let output = content.join("output.mp4");
        fs::write(&output, b"existing").unwrap();
        let mut meta = RecordingMeta {
            platform: None,
            project_path: project.clone(),
            pretty_name: "Test".into(),
            sharing: None,
            inner: RecordingMetaInner::Instant(InstantRecordingMeta::Complete {
                fps: 30,
                sample_rate: None,
            }),
            upload: None,
        };
        meta.save_for_project().unwrap();
        let args = |file, export| super::UploadArgs {
            file,
            export,
            format: crate::OutputFormat::Json,
            name: None,
            video_id: None,
        };
        assert_eq!(
            args(project.clone(), false)
                .resolve_upload_file()
                .await
                .unwrap(),
            (output.clone(), Some("Test".to_string()))
        );
        assert_eq!(
            args(output.clone(), false)
                .resolve_upload_file()
                .await
                .unwrap(),
            (output.clone(), None)
        );
        assert!(crate::project::validate_project(&project).is_ok());
        fs::write(content.join(".instant-video-incomplete"), []).unwrap();
        assert!(crate::project::validate_project(&project).is_err());
        for file in [&project, &output] {
            for export in [true, false] {
                let error = args(file.clone(), export)
                    .resolve_upload_file()
                    .await
                    .unwrap_err();
                assert!(error.contains("incomplete video"), "{error}");
            }
        }
        let Err(error) = super::probe_video_meta(&output) else {
            panic!("a marked recording reached the probe");
        };
        assert!(error.contains("incomplete video"), "{error}");
        assert_eq!(fs::read(&output).unwrap(), b"existing");
        fs::remove_file(&output).unwrap();
        for recording in [true, false] {
            meta.inner =
                RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording });
            meta.save_for_project().unwrap();
            let error = args(project.clone(), true)
                .resolve_upload_file()
                .await
                .unwrap_err();
            assert!(error.contains("incomplete video"), "{error}");
            assert!(!output.exists());
        }
    }

    #[test]
    fn project_titles_always_fit_what_the_server_accepts() {
        assert_eq!(default_title(" Demo "), Some("Demo".to_string()));
        assert_eq!(default_title("  "), None);
        assert_eq!(default_title(&"a".repeat(300)), Some("a".repeat(255)));
        let prefix = "a".repeat(253);
        assert_eq!(
            default_title(&format!("{prefix}\u{1F1E8}\u{1F1E6}")),
            Some(prefix)
        );
        assert_eq!(
            default_title(&"\u{1D11E}".repeat(200)),
            Some("\u{1D11E}".repeat(127))
        );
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
            let payload = agent_upload_payload("demo.mp4", name, 1024, &meta, None);
            match name {
                Some(name) => assert_eq!(payload["title"], name),
                None => assert!(payload.get("title").is_none()),
            }
        }
    }

    #[test]
    fn agent_upload_payload_preserves_the_requested_organization() {
        let meta = VideoMeta {
            duration_in_secs: 1.0,
            width: 640,
            height: 360,
            fps: 30.0,
        };
        for organization_id in [None, Some("target-org")] {
            let payload = agent_upload_payload("demo.mp4", None, 1024, &meta, organization_id);
            assert_eq!(
                payload
                    .get("organizationId")
                    .and_then(serde_json::Value::as_str),
                organization_id
            );
        }
    }

    #[tokio::test]
    async fn desktop_video_creation_preserves_the_requested_organization() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let meta = VideoMeta {
            duration_in_secs: 1.0,
            width: 640,
            height: 360,
            fps: 30.0,
        };
        for organization_id in [None, Some("target-org")] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                loop {
                    let read = stream.read(&mut buffer).await.unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        break;
                    }
                }
                let body = r#"{"id":"video_1"}"#;
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ).as_bytes()).await.unwrap();
                String::from_utf8(request).unwrap()
            });

            let id = create_video(
                &reqwest::Client::new(),
                &format!("http://{address}"),
                "Bearer test-key",
                &None,
                None,
                &meta,
                organization_id,
            )
            .await
            .unwrap();
            assert_eq!(id, "video_1");
            let request = server.await.unwrap();
            let target = request
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap();
            let url = url::Url::parse(&format!("http://{address}{target}")).unwrap();
            assert_eq!(
                url.query_pairs()
                    .find(|(key, _)| key == "orgId")
                    .map(|(_, value)| value.into_owned())
                    .as_deref(),
                organization_id
            );
        }
    }

    #[test]
    fn agent_credentials_use_the_agent_upload_api() {
        for source in [
            AgentCredentialSource::Env,
            AgentCredentialSource::Keyring,
            AgentCredentialSource::File,
        ] {
            assert!(uses_agent_upload(source));
        }
    }

    #[test]
    fn legacy_credentials_use_the_legacy_upload_api() {
        for source in [
            AgentCredentialSource::LegacyEnv,
            AgentCredentialSource::Desktop,
        ] {
            assert!(!uses_agent_upload(source));
        }
    }
}
