use cap_notes::Document;
use std::{hint::black_box, time::Instant};
fn main() {
    for size in [50, 500, 1500] {
        let input = "Review the recording with Zoë before sending the update to the team.\n\n- **Owner** Sam\n\n".repeat(size);
        let run = || Document::from_markdown(black_box(&input));

        let doc = run();
        assert_eq!(doc.blocks.len(), size * 2);
        for pair in doc.blocks.as_chunks::<2>().0 {
            assert!(pair[0].spans.is_empty());
            assert_eq!(pair[1].spans.len(), 1);
        }
        let mut samples = [0; 15];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..8 {
                black_box(run());
            }
            *sample = start.elapsed().as_nanos() / 8;
        }

        samples.sort_unstable();
        println!("{size}: {} ns", samples[samples.len() / 2]);
    }
}
