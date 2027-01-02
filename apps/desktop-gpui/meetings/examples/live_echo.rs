use std::time::Instant;

use cap_meetings::transcript::{EchoConfig, Source, Transcript, Utterance, Word};

fn line(source: Source, start_ms: u64, text: &str) -> Utterance {
    let words: Vec<_> = text
        .split_whitespace()
        .enumerate()
        .map(|(i, word)| Word {
            text: word.into(),
            start_ms: start_ms + i as u64 * 350,
            end_ms: start_ms + (i as u64 + 1) * 350,
        })
        .collect();
    Utterance {
        id: format!("{source:?}-{start_ms}"),
        source,
        start_ms,
        end_ms: words.last().unwrap().end_ms,
        text: text.into(),
        is_final: true,
        words,
        ..Default::default()
    }
}

fn main() {
    const QUESTION: &str = "Can you send us the updated release schedule today?";
    const ANSWER: &str = "I will share the revised dates with everyone after lunch.";
    for minutes in [15, 60, 120] {
        let pairs = minutes * 6;
        let mut transcript = Transcript::new();
        let config = EchoConfig::default();
        let mut removed = 0;
        let mut trimmed = 0;
        let mut latencies = Vec::new();
        let start = Instant::now();
        for i in 0..pairs {
            let at = i * 10_000;
            let call = line(Source::System, at, QUESTION);
            let mic = match i % 10 {
                0 => line(Source::Mic, at + 80, QUESTION),
                1 => line(Source::Mic, at + 80, &format!("{QUESTION} Yes.")),
                _ => line(Source::Mic, at + 4_000, ANSWER),
            };
            let lines = if i % 3 == 0 { [mic, call] } else { [call, mic] };
            for line in lines {
                let tick = Instant::now();
                transcript.upsert(line);
                let report = transcript.suppress_echo_in(&config, &[(0, u64::MAX)]);
                removed += report.removed.len();
                trimmed += report.trimmed.len();
                latencies.push(tick.elapsed());
            }
        }
        let elapsed = start.elapsed();
        assert_eq!(removed, pairs as usize / 10);
        assert_eq!(trimmed, removed);
        assert_eq!(transcript.len(), pairs as usize * 2 - removed);
        latencies.sort_unstable();
        let p95 = latencies[latencies.len() * 95 / 100];
        println!(
            "{minutes} min, {} updates, {elapsed:?} total, {p95:?} p95",
            latencies.len()
        );
    }
}
