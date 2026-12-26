use cap_meetings::transcript::{Transcript, Utterance};
use std::{hint::black_box, time::Instant};

#[test]
#[ignore = "release benchmark"]
fn search_perf() {
    let mut transcript = Transcript::new();
    for i in 0..1200 {
        let text = match i % 10 {
            0 => "Review Budget and budget again",
            1 => "José sent the updates yesterday",
            _ => "We should schedule the next planning session for Thursday afternoon.",
        };
        transcript.upsert(Utterance {
            id: i.to_string(),
            start_ms: i * 3000,
            text: text.into(),
            is_final: true,
            ..Default::default()
        });
    }
    let queries = ["BÜDGET", "jose", "missing"];
    for (offset, query) in queries.iter().enumerate() {
        let hits = transcript.search(query);
        assert_eq!(hits.len(), if offset == 2 { 0 } else { 120 });
        for (i, hit) in hits.iter().enumerate() {
            assert_eq!(hit.utterance_id, (10 * i + offset).to_string());
            assert_eq!(hit.byte_range, if offset == 0 { (7, 13) } else { (0, 5) });
            assert_eq!(hit.snippet, transcript.get(&hit.utterance_id).unwrap().text);
        }
    }

    let mut samples = [0; 11];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..20 {
            black_box(queries.map(|q| transcript.search(black_box(q))));
        }
        *sample = start.elapsed().as_micros();
    }
    samples.sort_unstable();
    println!("median {} us per 20 runs", samples[5]);
}
