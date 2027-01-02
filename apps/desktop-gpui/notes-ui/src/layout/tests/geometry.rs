use super::*;
use cap_notes::{BlockId, Document, Editor};
use std::{hint::black_box, sync::Arc, time::Instant};

// Fixed advances and wraps isolate geometry from platform font selection.
fn fixture(text: &str, mut shaped: LineLayout, columns: usize) -> BlockLayout {
    shaped.len = text.len();
    let mut wrapped = WrappedLine::default();
    *wrapped = Arc::new(gpui::WrappedLineLayout {
        unwrapped_layout: Arc::new(shaped),
        ..Default::default()
    });
    let offsets: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
    let rows = offsets
        .chunks(columns)
        .enumerate()
        .map(|(i, chunk)| Row {
            line: 0,
            start: chunk[0],
            end: offsets
                .get((i + 1) * columns)
                .copied()
                .unwrap_or(text.len()),
            x0: (i * columns) as f32 * 7.,
            width: chunk.len() as f32 * 7.,
            top: i as f32 * 18.,
        })
        .collect();
    BlockLayout {
        key: LayoutKey {
            wrap_width: 0,
            epoch: 0,
            marked: None,
            hover: None,
        },
        text: text.to_owned().into(),
        lines: vec![wrapped],
        line_starts: vec![0],
        rows,
        metrics: metrics(&Block::paragraph(BlockId(1), text), &NotesTheme::light()),
        content_height: 0.,
        ascent: 0.,
        descent: 0.,
        x_height: 0.,
        cap_height: 0.,
        decor: Vec::new(),
        marked: None,
    }
}

// cargo test --release -p cap-notes-ui find_geometry -- --ignored --nocapture
#[test]
#[ignore = "release microbenchmark"]
fn find_geometry() {
    let meeting = "The team will ship on Friday. Alex will share the release with design and review the rollout plan at the daily standup. ";
    for (name, text, query, count, repeats) in [
        ("small", "Review the agenda".to_owned(), "agenda", 1, 200000),
        ("meeting", meeting.to_owned(), "the", 100, 200),
        ("dense-6", meeting.repeat(52), "e", 1, 5),
        ("dense-18", meeting.repeat(156), "e", 1, 2),
        ("dense-24", meeting.repeat(208), "e", 1, 2),
        ("rtl", "שלום עולם ".repeat(100), "שלום", 1, 100),
    ] {
        let mut editor = Editor::new(Document::new());
        editor.paste_plain(&text);
        let hits = editor.find(query, false);
        assert!(!hits.is_empty());
        let mut indices: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
        if name == "rtl" {
            indices.reverse();
        }
        let glyphs: Vec<_> = indices
            .iter()
            .enumerate()
            .map(|(i, &index)| (index, i as f32 * 7.))
            .collect();
        let blocks: Vec<_> = (0..count)
            .map(|_| {
                fixture(
                    &text,
                    line(&glyphs, glyphs.len() as f32 * 7.),
                    if name == "rtl" { indices.len() } else { 80 },
                )
            })
            .collect();
        let pass = |hash: &mut Option<u64>| {
            for block in &blocks {
                let mut highlights = block.ranges(hits.len() > 1);
                for hit in &hits {
                    let rects = black_box(highlights.rects(hit.range.clone()));
                    if let Some(h) = hash {
                        for (a, b, c, d) in rects {
                            for x in [a, b, c, d] {
                                *h = h.wrapping_mul(16777619) ^ u64::from(x.to_bits());
                            }
                        }
                    }
                }
            }
        };
        let mut hash = Some(0);
        pass(&mut hash);
        let start = Instant::now();
        for _ in 0..repeats {
            pass(&mut None);
        }
        let ns = start.elapsed().as_nanos() as f64 / f64::from(repeats);
        println!(
            "BENCH {name} {} {} {:016x} {ns:.3}",
            text.len() * count,
            hits.len() * count,
            hash.unwrap()
        );
    }
}

fn check(block: &BlockLayout, ranges: impl IntoIterator<Item = Range<usize>>) {
    let mut highlights = block.ranges(true);
    for range in ranges {
        let mut expected = Vec::new();
        for (i, row) in block.rows.iter().enumerate() {
            for (x0, x1) in block.row_spans(i, range.clone()) {
                expected.push((x0, row.top, x1, row.top + block.metrics.line_height));
            }
        }
        assert_eq!(highlights.rects(range.clone()), expected, "{range:?}");
        assert_eq!(block.range_rects(range.clone()), expected, "{range:?}");
    }
}

#[test]
fn wrapped_clusters_and_range_boundaries() {
    for text in ["", "a", "tiny", &"é🙂e\u{301}fi".repeat(12)] {
        let mut cluster = 0;
        let glyphs: Vec<_> = text
            .char_indices()
            .enumerate()
            .map(|(i, (index, ch))| {
                if ch != '\u{301}' && ch != 'i' {
                    cluster = index;
                }
                (cluster, i as f32 * 7.)
            })
            .collect();
        let block = fixture(text, line(&glyphs, glyphs.len() as f32 * 7.), 12);
        let len = text.len();
        check(&block, [0..len, len..len, 0..0, 0..len / 2, len / 2..len]);
        if len > 64 {
            check(&block, [6..9, 0..2, 2..6, 6..25, 4..20, 1..len - 1]);
        }
    }
}

#[test]
fn randomized_ranges_match_linear_row_scan() {
    let mut seed = 0x5eed_u64;
    let mut pick = |limit: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize % limit
    };
    for case in 0..2048 {
        let n = 64 + pick(128);
        let mut glyphs: Vec<_> = (0..n)
            .map(|i| (i - pick(2).min(i), i as f32 * 7.))
            .collect();
        match case % 4 {
            1 => glyphs.reverse(),
            2 => glyphs.swap(0, n - 1),
            _ => {}
        }
        let mut shaped = line(&glyphs, n as f32 * 7.);
        if case % 4 == 3 {
            let mut tail = shaped.runs[0].glyphs.split_off(1 + pick(n - 1));
            if pick(2) == 1 {
                tail.reverse();
            }
            shaped.runs.push(ShapedRun {
                font_id: FontId(1),
                glyphs: tail,
            });
        }
        let block = fixture(&"x".repeat(n), shaped, 5 + pick(40));
        let ranges = (0..8).map(|_| {
            let (a, b) = (pick(n + 1), pick(n + 1));
            a.min(b)..a.max(b)
        });
        check(&block, ranges);
        let mut highlights = block.ranges(true);
        highlights.rects(0..n);
        assert_eq!(highlights.ordered, [Some(case % 4 == 0)]);
    }
}

#[test]
fn lines_use_independent_order_checks_and_byte_offsets() {
    let text = "a".repeat(80);
    let glyphs: Vec<_> = (0..80).map(|i| (i, i as f32 * 7.)).collect();
    let mut block = fixture(&text, line(&glyphs, 560.), 20);
    let mut rtl = line(&glyphs, 560.);
    for glyph in &mut rtl.runs[0].glyphs {
        glyph.index = 79 - glyph.index;
    }
    let second = fixture(&text, rtl, 80);
    block.lines.extend(second.lines);
    block.line_starts.push(81);
    block.rows.push(Row {
        line: 1,
        start: 81,
        end: 161,
        top: 72.,
        x0: 0.,
        width: 560.,
    });
    block.text = format!("{text}\n{text}").into();
    check(&block, [79..83, 80..81, 81..161, 0..161, 20..21]);
    let mut highlights = block.ranges(true);
    highlights.rects(0..161);
    assert_eq!(highlights.ordered, [Some(true), Some(false)]);

    block.lines.swap(0, 1);
    check(&block, [79..83, 81..82, 90..161, 0..161]);
}

#[test]
fn reversed_and_out_of_bounds_ranges_match_linear_scan() {
    let text = "x".repeat(80);
    let len = text.len();
    let glyphs: Vec<_> = (0..len).map(|i| (i, i as f32 * 7.)).collect();
    let block = fixture(&text, line(&glyphs, 560.), 20);
    check(
        &block,
        [
            len - 1..1,
            len + 1..len - 1,
            len..len + 1,
            len + 1..usize::MAX,
            len - 2..len + 10,
            0..usize::MAX,
        ],
    );
}

#[test]
fn duplicate_cluster_at_wrap_with_empty_row_matches_linear_scan() {
    let text = "x".repeat(80);
    let mut x = 0.;
    let glyphs: Vec<_> = (0..80)
        .map(|i| {
            // Two glyphs share the first byte index after the wrap.
            let glyph = (if i == 41 { 40 } else { i }, x);
            x += [3., 9., 5.5][i % 3];
            glyph
        })
        .collect();
    let mut block = fixture(&text, line(&glyphs, x), 40);
    let boundary = glyphs[40].1;
    block.rows[0].width = boundary;
    block.rows[1].x0 = boundary;
    block.rows[1].width = x - boundary;
    block.rows[1].top = 36.;
    block.rows.insert(
        1,
        Row {
            line: 0,
            start: 40,
            end: 40,
            x0: boundary,
            width: 0.,
            top: 18.,
        },
    );
    check(
        &block,
        [39..40, 40..41, 40..40, 39..41, 41..42, 40..43, 0..80],
    );
}
