//! Run with:
//! `cargo test --release --bin cap-gpui model_bench -- --ignored --nocapture --test-threads=1`
//! with the Nano, speaker and Nemotron models installed.

use std::time::{Duration, Instant};

use super::*;
use crate::meetings::speakers;

fn time<T>(run: impl FnOnce() -> T) -> (Duration, T) {
    let started = Instant::now();
    let value = run();
    (started.elapsed(), value)
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn warm_bench_env() {
    // SAFETY: the benchmark runs single-threaded in its own process.
    unsafe {
        std::env::set_var("CAP_MODEL_BENCH", "1");
    }
}

#[test]
#[ignore = "benchmark: needs downloaded Nano, speaker and Nemotron models"]
fn bench_model_startup() {
    warm_bench_env();
    let nano_dir = model_path(NANO_MODEL);
    assert!(nano::installed(&nano_dir), "Nano model is not installed");
    let manifest = nano::manifest();
    let total_bytes: u64 = manifest.iter().map(|file| file.size).sum();

    let stamp = nano_dir.join(".verified");
    let _ = std::fs::remove_file(&stamp);
    verify::clear_memory_cache();
    verify::reset_hash_stats();
    let (verify_cold, result) = time(|| verify::verify_files(&nano_dir, &manifest));
    result.unwrap();
    let cold_stats = verify::hash_stats();

    verify::clear_memory_cache();
    verify::reset_hash_stats();
    let (verify_disk, result) = time(|| {
        verify::clear_memory_cache();
        verify::verify_files(&nano_dir, &manifest)
    });
    result.unwrap();
    let disk_stats = verify::hash_stats();

    verify::reset_hash_stats();
    let (verify_memory, result) = time(|| verify::verify_files(&nano_dir, &manifest));
    result.unwrap();
    let memory_stats = verify::hash_stats();
    eprintln!(
        "VERIFY cold {:.2}ms ({} files, {} of {} bytes hashed); disk stamp {:.2}ms ({} files, {} bytes); memory stamp {:.3}ms ({} files, {} bytes)",
        ms(verify_cold),
        cold_stats.files,
        cold_stats.bytes,
        total_bytes,
        ms(verify_disk),
        disk_stats.files,
        disk_stats.bytes,
        ms(verify_memory),
        memory_stats.files,
        memory_stats.bytes
    );

    let _ = std::fs::remove_file(&stamp);
    nano::release();
    verify::clear_memory_cache();
    verify::reset_hash_stats();
    let (nano_cold_load, result) = time(nano::preload);
    result.unwrap();
    let nano_cold_stats = verify::hash_stats();

    nano::release();
    verify::clear_memory_cache();
    verify::reset_hash_stats();
    let (nano_stamp_reload, result) = time(nano::preload);
    result.unwrap();
    let nano_stamp_stats = verify::hash_stats();

    verify::reset_hash_stats();
    let (nano_warm, result) = time(nano::preload);
    result.unwrap();
    let nano_warm_stats = verify::hash_stats();
    eprintln!(
        "NANO cold load {:.1}ms ({} files, {} bytes hashed); release+reload with stamp {:.1}ms ({} files, {} bytes); warm already-loaded preload {:.3}ms ({} bytes)",
        ms(nano_cold_load),
        nano_cold_stats.files,
        nano_cold_stats.bytes,
        ms(nano_stamp_reload),
        nano_stamp_stats.files,
        nano_stamp_stats.bytes,
        ms(nano_warm),
        nano_warm_stats.bytes
    );

    release_live_models_now();
    let (live_after_drop, _) = time(|| preload_live_model(NANO_MODEL, "en"));
    release_live_models();
    let (live_warm_across_meetings, _) = time(|| preload_live_model(NANO_MODEL, "en"));
    eprintln!(
        "LIVE release_now -> preload {:.1}ms; release_live_models (warm retained) -> preload {:.3}ms",
        ms(live_after_drop),
        ms(live_warm_across_meetings)
    );

    let embedder_path = speakers::model_path();
    assert!(embedder_path.is_file(), "speaker model is not installed");
    speakers::release_warm_models();
    let _ = std::fs::remove_file(embedder_path.parent().unwrap().join(".verified"));
    verify::clear_memory_cache();
    verify::reset_hash_stats();
    let (embedder_cold, result) = time(|| speakers::load_embedder(&embedder_path));
    let embedder = result.unwrap();
    let embedder_cold_stats = verify::hash_stats();
    drop(embedder);

    verify::reset_hash_stats();
    let (embedder_warm, result) = time(|| speakers::load_embedder(&embedder_path));
    let embedder = result.unwrap();
    let embedder_warm_stats = verify::hash_stats();
    drop(embedder);

    speakers::release_warm_models();
    let (embedder_after_release, result) = time(|| speakers::load_embedder(&embedder_path));
    let embedder = result.unwrap();
    drop(embedder);
    eprintln!(
        "EMBEDDER cold load {:.1}ms ({} files, {} bytes hashed); warm cached load {:.3}ms ({} bytes); release -> load {:.1}ms",
        ms(embedder_cold),
        embedder_cold_stats.files,
        embedder_cold_stats.bytes,
        ms(embedder_warm),
        embedder_warm_stats.bytes,
        ms(embedder_after_release)
    );

    if speakers::nemotron_installed(&speakers::nemotron_dir()) {
        speakers::release_warm_models();
        let nemotron_stamp = speakers::nemotron_dir().join(".verified");
        let _ = std::fs::remove_file(&nemotron_stamp);
        verify::clear_memory_cache();
        verify::reset_hash_stats();
        let (nemotron_cold, model) = time(speakers::load_nemotron);
        let model = model.expect("Nemotron loads");
        let nemotron_cold_stats = verify::hash_stats();
        drop(model);

        verify::reset_hash_stats();
        let (nemotron_warm, model) = time(speakers::load_nemotron);
        let model = model.expect("Nemotron loads");
        let nemotron_warm_stats = verify::hash_stats();
        drop(model);

        speakers::release_warm_models();
        let (nemotron_after_release, model) = time(speakers::load_nemotron);
        drop(model);
        eprintln!(
            "NEMOTRON cold load {:.1}ms ({} files, {} bytes hashed); warm cached load {:.3}ms ({} bytes); release -> load {:.1}ms",
            ms(nemotron_cold),
            nemotron_cold_stats.files,
            nemotron_cold_stats.bytes,
            ms(nemotron_warm),
            nemotron_warm_stats.bytes,
            ms(nemotron_after_release)
        );
    }

    let clip = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/transcription/audio/splice-00-af_heart.ogg");
    let samples = fixture_tests::clip_samples(&clip);
    preload_live_model(NANO_MODEL, "en");
    let (decode, words) = time(|| transcribe_samples_blocking(NANO_MODEL, "en", &samples, &[]));
    let words = words.unwrap();
    release_live_models_now();
    speakers::release_warm_models();
    let (diarizer_cold, _) = time(|| {
        let embedder = speakers::load_embedder(&embedder_path).unwrap();
        let nemotron = speakers::load_nemotron();
        (embedder, nemotron)
    });
    let (diarizer_warm, _) = time(|| {
        let embedder = speakers::load_embedder(&embedder_path).unwrap();
        let nemotron = speakers::load_nemotron();
        (embedder, nemotron)
    });
    let first_segment_ms = 3_000.0;
    let decode_ms = ms(decode);
    let before_caption = first_segment_ms + ms(diarizer_cold) + decode_ms;
    let after_cold_caption = first_segment_ms + decode_ms;
    let warm_caption = first_segment_ms + decode_ms;
    eprintln!(
        "SYNTHETIC meeting (first segment closes 3000ms after start): decode {:.1}ms ({} words); diarizer warm {:.2}ms cold {:.1}ms; first caption warm ~{:.0}ms, cold-after-release ~{:.0}ms (warming over the 3000ms capture), before-style blocking preload+diarizer ~{:.0}ms",
        decode_ms,
        words.len(),
        ms(diarizer_warm),
        ms(diarizer_cold),
        warm_caption,
        after_cold_caption,
        before_caption
    );
}
