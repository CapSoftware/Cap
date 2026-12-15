use cap_nano_metal::{Model, StreamOutcome, Word};
use std::path::PathBuf;

fn model_dir() -> PathBuf {
    std::env::var("CAP_NANO_MODEL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap())
                .join("Library/Application Support/so.cap.desktop/transcription_models/cohere-nano-metal-v1")
        })
}

fn read_raw(path: &std::path::Path) -> Vec<f32> {
    std::fs::read(path)
        .unwrap()
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

fn speech_audio() -> Option<Vec<f32>> {
    std::env::var("CAP_NANO_TEST_AUDIO")
        .ok()
        .map(|p| read_raw(std::path::Path::new(&p)))
}

fn normalized(words: &[Word]) -> Vec<String> {
    words
        .iter()
        .map(|w| {
            w.text
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn close_text(a: &[String], b: &[String]) -> bool {
    if a == b {
        return true;
    }
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    if long.len() - short.len() > 2 {
        return false;
    }
    if short.is_empty() {
        return long.len() <= 2;
    }
    long.windows(short.len()).any(|w| w == short)
}

fn synthetic_audio(seconds: usize) -> Vec<f32> {
    let n = seconds * 16_000;
    (0..n)
        .map(|i| {
            let t = i as f32 / 16_000.0;
            let envelope = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 2.3 * t).sin();
            let speech_like = 0.3 * (2.0 * std::f32::consts::PI * 140.0 * t).sin()
                + 0.15 * (2.0 * std::f32::consts::PI * 420.0 * t).sin()
                + 0.05 * ((i as f32 * 12.9898).sin() * 43758.5453).fract();
            speech_like * envelope
        })
        .collect()
}

#[test]
#[ignore = "requires an installed Cohere Nano model (CAP_NANO_MODEL_DIR) and macOS 26 Metal"]
fn cold_streaming_matches_full_on_varied_audio() {
    let mut model = Model::load(&model_dir()).unwrap();
    let synth = synthetic_audio(6);
    let mut clips: Vec<(&str, Vec<f32>)> = vec![
        ("silence", vec![0.0; 16_000]),
        ("short-tone", synth[..3200].to_vec()),
        ("one-second", synth[..16_000].to_vec()),
        ("four-seconds", synth[..64_000].to_vec()),
        ("six-seconds", synth[80_000..].to_vec()),
    ];
    if let Some(speech) = speech_audio() {
        for (name, secs) in [("speech-1s", 1), ("speech-4s", 4), ("speech-6s", 6)] {
            let end = (secs * 16_000).min(speech.len());
            clips.push((name, speech[..end].to_vec()));
        }
    }
    for (i, (name, clip)) in clips.iter().enumerate() {
        let full = model.transcribe(clip, Some("en")).unwrap();
        let outcome = model
            .transcribe_streaming(0x1000 + i as u64, clip, Some("en"))
            .unwrap();
        if let StreamOutcome::Transcript(t) = outcome {
            let sw = normalized(&t.words);
            let fw = normalized(&full.words);
            assert_eq!(fw, sw, "cold streaming text differs on {name}");
            assert!(!t.metrics.mode.is_empty());
            assert_eq!(
                t.metrics.encoded_frames,
                t.metrics.total_frames - t.metrics.reused_frames
            );
        }
    }
}

#[test]
#[ignore = "requires an installed Cohere Nano model (CAP_NANO_MODEL_DIR) and macOS 26 Metal"]
fn growing_windows_reuse_prefix_across_delta_sizes() {
    let Some(audio) = speech_audio() else {
        eprintln!("skipping: set CAP_NANO_TEST_AUDIO to a raw 16 kHz f32 speech file");
        return;
    };
    let mut model = Model::load(&model_dir()).unwrap();
    let baseline = model
        .transcribe(&audio[..audio.len().min(8 * 16_000)], Some("en"))
        .unwrap();
    for (key, step) in [(1u64, 1600usize), (2, 3200), (3, 8000), (4, 16_000)] {
        let end = audio.len().min(8 * 16_000) / step * step;
        let mut last_words = Vec::new();
        let mut warm = 0;
        let mut reused_frames = 0;
        let mut encoded_frames = 0;
        let mut total_frames = 0;
        let mut n = 16_000.min(end);
        while n <= end {
            let outcome = model
                .transcribe_streaming(key, &audio[..n], Some("en"))
                .unwrap();
            match outcome {
                StreamOutcome::Transcript(t) => {
                    if t.metrics.mode == "warm" {
                        warm += 1;
                        reused_frames += t.metrics.reused_frames;
                        encoded_frames += t.metrics.encoded_frames;
                        total_frames += t.metrics.total_frames;
                    }
                    last_words = t.words;
                }
                StreamOutcome::Fallback => {
                    last_words = model.transcribe(&audio[..n], Some("en")).unwrap().words;
                }
            }
            n += step;
        }
        assert!(warm > 0);
        if total_frames > 0 {
            assert!(encoded_frames <= total_frames);
            if end / 1280 > 60 {
                assert!(
                    reused_frames > 0,
                    "warm ticks must reuse frozen encoder frames once the window is longer than the recompute tail"
                );
                assert!(encoded_frames < total_frames);
            }
        }
        let last_end = end.min(audio.len());
        let full = model.transcribe(&audio[..last_end], Some("en")).unwrap();
        let fw = normalized(&full.words);
        let sw = normalized(&last_words);
        assert!(
            close_text(&fw, &sw),
            "final growing window text differs for step {step}: full={fw:?} stream={sw:?}"
        );
        let cached = model
            .transcribe_streaming(key, &audio[..last_end], Some("en"))
            .unwrap();
        if let StreamOutcome::Transcript(t) = cached {
            assert_eq!(t.metrics.mode, "cached");
        }
    }
    let again = model
        .transcribe(&audio[..audio.len().min(8 * 16_000)], Some("en"))
        .unwrap();
    assert_eq!(baseline.words, again.words);
}

#[test]
#[ignore = "requires an installed Cohere Nano model (CAP_NANO_MODEL_DIR) and macOS 26 Metal"]
fn non_extension_windows_fall_back_and_reset_sessions() {
    let Some(audio) = speech_audio() else {
        eprintln!("skipping: set CAP_NANO_TEST_AUDIO to a raw 16 kHz f32 speech file");
        return;
    };
    let mut model = Model::load(&model_dir()).unwrap();
    let n = audio.len().min(8 * 16_000);
    let first = model
        .transcribe_streaming(7, &audio[..n - 32_000], Some("en"))
        .unwrap();
    assert!(matches!(
        first,
        StreamOutcome::Transcript(_) | StreamOutcome::Fallback
    ));
    let shifted = model
        .transcribe_streaming(7, &audio[16_000..n], Some("en"))
        .unwrap();
    assert_eq!(shifted, StreamOutcome::Fallback);
    let changed = model
        .transcribe_streaming(7, &audio[16_000..n], Some("fr"))
        .unwrap();
    assert!(matches!(
        changed,
        StreamOutcome::Transcript(_) | StreamOutcome::Fallback
    ));
    let full = model.transcribe(&audio[16_000..n], Some("fr")).unwrap();
    if let StreamOutcome::Transcript(t) = changed {
        assert!(
            close_text(&normalized(&full.words), &normalized(&t.words)),
            "language-change cold text differs"
        );
    }
}
