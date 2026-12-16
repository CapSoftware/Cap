use std::hint::black_box;
use std::time::Instant;

use cap_notes::{Block, BlockId, BlockKind, Document, Editor, Mark, Pos, Selection, Span};

fn make_code_block(lines: usize, indented: bool) -> Document {
    let mut text = String::with_capacity(lines * 48);
    for i in 0..lines {
        if i > 0 {
            text.push('\n');
        }
        if indented {
            text.push_str("    ");
        }
        text.push_str(&format!("let value_{i:04} = compute_metric(input_{i:04});"));
    }
    Document::from_blocks(vec![Block::new(
        BlockId(1),
        BlockKind::Code {
            language: "rust".to_string(),
        },
        text,
    )])
}

fn make_formatted_transcript(mentions: usize, with_spans: bool) -> Document {
    let mut text = String::with_capacity(mentions * 64);
    let mut spans = Vec::new();
    for i in 0..mentions {
        if i > 0 {
            text.push(' ');
        }
        let s0 = text.len();
        text.push_str("Person 2");
        let s1 = text.len();
        if with_spans && i % 2 == 0 {
            spans.push(Span {
                range: s0..s1,
                mark: Mark::Bold,
            });
        }
        text.push_str(" confirmed item ");
        let s2 = text.len();
        text.push_str(&format!("#{i} on the roadmap"));
        let s3 = text.len();
        if with_spans && i % 3 == 0 {
            spans.push(Span {
                range: s2..s3,
                mark: Mark::Italic,
            });
        }
        text.push('.');
    }
    Document::from_blocks(vec![Block::paragraph(BlockId(1), text).with_spans(spans)])
}

fn measure<S, F>(name: &str, iters: usize, mut setup: S, mut run: F)
where
    S: FnMut() -> Editor,
    F: FnMut(&mut Editor),
{
    let mut warm = setup();
    run(&mut warm);

    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let mut editor = setup();
        let start = Instant::now();
        run(&mut editor);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        black_box(&editor);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let median = samples[samples.len() / 2];
    println!(
        "{name:<36} median={median:9.4} ms  best={:9.4} ms",
        samples[0]
    );
}

fn main() {
    let code_2k = make_code_block(2_000, false);
    let len_2k = code_2k.blocks[0].len();
    measure(
        "shift_code_indent_2k_lines",
        15,
        || {
            let mut ed = Editor::new(code_2k.clone());
            ed.set_selection(Selection::new(Pos::new(0, 0), Pos::new(0, len_2k)));
            ed
        },
        |ed| {
            black_box(ed.indent());
        },
    );

    let code_2k_ind = make_code_block(2_000, true);
    let len_2k_ind = code_2k_ind.blocks[0].len();
    measure(
        "shift_code_outdent_2k_lines",
        15,
        || {
            let mut ed = Editor::new(code_2k_ind.clone());
            ed.set_selection(Selection::new(Pos::new(0, 0), Pos::new(0, len_2k_ind)));
            ed
        },
        |ed| {
            black_box(ed.outdent());
        },
    );

    let code_5k = make_code_block(5_000, false);
    let len_5k = code_5k.blocks[0].len();
    measure(
        "shift_code_indent_5k_lines",
        9,
        || {
            let mut ed = Editor::new(code_5k.clone());
            ed.set_selection(Selection::new(Pos::new(0, 0), Pos::new(0, len_5k)));
            ed
        },
        |ed| {
            black_box(ed.indent());
        },
    );

    let plain_2k = make_formatted_transcript(2_000, false);
    measure(
        "rename_token_2k_plain",
        15,
        || Editor::new(plain_2k.clone()),
        |ed| {
            black_box(ed.rename_token("Person 2", "Kristen"));
        },
    );

    let rich_500 = make_formatted_transcript(500, true);
    measure(
        "rename_token_500_formatted",
        9,
        || Editor::new(rich_500.clone()),
        |ed| {
            black_box(ed.rename_token("Person 2", "Kristen"));
        },
    );

    let rich_1500 = make_formatted_transcript(1_500, true);
    measure(
        "rename_token_1500_formatted",
        5,
        || Editor::new(rich_1500.clone()),
        |ed| {
            black_box(ed.rename_token("Person 2", "Kristen"));
        },
    );

    let rich_1k = make_formatted_transcript(1_000, true);
    measure(
        "replace_all_1k_formatted",
        7,
        || Editor::new(rich_1k.clone()),
        |ed| {
            black_box(ed.replace_all("Person 2", true, "Kristen"));
        },
    );
}
