use cap_notes::Editor;
use std::{hint::black_box, time::Instant};
fn main() {
    for size in [1, 8, 128] {
        let input = "Résumé 👋 ".repeat(size);
        let mut editor = Editor::default();
        let mut run = || {
            black_box(editor.insert_text(black_box(&input)));
            black_box(editor.undo());
        };

        let mut samples = [0; 15];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..256 {
                run();
            }
            *sample = start.elapsed().as_nanos() / 256;
        }
        assert!(editor.document().blocks[0].is_empty());
        samples.sort_unstable();
        println!("{size}: {} ns", samples[samples.len() / 2]);
    }
}
