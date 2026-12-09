use std::{
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

use base64::Engine as _;
use futures::StreamExt as _;
use minisign_verify::{PublicKey, Signature, StreamVerifier};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{OutputFormat, write_json};

const UPDATE_ENDPOINT: &str = "https://cdn.crabnebula.app/update/cap/cap";
/// The key Cap Desktop's updater trusts. Compiled in; never read from the
/// network or the environment.
const UPDATER_PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEUyOTAzOTdFNzJFQkRFOTMKUldTVDN1dHlmam1RNHFXb1VYTXlrQk1iMFFkcjN0YitqZlA5WnZNY0ZtQ1dvM1dxK211M3VIYUQK";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinuxUpdateReport {
    updated: bool,
    version: String,
    package: &'static str,
}

const APPIMAGE_HEADER: &[u8] = b"\x7fELF";
const DEB_HEADER: &[u8] = b"!<arch>\n";

#[derive(Deserialize)]
struct RemoteRelease {
    version: String,
    url: String,
    signature: String,
}

#[derive(Debug)]
struct Release {
    version: Version,
    url: String,
    signature: String,
}

pub(super) fn run(format: OutputFormat) -> Result<(), String> {
    if let Some(reason) = cap_utils::linux_package::manual_update_reason() {
        return Err(reason);
    }
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    let platform = cap_utils::linux_package::updater_target(arch)?;
    let current = current_version()?;
    let release = block_on(fetch_release(UPDATE_ENDPOINT, &platform, &current))?;

    let package = if platform.ends_with("-appimage") {
        "appimage"
    } else {
        "deb"
    };
    if let Some(release) = &release {
        if package == "appimage" {
            let image = cap_cli_install::appimage::current_path()
                .ok_or_else(|| "This copy of Cap isn't running from an AppImage".to_string())?;
            block_on(install_appimage(release, UPDATER_PUBLIC_KEY, &image))?;
        } else {
            block_on(install_deb(release, UPDATER_PUBLIC_KEY))?;
        }
    }
    let report = LinuxUpdateReport {
        updated: release.is_some(),
        version: release
            .map_or(current, |release| release.version)
            .to_string(),
        package,
    };
    match format {
        OutputFormat::Json => write_json(&report),
        OutputFormat::Text => {
            if report.updated {
                println!(
                    "Cap updated to {}. Quit and reopen Cap to use it.",
                    report.version
                );
            } else {
                println!("Cap {} is the latest version.", report.version);
            }
            Ok(())
        }
    }
}

fn current_version() -> Result<Version, String> {
    Version::parse(env!("CARGO_PKG_VERSION")).map_err(|error| error.to_string())
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("cap-cli/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())
}

fn endpoint(base: &str, platform: &str, current: &Version) -> String {
    let url = format!("{base}/{platform}/{current}");
    if current.pre.is_empty() {
        url
    } else {
        format!("{url}?channel=nightly")
    }
}

async fn fetch_release(
    base: &str,
    platform: &str,
    current: &Version,
) -> Result<Option<Release>, String> {
    let response = client()?
        .get(endpoint(base, platform, current))
        .timeout(METADATA_TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("Couldn't check for updates: {error}"))?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    let body = response
        .error_for_status()
        .map_err(|error| format!("Couldn't check for updates: {error}"))?
        .bytes()
        .await
        .map_err(|error| format!("Couldn't check for updates: {error}"))?;
    parse_release(&body, current)
}

/// `None` unless the feed offers a version newer than this one: `cap update`
/// never installs the same or an older version.
fn parse_release(body: &[u8], current: &Version) -> Result<Option<Release>, String> {
    let remote: RemoteRelease = serde_json::from_slice(body)
        .map_err(|error| format!("Invalid update response: {error}"))?;
    let version = Version::parse(remote.version.trim().trim_start_matches('v'))
        .map_err(|error| format!("Invalid update version {:?}: {error}", remote.version))?;
    let url = reqwest::Url::parse(remote.url.trim())
        .map_err(|error| format!("Invalid update download URL: {error}"))?;
    if url.scheme() != "https" {
        return Err("Update downloads must use HTTPS".to_string());
    }
    if remote.signature.trim().is_empty() {
        return Err("The update has no signature".to_string());
    }
    if version <= *current {
        return Ok(None);
    }
    Ok(Some(Release {
        version,
        url: url.into(),
        signature: remote.signature.trim().to_string(),
    }))
}

fn decode_base64_text(value: &str, what: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|error| format!("Invalid {what} encoding: {error}"))?;
    String::from_utf8(bytes).map_err(|_| format!("Invalid {what} text"))
}

fn trusted_key(encoded: &str) -> Result<PublicKey, String> {
    PublicKey::decode(&decode_base64_text(encoded, "update key")?)
        .map_err(|error| format!("Invalid update key: {error}"))
}

fn decode_signature(encoded: &str) -> Result<Signature, String> {
    Signature::decode(&decode_base64_text(encoded, "update signature")?)
        .map_err(|error| format!("Invalid update signature: {error}"))
}

enum Verifier<'a> {
    Stream(Box<StreamVerifier<'a>>),
    Buffered,
}

impl<'a> Verifier<'a> {
    fn new(key: &'a PublicKey, signature: &'a Signature) -> Result<Self, String> {
        match key.verify_stream(signature) {
            Ok(verifier) => Ok(Self::Stream(Box::new(verifier))),
            Err(minisign_verify::Error::UnsupportedLegacyMode) => Ok(Self::Buffered),
            Err(error) => Err(format!("The update was not signed by Cap: {error}")),
        }
    }

    fn update(&mut self, chunk: &[u8]) {
        if let Self::Stream(verifier) = self {
            verifier.update(chunk);
        }
    }

    fn finish(self, key: &PublicKey, signature: &Signature, file: &Path) -> Result<(), String> {
        let verified = match self {
            Self::Stream(mut verifier) => verifier.finalize(),
            Self::Buffered => {
                let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
                key.verify(&bytes, signature, true)
            }
        };
        verified.map_err(|error| format!("The download failed signature verification: {error}"))
    }
}

fn staged_path(image: &Path) -> Result<PathBuf, String> {
    let parent = image
        .parent()
        .ok_or_else(|| "The AppImage has no parent folder".to_string())?;
    let name = image
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(parent.join(format!(
        ".{name}.cli-update-{}",
        uuid::Uuid::new_v4().simple()
    )))
}

/// Downloads next to the AppImage, checks the signature against the
/// compiled-in key, then renames over the AppImage. Until that rename the
/// AppImage is never written, so any failure leaves it as it was.
async fn install_appimage(
    release: &Release,
    encoded_key: &str,
    image: &Path,
) -> Result<(), String> {
    let staged = staged_path(image)?;
    download_verified(release, encoded_key, &staged, APPIMAGE_HEADER).await?;
    let replaced = replace_with(&staged, image);
    if replaced.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    replaced
}

/// Downloads the signed .deb into a new private folder, checks it, then has
/// dpkg install that exact file.
async fn install_deb(release: &Release, encoded_key: &str) -> Result<(), String> {
    let folder = std::env::temp_dir().join(format!("cap-update-{}", uuid::Uuid::new_v4().simple()));
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .map_err(|error| error.to_string())?;
    }
    let package = folder.join("Cap.deb");
    let result = match download_verified(release, encoded_key, &package, DEB_HEADER).await {
        Ok(()) => run_dpkg(&package),
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_dir_all(&folder);
    result
}

fn run_dpkg(package: &Path) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/pkexec")
        .arg("/usr/bin/dpkg")
        .arg("-i")
        .arg(package)
        .status()
        .map_err(|error| format!("Could not ask for permission to install: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("The package wasn't installed. Approve the system prompt, or install it from Cap.so/download.".to_string())
    }
}

async fn download_verified(
    release: &Release,
    encoded_key: &str,
    staged: &Path,
    header: &[u8],
) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let key = trusted_key(encoded_key)?;
    let signature = decode_signature(&release.signature)?;
    let verifier = Verifier::new(&key, &signature)?;
    let request = client()?
        .get(&release.url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send();
    let response = tokio::time::timeout(RESPONSE_TIMEOUT, request)
        .await
        .map_err(|_| "The download did not start".to_string())?
        .map_err(|error| format!("Couldn't download version {}: {error}", release.version))?
        .error_for_status()
        .map_err(|error| format!("Couldn't download version {}: {error}", release.version))?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(staged)
        .map_err(|error| error.to_string())?;
    let written = write_verified(response, file, verifier, &key, &signature, staged, header).await;
    if written.is_err() {
        let _ = std::fs::remove_file(staged);
    }
    written
}

async fn write_verified(
    response: reqwest::Response,
    mut file: std::fs::File,
    mut verifier: Verifier<'_>,
    key: &PublicKey,
    signature: &Signature,
    staged: &Path,
    header: &[u8],
) -> Result<(), String> {
    let total = response.content_length();
    let mut stream = response.bytes_stream();
    let mut downloaded = 0_u64;
    loop {
        let next = tokio::time::timeout(CHUNK_TIMEOUT, stream.next())
            .await
            .map_err(|_| "The download stopped responding".to_string())?;
        let Some(chunk) = next else {
            break;
        };
        let chunk = chunk.map_err(|error| format!("The download stopped: {error}"))?;
        file.write_all(&chunk).map_err(|error| error.to_string())?;
        verifier.update(&chunk);
        downloaded = downloaded.saturating_add(chunk.len() as u64);
    }
    file.sync_all().map_err(|error| error.to_string())?;
    drop(file);
    if total.is_some_and(|total| total != downloaded) {
        return Err("The download ended early".to_string());
    }
    verifier.finish(key, signature, staged)?;
    has_header(staged, header)
}

fn has_header(file: &Path, expected: &[u8]) -> Result<(), String> {
    let mut header = [0_u8; 8];
    let read = std::fs::File::open(file)
        .and_then(|mut reader| reader.read(&mut header))
        .map_err(|error| error.to_string())?;
    if header[..read].starts_with(expected) {
        Ok(())
    } else {
        Err("The downloaded file is not a Cap package for this install".to_string())
    }
}

fn replace_with(staged: &Path, image: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o755))
        .and_then(|()| std::fs::rename(staged, image))
        .map_err(|error| format!("Could not install {}: {error}", image.display()))
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    const TEST_KEY: &str = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n";
    const TEST_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==\n";
    const ORIGINAL: &[u8] = b"\x7fELF the AppImage that is installed now";

    fn encode(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    fn serve_once(body: &'static [u8], length: usize) -> String {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/artifact", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.write_all(body).unwrap();
        });
        url
    }

    fn installed_image() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("Cap.AppImage");
        std::fs::write(&image, ORIGINAL).unwrap();
        (directory, image)
    }

    fn leftovers(directory: &Path) -> Vec<String> {
        std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "Cap.AppImage")
            .collect()
    }

    fn release(url: String) -> Release {
        Release {
            version: Version::new(9, 9, 9),
            url,
            signature: encode(TEST_SIGNATURE),
        }
    }

    #[test]
    fn the_compiled_in_key_is_the_desktop_updater_key() {
        let key = trusted_key(UPDATER_PUBLIC_KEY).unwrap();
        assert_eq!(
            key.untrusted_comment(),
            Some("untrusted comment: minisign public key: E290397E72EBDE93")
        );
    }

    #[test]
    fn the_cli_reports_the_desktop_version_it_ships_with() {
        let desktop = include_str!("../../../desktop-gpui/Cargo.toml");
        let version = desktop
            .lines()
            .find_map(|line| line.strip_prefix("version = \""))
            .and_then(|line| line.strip_suffix('"'))
            .unwrap();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn only_newer_versions_are_offered() {
        let current = Version::parse("0.7.0").unwrap();
        let feed = |version: &str| {
            format!(r#"{{"version":"{version}","url":"https://example.com/a","signature":"c2ln"}}"#)
        };
        for older_or_same in ["0.7.0", "v0.7.0", "0.6.3", "0.7.0-nightly.9", "0.1.0"] {
            assert!(
                parse_release(feed(older_or_same).as_bytes(), &current)
                    .unwrap()
                    .is_none(),
                "{older_or_same}"
            );
        }
        let newer = parse_release(feed("0.7.1").as_bytes(), &current)
            .unwrap()
            .unwrap();
        assert_eq!(newer.version, Version::new(0, 7, 1));
        assert!(
            parse_release(
                br#"{"version":"0.7.1","url":"http://example.com/a","signature":"c2ln"}"#,
                &current
            )
            .is_err()
        );
        assert!(
            parse_release(
                br#"{"version":"0.7.1","url":"https://example.com/a","signature":" "}"#,
                &current
            )
            .is_err()
        );
    }

    #[test]
    fn requests_name_the_appimage_entry_and_the_nightly_channel() {
        assert_eq!(
            endpoint(
                UPDATE_ENDPOINT,
                "linux-x86_64-appimage",
                &Version::new(0, 7, 0)
            ),
            "https://cdn.crabnebula.app/update/cap/cap/linux-x86_64-appimage/0.7.0"
        );
        assert_eq!(
            endpoint(
                UPDATE_ENDPOINT,
                "linux-x86_64-deb",
                &Version::parse("0.7.1-nightly.2").unwrap()
            ),
            "https://cdn.crabnebula.app/update/cap/cap/linux-x86_64-deb/0.7.1-nightly.2?channel=nightly"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tampered_download_is_refused_and_the_appimage_kept() {
        let (directory, image) = installed_image();
        let url = serve_once(b"tesT", 4);
        let error = install_appimage(&release(url), &encode(TEST_KEY), &image)
            .await
            .unwrap_err();
        assert!(error.contains("signature"), "{error}");
        assert_eq!(std::fs::read(&image).unwrap(), ORIGINAL);
        assert!(leftovers(directory.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_signed_by_another_key_is_refused() {
        let (directory, image) = installed_image();
        let url = serve_once(b"test", 4);
        let error = install_appimage(&release(url), UPDATER_PUBLIC_KEY, &image)
            .await
            .unwrap_err();
        assert!(error.contains("signed"), "{error}");
        assert_eq!(std::fs::read(&image).unwrap(), ORIGINAL);
        assert!(leftovers(directory.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_interrupted_download_leaves_the_appimage() {
        let (directory, image) = installed_image();
        let url = serve_once(b"te", 4);
        let error = install_appimage(&release(url), &encode(TEST_KEY), &image)
            .await
            .unwrap_err();
        assert!(
            error.contains("ended early") || error.contains("stopped"),
            "{error}"
        );
        assert_eq!(std::fs::read(&image).unwrap(), ORIGINAL);
        assert!(leftovers(directory.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_verified_download_that_is_not_an_appimage_is_refused() {
        let (directory, image) = installed_image();
        let url = serve_once(b"test", 4);
        let error = install_appimage(&release(url), &encode(TEST_KEY), &image)
            .await
            .unwrap_err();
        assert!(error.contains("not a Cap package"), "{error}");
        assert_eq!(std::fs::read(&image).unwrap(), ORIGINAL);
        assert!(leftovers(directory.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_never_writes_through_a_planted_link() {
        let (directory, image) = installed_image();
        let target = directory.path().join("elsewhere");
        std::fs::write(&target, b"keep").unwrap();
        let staged = directory.path().join("staged");
        std::os::unix::fs::symlink(&target, &staged).unwrap();
        let url = serve_once(b"test", 4);
        assert!(
            download_verified(&release(url), &encode(TEST_KEY), &staged, APPIMAGE_HEADER)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert_eq!(std::fs::read(&image).unwrap(), ORIGINAL);
        assert!(
            std::fs::symlink_metadata(&staged)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_deb_download_must_be_a_debian_package() {
        let directory = tempfile::tempdir().unwrap();
        let staged = directory.path().join("Cap.deb");
        let url = serve_once(b"test", 4);
        let error = download_verified(&release(url), &encode(TEST_KEY), &staged, DEB_HEADER)
            .await
            .unwrap_err();
        assert!(error.contains("not a Cap package"), "{error}");
    }

    #[test]
    fn a_verified_appimage_replaces_the_old_one_whole() {
        use std::os::unix::fs::PermissionsExt as _;
        let (directory, image) = installed_image();
        let staged = staged_path(&image).unwrap();
        std::fs::write(&staged, b"\x7fELF the new AppImage").unwrap();
        replace_with(&staged, &image).unwrap();
        assert_eq!(std::fs::read(&image).unwrap(), b"\x7fELF the new AppImage");
        assert_eq!(
            std::fs::metadata(&image).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(leftovers(directory.path()).is_empty());
    }
}
