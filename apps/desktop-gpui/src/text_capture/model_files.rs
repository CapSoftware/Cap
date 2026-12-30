use std::{
    fs::{DirBuilder, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    pin::pin,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use bytes::Bytes;
use cap_utils::disk_space::{RECORDING_DISK_RESERVE_BYTES, free_bytes_for_path};
use futures_util::{Stream, StreamExt as _};
use tempfile::NamedTempFile;

#[derive(Clone, Copy)]
struct Model {
    name: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

const MODELS: [Model; 3] = [
    Model {
        name: "detector.onnx",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/e6f4fa85f00e168c862bc462aebca69eef9b3d3d/inference.onnx",
        size: 4_826_518,
        sha256: "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
    },
    Model {
        name: "latin.onnx",
        url: "https://huggingface.co/PaddlePaddle/latin_PP-OCRv5_mobile_rec_onnx/resolve/89d3a50e2c27e2e7cceeab0e944c25c807d5db4f/inference.onnx",
        size: 8_042_023,
        sha256: "7888113072263cb471b93f66dd5e2ad70548dc526fa1ace760d0d973dd121498",
    },
    Model {
        name: "multilingual.onnx",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_rec_onnx/resolve/ed152b8b495f84de93cda5709d768548a9127622/inference.onnx",
        size: 16_534_782,
        sha256: "da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092",
    },
];

pub(super) const TOTAL_BYTES: u64 = MODELS[0].size + MODELS[1].size + MODELS[2].size;
const INVALID: &str = "The text recognition files are missing or damaged. Download them again.";
const UNSAFE_PATH: &str = "Cap cannot safely access the text recognition files.";

pub(super) fn model_dir() -> PathBuf {
    crate::store::app_data_dir().join("text_recognition")
}

fn safe_owner(meta: &Metadata) -> bool {
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
}

fn check_dir(dir: &Path) -> io::Result<()> {
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || !safe_owner(&meta) {
        return Err(io::Error::other(UNSAFE_PATH));
    }
    Ok(())
}

fn matches_size(meta: &Metadata, model: Model) -> io::Result<bool> {
    if !meta.is_file() || meta.nlink() != 1 || !safe_owner(meta) {
        return Err(io::Error::other(UNSAFE_PATH));
    }
    Ok(meta.len() == model.size)
}

fn present(path: &Path, model: Model) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) => matches_size(&meta, model),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn ready(dir: &Path) -> bool {
    check_dir(dir).is_ok()
        && MODELS
            .into_iter()
            .all(|model| present(&dir.join(model.name), model).unwrap_or(false))
}

fn verified(model: Model, bytes: &[u8]) -> bool {
    unsafe extern "C" {
        fn CC_SHA256(data: *const libc::c_void, len: u32, digest: *mut u8) -> *mut u8;
    }
    let Ok(len) = u32::try_from(bytes.len()) else {
        return false;
    };
    if bytes.len() as u64 != model.size || model.sha256.len() != 64 {
        return false;
    }
    let mut digest = [0_u8; 32];
    let output = unsafe { CC_SHA256(bytes.as_ptr().cast(), len, digest.as_mut_ptr()) };
    if output.is_null() {
        return false;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    digest
        .into_iter()
        .zip(model.sha256.as_bytes().chunks_exact(2))
        .all(|(byte, pair)| pair == [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ModelStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl ModelStamp {
    fn from_metadata(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }
}

pub(super) fn stamp(dir: &Path) -> Result<[ModelStamp; 3], String> {
    check_dir(dir).map_err(|e| e.to_string())?;
    let stat = |model: Model| -> Result<ModelStamp, String> {
        let meta = dir
            .join(model.name)
            .symlink_metadata()
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => INVALID.to_string(),
                _ => e.to_string(),
            })?;
        if !matches_size(&meta, model).map_err(|e| e.to_string())? {
            return Err(INVALID.to_string());
        }
        Ok(ModelStamp::from_metadata(&meta))
    };
    let [detector, latin, multilingual] = MODELS;
    Ok([stat(detector)?, stat(latin)?, stat(multilingual)?])
}

fn read_model_with_stamp(dir: &Path, model: Model) -> io::Result<Option<(Vec<u8>, ModelStamp)>> {
    let path = dir.join(model.name);
    if !present(&path, model)? {
        return Ok(None);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !matches_size(&meta, model)? {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(model.size as usize + 1);
    file.take(model.size + 1).read_to_end(&mut bytes)?;
    Ok(verified(model, &bytes).then_some((bytes, ModelStamp::from_metadata(&meta))))
}

fn read_model(dir: &Path, model: Model) -> io::Result<Option<Vec<u8>>> {
    read_model_with_stamp(dir, model).map(|pair| pair.map(|(bytes, _)| bytes))
}

pub(super) fn load_verified_with_stamp(
    dir: &Path,
) -> Result<([Vec<u8>; 3], [ModelStamp; 3]), String> {
    check_dir(dir).map_err(|e| e.to_string())?;
    let load = |model: Model| -> Result<(Vec<u8>, ModelStamp), String> {
        read_model_with_stamp(dir, model)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| INVALID.to_string())
    };
    let [detector, latin, multilingual] = MODELS;
    std::thread::scope(|scope| {
        let latin = scope.spawn(|| load(latin));
        let multilingual = scope.spawn(|| load(multilingual));
        let detector = load(detector)?;
        let latin = latin
            .join()
            .map_err(|_| "Could not verify the Latin model".to_string())??;
        let multilingual = multilingual
            .join()
            .map_err(|_| "Could not verify the multilingual model".to_string())??;
        Ok((
            [detector.0, latin.0, multilingual.0],
            [detector.1, latin.1, multilingual.1],
        ))
    })
}

pub(super) fn load_verified(dir: &Path) -> Result<[Vec<u8>; 3], String> {
    load_verified_with_stamp(dir).map(|(models, _)| models)
}

fn missing(dir: &Path, models: &[Model]) -> io::Result<Vec<Model>> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    check_dir(dir)?;
    let mut missing = Vec::new();
    for &model in models {
        if read_model(dir, model)?.is_none() {
            missing.push(model);
        }
    }
    Ok(missing)
}

fn prepare(dir: &Path) -> io::Result<(Vec<Model>, u64)> {
    let pending = missing(dir, &MODELS)?;
    let needed: u64 = pending.iter().map(|model| model.size).sum();
    if needed > 0 && free_bytes_for_path(dir)? < needed + RECORDING_DISK_RESERVE_BYTES {
        return Err(io::Error::other(
            "Free up some disk space and try downloading again.",
        ));
    }
    Ok((pending, TOTAL_BYTES - needed))
}

fn download_host(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            host == "huggingface.co"
                || host.ends_with(".huggingface.co")
                || host.ends_with(".hf.co")
        })
}

fn http_error(error: reqwest::Error) -> String {
    error.without_url().to_string()
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .https_only(true)
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 5 && download_host(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Unexpected model download redirect")
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(http_error)
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Download cancelled.".into());
    }
    Ok(())
}

async fn cancellable(
    cancel: &AtomicBool,
    work: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    let mut work = pin!(work);
    loop {
        check_cancel(cancel)?;
        if let Ok(result) = tokio::time::timeout(Duration::from_millis(100), &mut work).await {
            return result;
        }
    }
}

fn stage(dir: &Path, model: Model, bytes: &[u8]) -> io::Result<NamedTempFile> {
    if !verified(model, bytes) {
        return Err(io::Error::other(INVALID));
    }
    check_dir(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

async fn install(
    dir: &Path,
    model: Model,
    body: impl Stream<Item = reqwest::Result<Bytes>>,
    cancel: &AtomicBool,
    progress: impl Fn(u64),
) -> Result<(), String> {
    let mut body = pin!(body);
    let mut bytes = Vec::with_capacity(model.size as usize);
    while let Some(chunk) = body.next().await {
        check_cancel(cancel)?;
        let chunk = chunk.map_err(http_error)?;
        if chunk.len() > model.size as usize - bytes.len() {
            return Err(INVALID.into());
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() < model.size as usize {
            progress(bytes.len() as u64);
        }
    }
    check_cancel(cancel)?;
    let folder = dir.to_owned();
    let file = tokio::task::spawn_blocking(move || stage(&folder, model, &bytes))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    check_cancel(cancel)?;
    check_dir(dir).map_err(|e| e.to_string())?;
    present(&dir.join(model.name), model).map_err(|e| e.to_string())?;
    file.persist(dir.join(model.name))
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

pub(super) async fn download(
    dir: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(u64) + Send + Sync,
) -> Result<(), String> {
    check_cancel(cancel)?;
    let folder = dir.to_owned();
    let (pending, mut complete) = tokio::task::spawn_blocking(move || prepare(&folder))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    check_cancel(cancel)?;
    progress(complete);
    if pending.is_empty() {
        return Ok(());
    }
    let client = client()?;
    for model in pending {
        cancellable(cancel, async {
            let response = client.get(model.url).send().await.map_err(http_error)?;
            if response.status() != reqwest::StatusCode::OK
                || response.content_length().is_some_and(|n| n != model.size)
            {
                return Err("The text recognition download failed. Try again.".into());
            }
            install(dir, model, response.bytes_stream(), cancel, |count| {
                progress(complete + count)
            })
            .await
        })
        .await?;
        complete += model.size;
        progress(complete);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use std::{fs, os::unix::fs::symlink};

    const SMALL: Model = Model {
        name: "test.onnx",
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ..MODELS[0]
    };

    #[tokio::test]
    async fn only_verified_downloads_replace_stale_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let stale = dir.join(SMALL.name);
        fs::write(&stale, b"old").unwrap();
        let other = Model {
            name: "other.onnx",
            ..SMALL
        };
        fs::write(dir.join(other.name), b"abc").unwrap();
        let pending = missing(dir, &[SMALL, other]).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].name, SMALL.name);
        let cancel = AtomicBool::new(false);
        for body in ["ab", "abd", "abcd"] {
            let stream = stream::iter([Ok(Bytes::from_static(body.as_bytes()))]);
            assert!(install(dir, SMALL, stream, &cancel, |_| {}).await.is_err());
            assert_eq!(fs::read(&stale).unwrap(), b"old");
            assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        }
        let stream = stream::iter([Ok(Bytes::from_static(b"a")), Ok(Bytes::from_static(b"bc"))]);
        install(dir, SMALL, stream, &cancel, |_| {}).await.unwrap();
        assert_eq!(read_model(dir, SMALL).unwrap().unwrap(), b"abc");
        assert!(missing(dir, &[SMALL, other]).unwrap().is_empty());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_interrupts_a_stalled_body_and_leaves_no_file() {
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let body = stream::once(async { Ok(Bytes::from_static(b"a")) }).chain(stream::pending());
        let work = install(root.path(), SMALL, body, &cancel, |_| {
            cancel.store(true, Ordering::Relaxed);
        });
        let result = tokio::time::timeout(Duration::from_secs(1), cancellable(&cancel, work))
            .await
            .expect("stalled download did not stop");
        assert!(result.is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn cancelled_download_never_creates_a_profile() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("models");
        let cancel = AtomicBool::new(true);
        assert!(
            download(&dir, &cancel, |_| panic!("unexpected progress"))
                .await
                .is_err()
        );
        assert!(!dir.exists());
    }

    #[test]
    fn links_cannot_redirect_reads_or_replacements() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("models");
        let outside = root.path().join("outside");
        fs::write(&outside, b"abc").unwrap();
        fs::create_dir(&dir).unwrap();
        symlink(&outside, dir.join(SMALL.name)).unwrap();
        assert!(read_model(&dir, SMALL).is_err());
        assert!(missing(&dir, &[SMALL]).is_err());
        let alias = root.path().join("alias");
        symlink(&dir, &alias).unwrap();
        assert!(missing(&alias, &[]).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"abc");
    }

    #[test]
    fn size_alone_cannot_authorize_inference() {
        let root = tempfile::tempdir().unwrap();
        for model in MODELS {
            fs::File::create(root.path().join(model.name))
                .unwrap()
                .set_len(model.size)
                .unwrap();
        }
        assert!(ready(root.path()));
        assert!(load_verified(root.path()).is_err());
    }

    #[test]
    fn stamp_detects_missing_replaced_and_unsafe_model_files() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("models");
        fs::create_dir(&dir).unwrap();
        for model in MODELS {
            fs::File::create(dir.join(model.name))
                .unwrap()
                .set_len(model.size)
                .unwrap();
        }
        let initial = stamp(&dir).unwrap();
        assert_eq!(stamp(&dir).unwrap(), initial);

        let replacement = dir.join("replacement.tmp");
        fs::File::create(&replacement)
            .unwrap()
            .set_len(MODELS[0].size)
            .unwrap();
        fs::rename(&replacement, dir.join(MODELS[0].name)).unwrap();
        let replaced = stamp(&dir).unwrap();
        assert_ne!(replaced[0], initial[0]);
        assert_eq!(replaced[1..], initial[1..]);

        fs::set_permissions(dir.join(MODELS[1].name), fs::Permissions::from_mode(0o664)).unwrap();
        assert!(stamp(&dir).is_err());
        fs::set_permissions(dir.join(MODELS[1].name), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(stamp(&dir).is_ok());

        fs::remove_file(dir.join(MODELS[2].name)).unwrap();
        assert!(stamp(&dir).is_err());
    }

    #[tokio::test]
    #[ignore = "requires the public model host"]
    async fn download_and_reuse_pinned_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("recognition");
        let cancel = AtomicBool::new(false);
        let progress = std::sync::atomic::AtomicU64::new(0);
        download(&dir, &cancel, |value| {
            assert!(value <= TOTAL_BYTES);
            assert!(progress.swap(value, Ordering::Relaxed) <= value);
        })
        .await
        .unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), TOTAL_BYTES);
        assert!(load_verified(&dir).is_ok());
        let stamps = || MODELS.map(|m| fs::metadata(dir.join(m.name)).unwrap().ino());
        let initial = stamps();
        download(&dir, &cancel, |value| assert_eq!(value, TOTAL_BYTES))
            .await
            .unwrap();
        assert_eq!(initial, stamps());
        fs::write(dir.join(MODELS[0].name), b"truncated").unwrap();
        assert!(!ready(&dir));
        download(&dir, &cancel, |value| {
            assert!(value >= TOTAL_BYTES - MODELS[0].size)
        })
        .await
        .unwrap();
        assert!(load_verified(&dir).is_ok());
        assert_eq!(stamps()[1..], initial[1..]);
    }

    #[test]
    fn redirects_stay_on_https_model_hosts() {
        let allowed = |url| download_host(&reqwest::Url::parse(url).unwrap());
        assert!(MODELS.iter().all(|model| allowed(model.url)));
        assert!(allowed("https://cas-bridge.xethub.hf.co/model"));
        assert!(!allowed("http://huggingface.co/"));
        assert!(!allowed("https://huggingface.co.example.com/"));
        assert!(!allowed("https://untrustedhf.co/"));
        assert!(!allowed("https://localhost/"));
    }
}
