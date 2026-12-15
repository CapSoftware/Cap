use std::{hint::black_box, time::Instant};

#[path = "../src/teleprompter_window/playback.rs"]
mod playback;

use playback::{advance_playback_position, calculate_playback_speed, count_words};

const ROUNDS: usize = 7;
const TICKS_PER_ROUND: usize = 20_000;
const WARMUP_TICKS: usize = 1_000;
const MAXIMUM_SCROLL: f32 = 100_000.;
const WORDS_PER_MINUTE: u32 = 150;
const TICK_SECONDS: f32 = 0.016;

#[derive(Clone, Copy)]
enum WordCount {
    Recount,
    Cached(usize),
}

fn run(script: &str, mode: WordCount, ticks: usize) -> (f64, f32) {
    let mut position = 0.;
    let started = Instant::now();
    for _ in 0..ticks {
        let words = match mode {
            WordCount::Recount => count_words(black_box(script)),
            WordCount::Cached(words) => black_box(words),
        };
        let maximum = black_box(MAXIMUM_SCROLL);
        let speed = calculate_playback_speed(maximum, words, black_box(WORDS_PER_MINUTE));
        position = advance_playback_position(position, maximum, speed, black_box(TICK_SECONDS));
        black_box(position);
        if position >= maximum - 0.5 {
            position = 0.;
        }
    }
    let elapsed_ns = started.elapsed().as_secs_f64() * 1e9;
    (elapsed_ns / ticks as f64, black_box(position))
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn main() {
    let paragraph = "Record a clear demo and share the result with teammates.\n";
    let scenarios = [
        ("empty", String::new()),
        ("short", "A quick demo.".to_owned()),
        ("ascii-300", paragraph.repeat(30)),
        ("ascii-1500", paragraph.repeat(150)),
        ("ascii-10000", paragraph.repeat(1_000)),
        ("unicode-1500", "中文\u{3000}words\u{a0}👋\n".repeat(500)),
    ];

    println!(
        "Teleprompter playback calculation only; excludes layout, rendering, timers and recording."
    );
    println!(
        "{ROUNDS} alternating A/B rounds, {TICKS_PER_ROUND} ticks per round, {WARMUP_TICKS} warmup ticks per path."
    );
    println!(
        "Cached counts are constructed before timing; these are not whole-app CPU measurements."
    );
    println!(
        "scenario,words,bytes,before_ns_per_tick,after_ns_per_tick,saved_us_per_tick,saved_ms_per_second_at_62.5hz"
    );

    for (name, script) in scenarios {
        let words = count_words(&script);
        let before_warmup = run(&script, WordCount::Recount, WARMUP_TICKS);
        let after_warmup = run(&script, WordCount::Cached(words), WARMUP_TICKS);
        assert_eq!(before_warmup.1, after_warmup.1, "{name} warmup position");

        let mut before = [0.; ROUNDS];
        let mut after = [0.; ROUNDS];
        for round in 0..ROUNDS {
            let (old, new) = if round % 2 == 0 {
                (
                    run(&script, WordCount::Recount, TICKS_PER_ROUND),
                    run(&script, WordCount::Cached(words), TICKS_PER_ROUND),
                )
            } else {
                let new = run(&script, WordCount::Cached(words), TICKS_PER_ROUND);
                let old = run(&script, WordCount::Recount, TICKS_PER_ROUND);
                (old, new)
            };
            assert_eq!(old.1, new.1, "{name} round {round} position");
            before[round] = old.0;
            after[round] = new.0;
        }

        let before = median(&mut before);
        let after = median(&mut after);
        let saved_ns = before - after;
        println!(
            "{name},{words},{},{before:.2},{after:.2},{:.3},{:.3}",
            script.len(),
            saved_ns / 1_000.,
            saved_ns * 62.5 / 1_000_000.,
        );
    }
}
