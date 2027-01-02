use cap_meetings::transcript::{LogLine, Source, Transcript, Utterance, Word, append_jsonl};
use std::{error::Error, time::Instant};

fn line(index: usize) -> LogLine {
    let start_ms = index as u64 * 3000;
    let text = "We can send the updated draft on Friday";
    LogLine::Upsert {
        utterance: Utterance {
            id: format!("line-{index}"),
            source: if index.is_multiple_of(2) {
                Source::Mic
            } else {
                Source::System
            },
            start_ms,
            end_ms: start_ms + 2800,
            text: text.into(),
            is_final: true,
            words: text
                .split_whitespace()
                .enumerate()
                .map(|(i, word)| {
                    let start_ms = start_ms + i as u64 * 350;
                    Word {
                        text: word.into(),
                        start_ms,
                        end_ms: start_ms + 350,
                    }
                })
                .collect(),
            ..Default::default()
        },
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    for (count, late, deletes) in [
        (2400, 0, 0),
        (2400, 0, 240),
        (1200, 120, 0),
        (2400, 240, 0),
        (2400, 1200, 0),
        (4800, 2400, 0),
    ] {
        let path = dir.path().join(format!("{count}-{late}-{deletes}.jsonl"));
        let (repairs, live): (Vec<_>, Vec<_>) =
            (0..count).partition(|i| i % 2 == 0 && *i < late * 2);
        let mut lines = Vec::new();
        for index in live.into_iter().chain(repairs) {
            lines.push(line(index));
            if deletes > 0 && (index + 1) % (count / deletes) == 0 {
                lines.push(LogLine::Delete {
                    ids: vec![format!("line-{index}")],
                });
            }
        }
        append_jsonl(&path, &lines)?;
        let mut expected = Transcript::new();
        for entry in lines {
            expected.apply(entry);
        }
        let mut timings = Vec::new();
        for _ in 0..11 {
            let start = Instant::now();
            let (loaded, report) = Transcript::load_jsonl(&path)?;
            timings.push(start.elapsed());
            assert_eq!(report.skipped, 0);
            assert_eq!(report.lines, count + deletes);
            assert!(loaded == expected);
            for u in expected.utterances() {
                assert!(loaded.get(&u.id) == Some(u));
            }
        }
        timings.sort_unstable();
        println!(
            "{count} lines, {late} late, {deletes} deletes, median {:?}",
            timings[5]
        );
    }
    Ok(())
}
