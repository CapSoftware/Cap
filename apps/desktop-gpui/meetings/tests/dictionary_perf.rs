use cap_meetings::dictionary::{Corrector, Entry, builtins};
use std::{hint::black_box, time::Instant};

#[test]
#[ignore = "release benchmark"]
fn dictionary_perf() {
    let mut entries = builtins();
    entries.extend([
        Entry::new("OpenAI").with_sounds_like(&["open ai"]),
        Entry::new("Karl"),
        Entry::new("Fjord Labs"),
        Entry::new("iPhone"),
    ]);
    let corrector = Corrector::new(&entries);
    let words = "Carl shared (Kapp's) demo with Fjord labs. We should review open ai on Friday."
        .split_whitespace()
        .collect::<Vec<_>>()
        .repeat(300);
    let mut fixed = words.iter().map(|word| word.to_string()).collect();
    assert_eq!(corrector.apply_strings(&mut fixed), 1200);
    assert_eq!(
        fixed,
        "Karl shared (Cap's) demo with Fjord Labs. We should review OpenAI on Friday."
            .split_whitespace()
            .collect::<Vec<_>>()
            .repeat(300)
    );

    let mut samples = [0; 11];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..10 {
            black_box(corrector.fixes(black_box(&words)));
        }
        *sample = start.elapsed().as_micros();
    }
    samples.sort_unstable();
    println!("median {} us per 10 runs", samples[5]);
}
