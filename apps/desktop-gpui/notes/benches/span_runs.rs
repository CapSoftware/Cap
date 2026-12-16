use std::{hint::black_box, ops::Range, time::Instant};

use cap_notes::{Block, BlockId, Mark, MarkSet, Run, Span};

mod baseline {
    use super::*;

    fn marks_covering(spans: &[Span], range: Range<usize>) -> MarkSet {
        let mut set = MarkSet::new();
        for span in spans {
            let covers = if range.is_empty() {
                span.range.start <= range.start && range.start < span.range.end
            } else {
                span.range.start <= range.start && span.range.end >= range.end
            };
            if covers {
                set.insert(span.mark.clone());
            }
        }
        set
    }

    pub fn runs(block: &Block) -> Vec<Run> {
        let len = block.text.len();
        if len == 0 {
            return Vec::new();
        }
        let mut cuts = vec![0, len];
        for span in &block.spans {
            cuts.push(span.range.start.min(len));
            cuts.push(span.range.end.min(len));
        }
        cuts.sort_unstable();
        cuts.dedup();
        cuts.windows(2)
            .map(|pair| Run {
                range: pair[0]..pair[1],
                marks: marks_covering(&block.spans, pair[0]..pair[1]),
            })
            .collect()
    }
}

fn make_block(span_count: usize) -> Block {
    let text_len = span_count * 12;
    let mut block = Block::paragraph(BlockId(1), "a".repeat(text_len));
    let marks = [
        Mark::Bold,
        Mark::Italic,
        Mark::Underline,
        Mark::Strike,
        Mark::Code,
    ];
    let mut spans = Vec::with_capacity(span_count);
    for i in 0..span_count {
        let start = i * 10;
        let end = (start + 35).min(text_len);
        let mark = if i % 10 == 0 {
            Mark::Link {
                url: format!("https://example.com/{i}"),
            }
        } else {
            marks[i % marks.len()].clone()
        };
        spans.push(Span {
            range: start..end,
            mark,
        });
    }
    block.spans = spans;
    block
}

fn median(samples: &mut [u128]) -> f64 {
    samples.sort_unstable();
    samples[samples.len() / 2] as f64 / 1_000_000.0
}

fn main() {
    println!("workload,median_before_ms,median_after_ms,speedup");

    for (name, count, warmups, measured) in [
        ("runs-200-spans", 200usize, 5usize, 25usize),
        ("runs-1000-spans", 1_000, 5, 25),
        ("runs-5000-spans", 5_000, 3, 11),
    ] {
        let block = make_block(count);
        let expected = baseline::runs(&block);
        let actual = block.runs();
        assert_eq!(expected, actual, "{name}");

        let mut before_ns = Vec::with_capacity(measured);
        let mut after_ns = Vec::with_capacity(measured);

        for sample in 0..(warmups + measured) {
            let run_before = || {
                let start = Instant::now();
                black_box(baseline::runs(black_box(&block)));
                start.elapsed().as_nanos()
            };
            let run_after = || {
                let start = Instant::now();
                black_box(black_box(&block).runs());
                start.elapsed().as_nanos()
            };
            let (old, new) = if sample % 2 == 0 {
                let old = run_before();
                (old, run_after())
            } else {
                let new = run_after();
                (run_before(), new)
            };
            if sample >= warmups {
                before_ns.push(old);
                after_ns.push(new);
            }
        }

        let b_ms = median(&mut before_ns);
        let a_ms = median(&mut after_ns);
        println!("{name},{b_ms:.4},{a_ms:.4},{:.2}x", b_ms / a_ms);
    }
}
