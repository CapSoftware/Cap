use std::{collections::VecDeque, time::Duration};

use gpui::profiler::{FrameTimingCollector, set_frame_trace_enabled};
use serde::Serialize;

const MAX_FRAMES: usize = 240;
const RECYCLE_AFTER_FRAMES: usize = 1024;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frames {
    #[serde(skip)]
    pub draw_ms: Vec<f64>,
    pub count: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub peak_ms: Option<f64>,
    pub dirty_to_draw_count: usize,
    pub dirty_to_draw_p95_ms: Option<f64>,
    pub dirty_to_draw_peak_ms: Option<f64>,
}

struct Sample {
    draw_ms: f64,
    dirty_to_draw_ms: Option<f64>,
}

pub struct Trace {
    acquired: bool,
    collector: FrameTimingCollector,
    buffered_frames: usize,
    recent: VecDeque<Sample>,
}

impl Default for Trace {
    fn default() -> Self {
        Self::new()
    }
}

impl Trace {
    pub fn new() -> Self {
        Self {
            acquired: set_frame_trace_enabled(true),
            collector: FrameTimingCollector::new(),
            buffered_frames: 0,
            recent: VecDeque::with_capacity(MAX_FRAMES),
        }
    }

    pub fn collect(&mut self) -> Frames {
        let timings = self.collector.collect_unseen();
        self.buffered_frames = self.buffered_frames.saturating_add(timings.len());
        // GPUI advances the cursor but retains up to 16 MiB of timings. Disabling
        // tracing frees that buffer and resets the sequence shared by all collectors.
        if self.acquired && self.buffered_frames >= RECYCLE_AFTER_FRAMES {
            set_frame_trace_enabled(false);
            self.acquired = set_frame_trace_enabled(true);
            self.collector = FrameTimingCollector::new();
            self.buffered_frames = 0;
        }
        update(
            &mut self.recent,
            timings.iter().map(|frame| Sample {
                draw_ms: milliseconds(frame.draw_duration()),
                dirty_to_draw_ms: frame.dirty_to_draw_duration().map(milliseconds),
            }),
        )
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        if self.acquired {
            set_frame_trace_enabled(false);
        }
    }
}

fn milliseconds(duration: Duration) -> f64 {
    ((duration.as_nanos() + 5_000) / 10_000) as f64 / 100.0
}

fn percentile(sorted: &[f64], rank: usize) -> Option<f64> {
    let index = (sorted.len() * rank).div_ceil(100).checked_sub(1)?;
    sorted.get(index).copied()
}

fn update(recent: &mut VecDeque<Sample>, samples: impl ExactSizeIterator<Item = Sample>) -> Frames {
    let skip = samples.len().saturating_sub(MAX_FRAMES);
    for sample in samples.skip(skip) {
        if recent.len() == MAX_FRAMES {
            let _ = recent.pop_front();
        }
        recent.push_back(sample);
    }
    let draw_ms: Vec<_> = recent.iter().map(|sample| sample.draw_ms).collect();
    let mut sorted = draw_ms.clone();
    let mut dirty: Vec<_> = recent
        .iter()
        .filter_map(|sample| sample.dirty_to_draw_ms)
        .collect();
    sorted.sort_unstable_by(f64::total_cmp);
    dirty.sort_unstable_by(f64::total_cmp);
    Frames {
        count: draw_ms.len(),
        draw_ms,
        p50_ms: percentile(&sorted, 50),
        p95_ms: percentile(&sorted, 95),
        peak_ms: sorted.last().copied(),
        dirty_to_draw_count: dirty.len(),
        dirty_to_draw_p95_ms: percentile(&dirty, 95),
        dirty_to_draw_peak_ms: dirty.last().copied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ms: usize) -> Sample {
        Sample {
            draw_ms: ms as f64,
            dirty_to_draw_ms: None,
        }
    }

    #[test]
    fn idle_windows_have_no_estimated_timings() {
        let frames = update(&mut VecDeque::new(), std::iter::empty());
        assert!(frames.draw_ms.is_empty());
        assert_eq!(frames.count, 0);
        assert_eq!(frames.p50_ms, None);
        assert_eq!(frames.p95_ms, None);
        assert_eq!(frames.peak_ms, None);
        assert_eq!(frames.dirty_to_draw_p95_ms, None);
    }

    #[test]
    fn nearest_rank_keeps_chart_order_and_excludes_unobserved_invalidations() {
        let mut recent = VecDeque::new();
        let frames = update(
            &mut recent,
            (1_u16..=20).rev().map(|value| Sample {
                draw_ms: f64::from(value),
                dirty_to_draw_ms: (value == 2).then_some(5.45),
            }),
        );
        assert_eq!(frames.draw_ms[0], 20.0);
        assert_eq!(frames.draw_ms[19], 1.0);
        assert_eq!(frames.p50_ms, Some(10.0));
        assert_eq!(frames.p95_ms, Some(19.0));
        assert_eq!(frames.peak_ms, Some(20.0));
        assert_eq!(frames.dirty_to_draw_count, 1);
        assert_eq!(frames.dirty_to_draw_p95_ms, Some(5.45));
        assert_eq!(frames.dirty_to_draw_peak_ms, Some(5.45));
        let report = serde_json::to_value(&frames).unwrap();
        assert_eq!(report["p95Ms"], 19.0);
        assert_eq!(report["count"], 20);
        assert!(report.get("drawMs").is_none());
    }

    #[test]
    fn history_survives_quiet_polls_and_evicts_old_frames_across_batches() {
        let mut recent = VecDeque::new();
        let initial = update(&mut recent, (0..500).map(sample));
        assert_eq!(initial.count, 240);
        assert_eq!(initial.draw_ms[0], 260.0);
        let next = update(&mut recent, (500..503).map(sample));
        assert_eq!(next.draw_ms[0], 263.0);
        assert_eq!(next.peak_ms, Some(502.0));
        assert_eq!(
            update(&mut recent, std::iter::empty()).draw_ms,
            next.draw_ms
        );
    }

    #[test]
    fn rounds_draw_times_to_hundredths_of_a_millisecond() {
        assert_eq!(milliseconds(Duration::from_nanos(2_034_999)), 2.03);
        assert_eq!(milliseconds(Duration::from_nanos(2_035_000)), 2.04);
    }
}
