use std::collections::HashSet;
use std::time::{Duration, Instant};

use cap_meetings::transcript::{LogLine, Source, Transcript, Utterance};
use gpui::{
    AppContext as _, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    WeakEntity, div, px, size,
};

use super::{
    style::Palette,
    transcript::{self, TranscriptView, build_rows},
};
use crate::theme::Theme;

fn fixture(turns: usize) -> (Transcript, Utterance) {
    let mut transcript = Transcript::new();
    for i in 0..turns {
        let source = if i % 2 == 0 {
            Source::Mic
        } else {
            Source::System
        };
        let speaker = (i % 3 == 0).then(|| format!("Jordan {}", i % 5));
        let utterance = Utterance {
            id: format!("u{i}"),
            source,
            speaker,
            speaker_id: (i % 3 != 0).then_some((i % 4) as u32 + 1),
            start_ms: i as u64 * 4_000,
            end_ms: i as u64 * 4_000 + 3_000,
            text: format!(
                "Line number {i} discusses the quarterly roadmap and key decisions for the team."
            ),
            is_final: true,
            ..Utterance::default()
        };
        transcript.apply(LogLine::Upsert { utterance });
    }
    let partial = Utterance {
        id: "live".into(),
        source: Source::Mic,
        speaker: None,
        speaker_id: Some(1),
        start_ms: turns as u64 * 4_000,
        end_ms: turns as u64 * 4_000 + 1_000,
        text: "streaming words".into(),
        is_final: false,
        ..Utterance::default()
    };
    transcript.apply(LogLine::Upsert {
        utterance: partial.clone(),
    });
    (transcript, partial)
}

fn percentile(samples: &mut [f64], pct: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    let index = ((samples.len() - 1) as f64 * pct).round() as usize;
    samples[index]
}

fn report(label: &str, mut micros: Vec<f64>) {
    let mean = micros.iter().sum::<f64>() / micros.len() as f64;
    let p50 = percentile(&mut micros, 0.5);
    let p95 = percentile(&mut micros, 0.95);
    println!(
        "transcript-perf {label} n={} mean={mean:.1}us p50={p50:.1}us p95={p95:.1}us",
        micros.len()
    );
}

fn micros(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1_000_000.
}

fn turns_env() -> usize {
    std::env::var("CAP_PERF_TURNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000)
}

#[test]
#[ignore = "manual transcript row benchmark"]
fn transcript_rows_bench() {
    let turns = turns_env();
    let (mut transcript, mut partial) = fixture(turns);
    let hidden = HashSet::new();
    let rows = build_rows(&transcript, None, Some("Alex"), &hidden);
    println!(
        "transcript-perf rows fixture turns={turns} rows={} row_bytes={}",
        rows.len(),
        rows.len() * std::mem::size_of::<transcript::TRow>()
    );
    let mut build = Vec::new();
    let mut prefix = Vec::new();
    let mut old = rows;
    for tick in 0..30 {
        partial.text = format!(
            "Streaming tick {tick} updates the live caption with a few more words from the call."
        );
        transcript.apply(LogLine::Upsert {
            utterance: partial.clone(),
        });
        let started = Instant::now();
        let new = build_rows(&transcript, None, Some("Alex"), &hidden);
        build.push(micros(started.elapsed()));
        let started = Instant::now();
        let common = transcript::common_prefix(&old, &new);
        prefix.push(micros(started.elapsed()));
        assert_eq!(common + 1, old.len(), "only the last turn changes");
        old = new;
    }
    report("build_rows", build);
    report("common_prefix", prefix);
}

struct BenchHost {
    transcript: Entity<TranscriptView>,
}

impl Render for BenchHost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.transcript.clone())
    }
}

fn tick_transcript(transcript: &mut Transcript, partial: &mut Utterance, tick: usize) {
    partial.text = format!(
        "Streaming tick {tick} updates the live caption with a few more words from the call."
    );
    transcript.apply(LogLine::Upsert {
        utterance: partial.clone(),
    });
}

#[gpui::test]
#[ignore = "manual transcript render/update benchmark"]
fn transcript_ui_bench(cx: &mut TestAppContext) {
    let turns = turns_env();
    let (mut transcript, mut partial) = fixture(turns);
    let palette = Palette::new(&Theme::light());
    let (host, cx) = cx.add_window_view(|_, cx| BenchHost {
        transcript: cx.new(|cx| TranscriptView::new(WeakEntity::new_invalid(), palette, cx)),
    });
    cx.simulate_resize(size(px(900.), px(700.)));
    cx.run_until_parked();
    let view = host.read_with(cx, |h, _| h.transcript.clone());
    view.update(cx, |t, cx| {
        t.set_width(900., cx);
        t.load_for_test(&transcript, cx);
        t.set_live_for_test(cx);
    });
    cx.run_until_parked();
    let rows = transcript::build_rows(&transcript, None, Some("Alex"), &HashSet::new()).len();
    println!("transcript-perf ui fixture turns={turns} rows={rows}");

    for tick in 0..5 {
        tick_transcript(&mut transcript, &mut partial, tick);
        view.update(cx, |t, cx| t.stream_for_test(&transcript, cx));
        cx.run_until_parked();
    }

    transcript::perf_stats::reset();
    let mut update_us = Vec::new();
    let mut draw_us = Vec::new();
    for tick in 0..40 {
        tick_transcript(&mut transcript, &mut partial, tick);
        let started = Instant::now();
        view.update(cx, |t, cx| t.stream_for_test(&transcript, cx));
        update_us.push(micros(started.elapsed()));
        let started = Instant::now();
        cx.run_until_parked();
        draw_us.push(micros(started.elapsed()));
    }
    report("stream_update", update_us.clone());
    report("stream_draw", draw_us.clone());
    let stats = transcript::perf_stats::snapshot();
    println!(
        "transcript-perf stream_stats ticks=40 rows_built_per_tick={:.1} rendered_rows_per_tick={:.1} find_scans={}",
        stats.rows_built as f64 / 40.,
        stats.rendered_rows as f64 / 40.,
        stats.find_scanned_rows
    );

    view.update(cx, |t, cx| t.select_for_test(1, 5, cx));
    cx.run_until_parked();
    transcript::perf_stats::reset();
    let mut selection_us = Vec::new();
    for _ in 0..20 {
        view.update(cx, |t, cx| t.changed(cx));
        let started = Instant::now();
        cx.run_until_parked();
        selection_us.push(micros(started.elapsed()));
    }
    report("selection_redraw", selection_us);
    let stats = transcript::perf_stats::snapshot();
    println!(
        "transcript-perf selection_stats frames=20 rendered_rows_per_frame={:.1}",
        stats.rendered_rows as f64 / 20.
    );

    let started = Instant::now();
    view.update_in(cx, |t, window, cx| t.find_for_test("line", window, cx));
    cx.run_until_parked();
    println!(
        "transcript-perf find_open first_scan_and_draw={:.1}us",
        micros(started.elapsed())
    );

    transcript::perf_stats::reset();
    let mut find_draw_us = Vec::new();
    for _ in 0..20 {
        view.update(cx, |t, cx| t.changed(cx));
        let started = Instant::now();
        cx.run_until_parked();
        find_draw_us.push(micros(started.elapsed()));
    }
    report("find_redraw", find_draw_us);
    let stats = transcript::perf_stats::snapshot();
    println!(
        "transcript-perf find_redraw_stats frames=20 rendered_rows_per_frame={:.1} match_checks_per_frame={:.1} query_reads_per_frame={:.1}",
        stats.rendered_rows as f64 / 20.,
        stats.find_match_checks as f64 / 20.,
        stats.find_query_reads as f64 / 20.
    );

    transcript::perf_stats::reset();
    let mut find_stream_update = Vec::new();
    let mut find_stream_draw = Vec::new();
    for tick in 100..120 {
        tick_transcript(&mut transcript, &mut partial, tick);
        let started = Instant::now();
        view.update(cx, |t, cx| t.stream_for_test(&transcript, cx));
        find_stream_update.push(micros(started.elapsed()));
        let started = Instant::now();
        cx.run_until_parked();
        find_stream_draw.push(micros(started.elapsed()));
    }
    report("find_stream_update", find_stream_update);
    report("find_stream_draw", find_stream_draw);
    let stats = transcript::perf_stats::snapshot();
    println!(
        "transcript-perf find_stream_stats ticks=20 scanned_rows_per_tick={:.1} rows_built_per_tick={:.1}",
        stats.find_scanned_rows as f64 / 20.,
        stats.rows_built as f64 / 20.
    );
}
