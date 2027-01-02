use cap_notes::{Document, Editor};
use std::{hint::black_box, time::Instant};

fn main() {
    for blocks in [100, 1_000] {
        for (name, prefix) in [("ASCII", "Review"), ("Unicode", "Révision")] {
            let text = format!(
                "{prefix} the recording with the team before we publish the new release.\n\n"
            )
            .repeat(blocks);
            let editor = Editor::new(Document::from_markdown(&text));
            for query in ["RECORDING", "missing"] {
                let search = || editor.find(black_box(query), false);
                let found = search();
                if query == "missing" {
                    assert!(found.is_empty());
                } else {
                    assert_eq!(found.len(), blocks);
                    let start = prefix.len() + " the ".len();
                    for (block, hit) in found.iter().enumerate() {
                        assert_eq!(hit.block, block);
                        assert_eq!(hit.range, start..start + query.len());
                    }
                }
                let mut samples = [0; 21];
                for sample in &mut samples {
                    let start = Instant::now();
                    for _ in 0..32 {
                        black_box(search());
                    }
                    *sample = start.elapsed().as_nanos() / 32;
                }
                samples.sort_unstable();
                println!(
                    "{blocks} {name} blocks, {query}: {} ns/search",
                    samples[samples.len() / 2]
                );
            }
        }
    }
}
