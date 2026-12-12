use cap_project::{CursorClickEvent, auto_zoom::generate_auto_zoom_segments};
use std::{hint::black_box, time::Instant};

fn main() {
    for count in [100, 600, 2_400] {
        let clicks: Vec<_> = (0..count)
            .map(|index| CursorClickEvent {
                active_modifiers: Vec::new(),
                cursor_num: 0,
                cursor_id: String::new(),
                time_ms: f64::from(index) * 6_000.0 + 1_000.0,
                down: true,
            })
            .collect();
        let duration = f64::from(count) * 6.0;
        let run = || generate_auto_zoom_segments(black_box(&clicks), duration, 2.0);
        let zooms = run();
        assert_eq!(zooms.len(), clicks.len());
        for (zoom, click) in zooms.iter().zip(&clicks) {
            assert_eq!(zoom.start, (click.time_ms - 300.0) / 1000.0);
            assert_eq!(zoom.end, (click.time_ms + 2500.0) / 1000.0);
        }
        let mut samples = [0; 11];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..32 {
                black_box(run());
            }
            *sample = start.elapsed().as_nanos() / 32;
        }
        samples.sort_unstable();
        println!(
            "{count} zooms: {} ns per generation",
            samples[samples.len() / 2]
        );
    }
}
