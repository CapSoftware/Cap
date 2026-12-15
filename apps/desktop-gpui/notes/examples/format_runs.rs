use cap_notes::{Block, BlockId, Mark, Span};
use std::{hint::black_box, time::Instant};
fn main() {
    for size in [10, 100, 500] {
        let block = Block::paragraph(BlockId(1), "item ".repeat(size)).with_spans(
            (0..size)
                .map(|i| Span {
                    range: i * 5..i * 5 + 4,
                    mark: Mark::Bold,
                })
                .collect(),
        );
        let run = || black_box(&block).runs();

        let runs = run();
        assert_eq!(runs.len(), size * 2);
        for (i, run) in runs.iter().enumerate() {
            assert_eq!(run.marks.contains(&Mark::Bold), i % 2 == 0);
        }
        let mut samples = [0; 15];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..16 {
                black_box(run());
            }
            *sample = start.elapsed().as_nanos() / 16;
        }

        samples.sort_unstable();
        println!("{size}: {} ns", samples[samples.len() / 2]);
    }
}
