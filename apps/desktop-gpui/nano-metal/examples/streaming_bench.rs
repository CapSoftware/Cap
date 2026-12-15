use cap_nano_metal::{Model, StreamMetrics, StreamOutcome};
use std::path::PathBuf;
use std::time::Instant;

const POLICY_MIN_SAMPLES: usize = 4 * 16_000;
const MAX_SAMPLES: usize = 30 * 16_000;

struct TickResult {
    ms: f64,
    words: Vec<String>,
    metrics: Option<StreamMetrics>,
    fallback: bool,
}

fn norm_words(words: &[cap_nano_metal::Word]) -> Vec<String> {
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

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx]
}

fn run_scenario(
    model: &mut Model,
    audio: &[f32],
    lang: Option<&str>,
    label: &str,
    tick_ms: usize,
    end_sec: usize,
    policy: bool,
) {
    let tick_step = tick_ms * 16;
    let ends: Vec<usize> = (1..=end_sec * 1000 / tick_ms)
        .map(|k| k * tick_step)
        .filter(|&n| n >= 16_000 && n <= audio.len() && n <= end_sec * 16_000)
        .collect();
    let mut before = Vec::new();
    let mut after = Vec::new();
    for &n in &ends {
        let start = Instant::now();
        let full = model.transcribe(&audio[..n], lang).unwrap();
        let full_ms = start.elapsed().as_secs_f64() * 1000.0;
        before.push(TickResult {
            ms: full_ms,
            words: norm_words(&full.words),
            metrics: None,
            fallback: false,
        });

        let use_streaming = !policy || n >= POLICY_MIN_SAMPLES;
        if use_streaming {
            let key = 0xbeef_0000;
            let start = Instant::now();
            let outcome = model.transcribe_streaming(key, &audio[..n], lang).unwrap();
            let stream_ms = start.elapsed().as_secs_f64() * 1000.0;
            match outcome {
                StreamOutcome::Transcript(t) => after.push(TickResult {
                    ms: stream_ms,
                    words: norm_words(&t.words),
                    metrics: Some(t.metrics),
                    fallback: false,
                }),
                StreamOutcome::Fallback => {
                    let fallback = model.transcribe(&audio[..n], lang).unwrap();
                    after.push(TickResult {
                        ms: stream_ms,
                        words: norm_words(&fallback.words),
                        metrics: None,
                        fallback: true,
                    });
                }
            }
        } else {
            // Production policy keeps short live windows on the exact full path.
            let start = Instant::now();
            let full = model.transcribe(&audio[..n], lang).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            after.push(TickResult {
                ms,
                words: norm_words(&full.words),
                metrics: None,
                fallback: false,
            });
        }
    }

    let before_total: f64 = before.iter().map(|r| r.ms).sum();
    let after_total: f64 = after.iter().map(|r| r.ms).sum();
    let mut b_sorted: Vec<f64> = before.iter().map(|r| r.ms).collect();
    let mut a_sorted: Vec<f64> = after.iter().map(|r| r.ms).collect();
    b_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    a_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());

    let mut encoded_frames = 0usize;
    let mut total_frames = 0usize;
    let mut window_t3 = 0usize;
    let mut decoded_tokens = 0usize;
    let mut reused_tokens = 0usize;
    let mut cold = 0usize;
    let mut warm = 0usize;
    let mut fallback_count = 0usize;
    for r in &after {
        if r.fallback {
            fallback_count += 1;
        }
        if let Some(m) = &r.metrics {
            encoded_frames += m.encoded_frames;
            total_frames += m.total_frames;
            decoded_tokens += m.decoded_tokens;
            reused_tokens += m.reused_tokens;
            if m.mode == "cold" {
                cold += 1;
            } else if m.mode == "warm" {
                warm += 1;
            }
        }
    }
    for &n in &ends {
        let t = n / 160;
        let t1 = (t - 1) / 2 + 1;
        let t2 = (t1 - 1) / 2 + 1;
        let t3 = (t2 - 1) / 2 + 1;
        window_t3 += t3;
    }
    let bucket = |min_ms: usize| -> f64 {
        let mut b = 0.0;
        let mut a = 0.0;
        for (n, (before_tick, after_tick)) in ends.iter().zip(before.iter().zip(after.iter())) {
            if n * 1000 / 16_000 >= min_ms {
                b += before_tick.ms;
                a += after_tick.ms;
            }
        }
        if a > 0.0 { b / a } else { 0.0 }
    };
    let bucket_speedups = [5usize, 10, 15, 20, 25]
        .iter()
        .map(|&s| format!(">={s}s:{:.2}x", bucket(s)))
        .collect::<Vec<_>>()
        .join(" ");
    let final_exact = before
        .last()
        .zip(after.last())
        .is_some_and(|(b, a)| b.words == a.words);
    let matching_ticks = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| b.words == a.words)
        .count();
    let final_prefix_match = before.last().zip(after.last()).is_some_and(|(b, a)| {
        let n = b.words.len().min(a.words.len());
        b.words[..n] == a.words[..n]
    });
    if !final_exact {
        if let (Some(b), Some(a)) = (before.last(), after.last()) {
            eprintln!("FINAL BEFORE: {}", b.words.join(" "));
            eprintln!("FINAL AFTER : {}", a.words.join(" "));
        }
    }

    println!(
        "=== {label} (tick={tick_ms}ms, window 1..{end_sec}s, ticks={}) ===",
        ends.len()
    );
    println!(
        "BEFORE  total={before_total:.1}ms  per-tick p50={:.1}ms p95={:.1}ms max={:.1}ms  encoder_frames={window_t3}",
        percentile(&b_sorted, 0.50),
        percentile(&b_sorted, 0.95),
        *b_sorted.last().unwrap_or(&0.0)
    );
    let reused_frames = total_frames.saturating_sub(encoded_frames);
    println!(
        "AFTER   total={after_total:.1}ms  per-tick p50={:.1}ms p95={:.1}ms max={:.1}ms  encoded_frames={encoded_frames} reused_frames={reused_frames} cold={cold} warm={warm} fallback={fallback_count}",
        percentile(&a_sorted, 0.50),
        percentile(&a_sorted, 0.95),
        *a_sorted.last().unwrap_or(&0.0)
    );
    println!(
        "SPEEDUP total={:.2}x  encoder_frames_ratio={:.2}x  tokens_decoded={decoded_tokens} tokens_reused={reused_tokens}  final_text_exact={final_exact} final_prefix_match={final_prefix_match} ticks_text_exact={matching_ticks}/{}  buckets=[{bucket_speedups}]",
        before_total / after_total,
        window_t3 as f64 / encoded_frames.max(1) as f64,
        after.len()
    );
}

fn main() {
    let dir = std::env::var("CAP_NANO_MODEL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap())
                .join("Library/Application Support/so.cap.desktop/transcription_models/cohere-nano-metal-v1")
        });
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: streaming_bench <raw-f32-16khz-mono> [language] [end_seconds]");
        std::process::exit(2);
    };
    let bytes = std::fs::read(path).expect("benchmark audio");
    let mut audio: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    if audio.len() > MAX_SAMPLES {
        audio.truncate(MAX_SAMPLES);
    }
    let lang = args.get(2).map(String::as_str);
    let end_sec = args
        .get(3)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(30)
        .min(audio.len() / 16_000)
        .min(30);

    let mut model = Model::load(&dir).expect("load Nano model");
    // Warm pipelines/shader compilation before timing.
    let _ = model.transcribe(&audio[..16_000.min(audio.len())], lang);
    let _ = model.transcribe_streaming(0xfeed_ffff, &audio[..16_000.min(audio.len())], lang);

    run_scenario(
        &mut model,
        &audio,
        lang,
        "growing window, streaming API",
        500,
        end_sec,
        false,
    );
    run_scenario(
        &mut model,
        &audio,
        lang,
        "growing window, streaming API",
        1000,
        end_sec,
        false,
    );
    run_scenario(
        &mut model,
        &audio,
        lang,
        "growing window, production policy",
        500,
        end_sec,
        true,
    );
}
