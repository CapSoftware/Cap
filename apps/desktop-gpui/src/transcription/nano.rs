use std::{
    collections::HashMap,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, PoisonError,
        atomic::{AtomicI64, Ordering},
    },
};

use cap_nano_metal::{Model, Transcript};
use cap_project::CaptionWord;

use super::{
    FileStamp, MeetingRetry, NANO_MODEL, fetch, model_path, set_download_progress, sha256,
    supports_nano, tr,
};

const RELEASE: &str = "https://github.com/CapSoftware/transcription-models/releases/download/cohere-transcribe-2.0-nano-metal-v1";
const FILES: &[(&str, u64, &str)] = &[
    (
        "alignment.json",
        599_106,
        "8d9588869cf05c4244e33fd797fafb38677d30ff9fc18f27f50a805d228551f3",
    ),
    (
        "index.json",
        93_635,
        "8712e74d15ca91873da5223fd8f28f6f89a6a97771228967f6c5cf290a41c108",
    ),
    (
        "vocab.json",
        170_589,
        "71fdbd5e26b07d5310d59ab46e3dda6e2bc9f143e9ed21a4c47b14ab1604517e",
    ),
    (
        "weights.bin",
        484_884_480,
        "2ec956dd080ab63b27a79a58c1a4847de706ec2bc6b44af43f3373fd75c0cf02",
    ),
];

static CONTEXT: LazyLock<Mutex<Option<Result<Model, String>>>> = LazyLock::new(|| Mutex::new(None));

const VERIFIED_CACHE_MIN_BYTES: u64 = 16 * 1024 * 1024;

static VERIFIED_FILES: LazyLock<Mutex<HashMap<PathBuf, (FileStamp, String)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn clear_verified_cache() {
    VERIFIED_FILES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

fn file_len(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

pub(super) fn installed(dir: &Path) -> bool {
    FILES
        .iter()
        .all(|(name, size, _)| file_len(&dir.join(name)) == Some(*size))
}

fn verified_with_cache(path: &Path, size: u64, expected: &str, min_cache_bytes: u64) -> bool {
    let Some(stamp) = FileStamp::read_regular(path) else {
        return false;
    };
    if stamp.len != size {
        return false;
    }
    let cacheable = size >= min_cache_bytes;
    if cacheable {
        let guard = VERIFIED_FILES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.get(path).is_some_and(|(cached_stamp, cached_hash)| {
            *cached_stamp == stamp && cached_hash == expected
        }) {
            return true;
        }
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if file
        .metadata()
        .ok()
        .map(|meta| FileStamp::from_metadata(&meta))
        != Some(stamp)
    {
        return false;
    }
    let mut hasher = sha256::Hasher::new();
    if hasher.update_file(&mut file).is_err() {
        return false;
    }
    let actual = hasher.finalize_hex();
    if actual != expected {
        if cacheable {
            VERIFIED_FILES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(path);
        }
        return false;
    }
    if cacheable
        && stamp.is_settled()
        && file
            .metadata()
            .ok()
            .map(|meta| FileStamp::from_metadata(&meta))
            == Some(stamp)
        && FileStamp::read_regular(path) == Some(stamp)
    {
        VERIFIED_FILES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf(), (stamp, actual));
    }
    true
}

fn verified(path: &Path, size: u64, expected: &str) -> bool {
    verified_with_cache(path, size, expected, VERIFIED_CACHE_MIN_BYTES)
}

fn load(dir: &Path) -> Result<Model, String> {
    for &(name, size, hash) in FILES {
        if !verified(&dir.join(name), size, hash) {
            return Err(format!("Failed to load Cohere Nano: invalid {name}"));
        }
    }
    Model::load(dir).map_err(|error| format!("Failed to load Cohere Nano: {error}"))
}

fn with_model<T>(run: impl FnOnce(&mut Model) -> Result<T, String>) -> Result<T, String> {
    let mut cached = CONTEXT.lock().unwrap_or_else(PoisonError::into_inner);
    match cached.get_or_insert_with(|| {
        load(&model_path(NANO_MODEL)).inspect_err(|error| {
            let mut hub = super::hub();
            hub.nano_load_failed = true;
            if let Some(downloaded) = &mut hub.downloaded {
                downloaded.remove(NANO_MODEL);
            }
            if !hub
                .download
                .as_ref()
                .is_some_and(|d| d.state == super::DownloadState::Downloading)
            {
                hub.download = Some(super::ModelDownload {
                    model: NANO_MODEL.to_string(),
                    state: super::DownloadState::Failed,
                    progress: 0.0,
                    message: super::caption_generation_error_message(error),
                });
            }
        })
    }) {
        Ok(model) => run(model),
        Err(error) => Err(error.clone()),
    }
}

pub(super) fn preload() -> Result<(), String> {
    with_model(|_| Ok(()))
}

pub(super) fn release() {
    CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
}

fn decode(
    samples: &[f32],
    requested: Option<&str>,
    retry: Option<MeetingRetry>,
    mut transcribe: impl FnMut(&[f32], Option<&str>) -> Result<Transcript, String>,
) -> Result<Vec<cap_nano_metal::Word>, String> {
    let first = transcribe(samples, requested);
    let (None, Some(retry)) = (requested, retry) else {
        return first.map(|result| result.words);
    };
    let weak_phrase = retry.system
        && retry.language == "en"
        && first.as_ref().is_ok_and(|result| {
            if !result.weak_alignment || result.words.len() < 4 {
                return false;
            }
            let words: Vec<_> = result
                .words
                .iter()
                .map(|w| CaptionWord {
                    text: w.text.clone(),
                    start: w.start,
                    end: w.end,
                })
                .collect();
            cap_project::caption_words::reads_as_english(&words)
        });
    let first = first.map(|result| result.words);
    let needs_token_timing = |words: &[cap_nano_metal::Word]| {
        words.iter().any(|w| {
            w.text.chars().any(|c| {
                matches!(c,
                    '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
                    | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}'
                )
            })
        })
    };
    let ambiguous = match &first {
        Err(error) => error.starts_with(cap_nano_metal::UNSUPPORTED_TIMING_LANGUAGE),
        Ok(words) => needs_token_timing(words),
    };
    if !ambiguous && !weak_phrase {
        return first;
    }
    // A forced language can turn faint background noise into a sentence.
    // Check it against an unprompted decode with less surrounding silence.
    let silence = |s: &f32| s.abs() < 0.001;
    let lead = samples
        .iter()
        .take(3_200)
        .take_while(|s| silence(s))
        .count();
    let tail = samples
        .iter()
        .rev()
        .take(3_200)
        .take_while(|s| silence(s))
        .count();
    if lead + tail == 0 || lead + tail >= samples.len() {
        return first;
    }
    let check = match transcribe(&samples[lead..samples.len() - tail], None) {
        Ok(check) if !needs_token_timing(&check.words) => check.words,
        _ => return first,
    };
    let normalized =
        |word: &cap_nano_metal::Word| cap_project::disfluency::normalize_word(&word.text);
    if weak_phrase {
        let words = first?;
        let mut heard: Vec<_> = check.iter().map(normalized).collect();
        let mut matches = 0;
        for word in words.iter().map(normalized) {
            if let Some(index) = heard.iter().position(|other| *other == word) {
                heard.swap_remove(index);
                matches += 1;
            }
        }
        if matches * 2 >= words.len() {
            return Ok(words);
        }
    } else {
        let Ok(Transcript { words, .. }) = transcribe(samples, Some(retry.language)) else {
            return first;
        };
        if words.iter().any(|w| !normalized(w).is_empty())
            && words
                .iter()
                .map(normalized)
                .eq(check.iter().map(normalized))
        {
            return Ok(words);
        }
    }
    Ok(vec![cap_nano_metal::Word {
        text: super::UNCLEAR_SPEECH.into(),
        start: 0.0,
        end: samples.len() as f32 / 16_000.0,
    }])
}

pub(super) fn review(samples: &[f32], language: &str) -> Option<Vec<CaptionWord>> {
    let mut cached = CONTEXT.try_lock().ok()?;
    let model = cached.as_mut()?.as_mut().ok()?;
    let hint = (language != "auto").then_some(language);
    let transcript = model.transcribe(samples, hint).ok()?;
    Some(
        transcript
            .words
            .into_iter()
            .map(|word| CaptionWord {
                text: word.text,
                start: word.start,
                end: word.end,
            })
            .collect(),
    )
}

pub(super) fn process(
    samples: &[f32],
    language: &str,
    retry: Option<MeetingRetry>,
) -> Result<Vec<Vec<CaptionWord>>, String> {
    let hint = (language != "auto").then_some(language);
    let mut boosted;
    let samples =
        if samples.iter().all(|s| s.abs() < 0.001) && samples.iter().any(|s| s.abs() >= 0.00025) {
            boosted = samples.to_vec();
            super::normalize_audio_for_transcription(&mut boosted);
            &boosted
        } else {
            samples
        };
    with_model(|model| {
        let words = decode(samples, hint, retry, |audio, language| {
            model.transcribe(audio, language)
        })?;
        Ok(vec![
            words
                .into_iter()
                .map(|word| CaptionWord {
                    text: word.text,
                    start: word.start,
                    end: word.end,
                })
                .collect(),
        ])
    })
}

pub(super) async fn download() -> Result<(), String> {
    if !supports_nano() {
        return Err("Cohere Nano is unavailable on this computer".into());
    }
    let dir = model_path(NANO_MODEL);
    let staging = dir.with_extension("downloading");
    fs::create_dir_all(&staging).map_err(|e| format!("Failed to create model directory: {e}"))?;
    let total: u64 = FILES.iter().map(|f| f.1).sum();
    let resumable: u64 = FILES
        .iter()
        .filter_map(|&(name, size, _)| file_len(&staging.join(name)).filter(|&len| len <= size))
        .sum();
    if let Some(missing) = fetch::missing_space(&staging, total.saturating_sub(resumable)) {
        return Err(tr::transcription::download::no_space(fetch::size_label(
            missing,
        )));
    }
    let bytes = AtomicI64::new(0);
    for &(name, size, hash) in FILES {
        let path = staging.join(name);
        let received = |delta| {
            let count = bytes.fetch_add(delta, Ordering::Relaxed) + delta;
            let progress = 100.0 * count as f64 / total as f64;
            set_download_progress(
                NANO_MODEL,
                progress,
                tr::transcription::download::file_progress(name, format!("{progress:.0}")),
            );
        };
        if verified(&path, size, hash) {
            received(size as i64);
            continue;
        }
        fetch::verified(
            &format!("{RELEASE}/{name}"),
            &path,
            hash,
            Some(size),
            &received,
        )
        .await?;
    }
    for (name, content) in [
        (
            "NOTICE.txt",
            include_str!("../../licenses/cohere-transcribe-2.0-nano/NOTICE.txt"),
        ),
        (
            "LICENSE-Apache-2.0.txt",
            include_str!("../../licenses/cohere-transcribe-2.0-nano/LICENSE-Apache-2.0.txt"),
        ),
    ] {
        fs::write(staging.join(name), content)
            .map_err(|e| format!("Failed to install {name}: {e}"))?;
    }
    let _guard = super::lock_transcription_worker_slot();
    release();
    clear_verified_cache();
    install(&staging, &dir)?;
    super::hub().nano_load_failed = false;
    Ok(())
}

fn install(staging: &Path, dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if dir.exists() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let name =
            |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string());
        let (new, old) = (name(staging)?, name(dir)?);
        if unsafe { libc::renamex_np(new.as_ptr(), old.as_ptr(), libc::RENAME_SWAP) } != 0 {
            return Err(format!(
                "Failed to replace Cohere Nano: {}",
                std::io::Error::last_os_error()
            ));
        }
        if let Err(error) = fs::remove_dir_all(staging) {
            tracing::warn!(%error, "Failed to clean up the previous Cohere Nano installation");
        }
        return Ok(());
    }
    fs::rename(staging, dir).map_err(|error| format!("Failed to install Cohere Nano: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str) -> cap_nano_metal::Word {
        cap_nano_metal::Word {
            text: text.into(),
            start: 0.1,
            end: 0.4,
        }
    }

    const SYSTEM_RETRY: MeetingRetry = MeetingRetry {
        language: "en",
        system: true,
    };

    fn prediction(words: Vec<cap_nano_metal::Word>) -> Transcript {
        Transcript {
            words,
            weak_alignment: false,
        }
    }

    #[test]
    fn retry_preserves_the_original_timing_and_never_rewrites_ordinary_answers() {
        let mut audio = vec![0.1; 16_000];
        audio[..1600].fill(0.0);
        for text in ["No.", "Merci.", "안녕"] {
            let result = decode(&audio, None, Some(SYSTEM_RETRY), |_, lang| {
                assert!(lang.is_none());
                Ok(prediction(vec![word(text)]))
            });
            assert_eq!(result, Ok(vec![word(text)]));
        }
        let result = decode(&audio, None, Some(SYSTEM_RETRY), |input, lang| {
            Ok(prediction(match lang {
                None if input.len() == audio.len() => vec![word("うん。")],
                None => vec![word("yeah")],
                Some("en") => vec![word("Yeah.")],
                _ => unreachable!(),
            }))
        });
        assert_eq!(result, Ok(vec![word("Yeah.")]));
        let original = decode(&audio, None, Some(SYSTEM_RETRY), |_, lang| {
            assert!(lang.is_none());
            Ok(prediction(vec![word("ありがとう")]))
        });
        assert_eq!(original, Ok(vec![word("ありがとう")]));
    }

    #[test]
    fn weak_alignment_needs_an_unstable_automatic_system_phrase() {
        let mut audio = vec![0.1; 32_000];
        audio[..1600].fill(0.0);
        let phrase = |text: &str| Transcript {
            words: text.split_whitespace().map(word).collect(),
            weak_alignment: true,
        };
        let original = "We should call tomorrow.";
        let mic = MeetingRetry {
            system: false,
            ..SYSTEM_RETRY
        };
        for (text, language, retry) in [
            (original, None, Some(mic)),
            (original, None, None),
            (original, Some("en"), Some(SYSTEM_RETRY)),
            ("I agree.", None, Some(SYSTEM_RETRY)),
            ("Nous avons bien reçu.", None, Some(SYSTEM_RETRY)),
        ] {
            let words = decode(&audio, language, retry, |input, requested| {
                assert_eq!(input.len(), audio.len());
                assert_eq!(requested, language);
                Ok(phrase(text))
            });
            assert_eq!(words, Ok(phrase(text).words));
        }
        for (original, second, keep) in [
            (original, "we should call tomorrow", true),
            (original, "We should meet today.", true),
            (original, "The wind was loud.", false),
            ("We know we can.", "We need more time.", false),
        ] {
            let words = decode(&audio, None, Some(SYSTEM_RETRY), |input, requested| {
                assert!(requested.is_none());
                Ok(phrase(if input.len() == audio.len() {
                    original
                } else {
                    second
                }))
            })
            .unwrap();
            if keep {
                assert_eq!(words, phrase(original).words);
            } else {
                assert_eq!(words.len(), 1);
                assert_eq!(words[0].text, "[unclear]");
                assert_eq!((words[0].start, words[0].end), (0.0, 2.0));
            }
        }
    }

    #[test]
    fn unstable_guesses_do_not_turn_into_a_statement() {
        let mut audio = vec![0.1; 32_000];
        audio[30_400..].fill(0.0);
        for empty in [false, true] {
            let result = decode(&audio, None, Some(SYSTEM_RETRY), |input, lang| match lang {
                None if input.len() == audio.len() => {
                    Err(cap_nano_metal::UNSUPPORTED_TIMING_LANGUAGE.to_string())
                }
                _ if empty => Ok(prediction(vec![])),
                None => Ok(prediction(vec![word("Agree.")])),
                Some(_) => Ok(prediction(vec![word("Disagree.")])),
            });
            let result = result.unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].text, "[unclear]");
            assert_eq!(result[0].end, 2.0);
        }
        for (language, hint) in [(Some("fr"), Some(SYSTEM_RETRY)), (None, None)] {
            assert_eq!(
                decode(&audio, language, hint, |_, lang| {
                    assert_eq!(lang, language);
                    Ok(prediction(vec![word("はい")]))
                }),
                Ok(vec![word("はい")])
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_replacement_preserves_the_installed_model() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("model");
        let staging = root.path().join("model.downloading");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("weights.bin"), b"old").unwrap();
        assert!(install(&staging, &target).is_err());
        assert_eq!(fs::read(target.join("weights.bin")).unwrap(), b"old");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("weights.bin"), b"new").unwrap();
        install(&staging, &target).unwrap();
        assert_eq!(fs::read(target.join("weights.bin")).unwrap(), b"new");
        assert!(!staging.exists());
    }

    #[test]
    fn incomplete_or_corrupt_nano_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!installed(dir.path()));
        for &(name, size, _) in FILES {
            File::create(dir.path().join(name))
                .unwrap()
                .set_len(size)
                .unwrap();
        }
        assert!(installed(dir.path()));
        assert!(load(dir.path()).is_err());
        fs::remove_file(dir.path().join("vocab.json")).unwrap();
        assert!(!installed(dir.path()));
        assert_eq!(FILES.iter().map(|x| x.1).sum::<u64>(), 485_747_810);
    }

    #[test]
    fn verified_cache_memoizes_unchanged_files_and_catches_corruption() {
        use std::{
            io::{Seek, SeekFrom, Write},
            time::{Duration, SystemTime},
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights.bin");
        let mut payload = vec![0u8; 64 * 1024 + 137];
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte = ((i * 31 + 17) & 0xff) as u8;
        }
        fs::write(&path, &payload).unwrap();
        let expected = super::super::sha256::file_hex(&path).unwrap();
        let size = payload.len() as u64;

        clear_verified_cache();
        if let Some(past) = SystemTime::now().checked_sub(Duration::from_secs(5)) {
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(past)
                .unwrap();
        }
        assert!(verified_with_cache(&path, size, &expected, 1));
        assert!(
            VERIFIED_FILES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(&path)
        );
        assert!(verified_with_cache(&path, size, &expected, 1));
        assert!(!verified_with_cache(&path, size + 1, &expected, 1));
        assert!(!verified_with_cache(
            &path,
            size,
            "0000000000000000000000000000000000000000000000000000000000000000",
            1
        ));

        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(4096)).unwrap();
        file.write_all(&[payload[4096] ^ 0xff]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        assert!(
            !verified_with_cache(&path, size, &expected, 1),
            "in-place 1-byte corruption must invalidate the memo and fail"
        );
        assert!(
            !VERIFIED_FILES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(&path)
        );

        #[cfg(unix)]
        {
            let link = dir.path().join("weights-link.bin");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let corrupted_hash = super::super::sha256::file_hex(&path).unwrap();
            assert!(!verified_with_cache(&link, size, &corrupted_hash, 1));
        }
        clear_verified_cache();
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    #[ignore = "Requires an empty temporary HOME, a Parakeet installation there and a 486 MB download"]
    async fn nano_download_caption_and_parakeet_recovery() {
        use crate::transcription::{
            begin_download, model_available, preload_live_model, release_live_models,
            run_model_delete, run_model_download, transcribe_samples_blocking, ui_snapshot,
        };
        use std::io::Write;

        assert!(supports_nano());
        let path = model_path(NANO_MODEL);
        let home = std::env::var_os("CAP_NANO_TEST_HOME").unwrap();
        assert!(path.starts_with(&home) && !path.exists());
        assert!(model_available("best"));
        let settings = cap_meetings::settings::MeetingSettings::default();
        let selected = || crate::meetings::installed_notes_model(&settings, model_available);
        assert_eq!(selected(), Some("best"));
        assert!(begin_download(NANO_MODEL));
        run_model_download(NANO_MODEL.to_string()).await;
        let snapshot = ui_snapshot(Path::new(""));
        assert!(
            snapshot.downloaded.contains(NANO_MODEL),
            "{:?}",
            snapshot.download.map(|d| d.message)
        );
        assert_eq!(selected(), Some(NANO_MODEL));
        assert!(path.join("NOTICE.txt").is_file());
        assert!(path.join("LICENSE-Apache-2.0.txt").is_file());
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.ogg");
        fs::write(
            &clip,
            include_bytes!("../../tests/data/transcription/audio/splice-00-af_heart.ogg"),
        )
        .unwrap();
        let samples = super::super::fixture_tests::clip_samples(&clip);
        preload_live_model(NANO_MODEL, "auto");
        assert!(CONTEXT.lock().unwrap().as_ref().is_some_and(Result::is_ok));
        let words = transcribe_samples_blocking(NANO_MODEL, "auto", &samples, &[]).unwrap();
        assert!(words.len() >= 5);
        assert!(words.iter().all(|word| word.end > word.start));
        eprintln!("Nano returned {} timed words", words.len());
        assert!(
            transcribe_samples_blocking(NANO_MODEL, "auto", &[0.0; 16_000], &[])
                .unwrap()
                .is_empty()
        );
        release_live_models();
        assert!(CONTEXT.lock().unwrap().is_none());
        fs::OpenOptions::new()
            .write(true)
            .open(path.join("index.json"))
            .unwrap()
            .write_all(b"X")
            .unwrap();
        let recovered = transcribe_samples_blocking(NANO_MODEL, "en", &samples, &[]).unwrap();
        super::super::refresh_downloaded_models();
        assert!(!ui_snapshot(Path::new("")).downloaded.contains(NANO_MODEL));
        assert!(!model_available(NANO_MODEL));
        assert_eq!(selected(), Some("best"));
        let parakeet = transcribe_samples_blocking("best", "en", &samples, &[]).unwrap();
        assert!(recovered.len() >= 5);
        assert_eq!(
            super::super::caption_text_from_words(&recovered),
            super::super::caption_text_from_words(&parakeet)
        );
        eprintln!(
            "After corruption, Parakeet recovered {} words",
            recovered.len()
        );
        release_live_models();
        assert!(begin_download(NANO_MODEL));
        run_model_download(NANO_MODEL.to_string()).await;
        assert_eq!(selected(), Some(NANO_MODEL));
        preload().unwrap();
        release_live_models();
        run_model_delete(NANO_MODEL);
        assert!(!path.exists());
        assert_eq!(selected(), Some("best"));
    }
}
