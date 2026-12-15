use cap_notes::{Document, Editor, Pos, Selection};
use std::{hint::black_box, time::Instant};
fn main() {
    for size in [1, 50, 500] {
        let neighbor = "Review **recording** and [link](https://cap.so). ".repeat(size);
        let mut editor = Editor::new(Document::from_markdown(&format!(
            "{neighbor}\n\nEdits\n\n{neighbor}"
        )));
        editor.set_selection(Selection::caret(Pos::new(1, 5)));
        let mut run = || {
            black_box(editor.insert_text("x"));
            black_box(editor.undo());
        };

        let mut samples = [0; 15];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..64 {
                run();
            }
            *sample = start.elapsed().as_nanos() / 64;
        }
        assert_eq!(editor.document().blocks[1].text, "Edits");
        samples.sort_unstable();
        println!("{size}: {} ns", samples[samples.len() / 2]);
    }
}
