use cap_meetings::sources::{SourceTurn, Tuning, link};
use std::{hint::black_box, time::Instant};

#[test]
#[ignore = "release benchmark"]
fn sources_perf() {
    let turns: Vec<_> = (0..900)
        .map(|i| SourceTurn {
            speaker: ["José Reyes", "Jane Brown", "Sarah Chen"][i % 3],
            text: match i {
                257 => "We agreed to postpone the Montréal warehouse relocation until August.",
                704 => "Can you confirm our contract covers the new insurance premium?",
                _ => [
                    "I think we should look into this again before we decide.",
                    "The team will check the numbers and report back on Friday.",
                    "We'll review the status of the project in our next meeting.",
                    "The budget for 2026 is still under discussion with finance.",
                ][i % 4],
            },
        })
        .collect();
    let points = [
        "Postpone Montreal warehouse relocation until August",
        "contract covers insurance premium",
        "no matching evidence",
        "review project status",
    ];
    let links = link(&points, &turns, Tuning::default());
    assert_eq!(
        links
            .iter()
            .map(|l| l.map(|l| (l.turn, l.span)))
            .collect::<Vec<_>>(),
        [Some((257, 1)), Some((704, 1)), None, None]
    );
    println!("{links:?}");

    let mut samples = [0; 11];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..10 {
            black_box(link(
                black_box(&points),
                black_box(&turns),
                Tuning::default(),
            ));
        }
        *sample = start.elapsed().as_micros();
    }
    samples.sort_unstable();
    println!("median {} us per 10 runs", samples[5]);
}
