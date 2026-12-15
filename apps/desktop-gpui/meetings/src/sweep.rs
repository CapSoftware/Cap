use crate::levels::{FRAME, RATE};

pub const SWEEP_FRAME: usize = FRAME;
pub const SWEEP_ABOVE_QUIET_DB: f32 = 10.0;
pub const SWEEP_MIN_DB: f32 = -65.0;
pub const SWEEP_MAX_DB: f32 = -40.0;
pub const SWEEP_JOIN_FRAMES: usize = 10;
pub const SWEEP_MIN_MS: u64 = 800;
pub const SWEEP_MIN_SPEECH_FRAMES: usize = 14;
pub const SWEEP_COVERED: f64 = 0.3;
pub const SWEEP_HEARD_SLACK_MS: u64 = 400;
pub const SWEEP_PAD_SAMPLES: u64 = RATE as u64 / 4;
pub const SWEEP_MAX_SAMPLES: u64 = RATE as u64 * 25;
pub const SWEEP_READ_SAMPLES: u64 = RATE as u64 * 30;

fn ms_to_samples(ms: u64) -> u64 {
    ms.saturating_mul(u64::from(RATE)) / 1000
}

fn samples_to_ms(samples: u64) -> u64 {
    samples.saturating_mul(1000) / u64::from(RATE)
}

pub fn uncovered(start: u64, end: u64, spans: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut spans: Vec<(u64, u64)> = spans
        .iter()
        .filter(|(a, b)| *b > start && *a < end)
        .copied()
        .collect();
    spans.sort_unstable();
    uncovered_sorted(start, end, &spans)
}

fn uncovered_sorted(start: u64, end: u64, spans: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut at = start;
    let limit = spans.partition_point(|(a, _)| *a < end);
    for (a, b) in &spans[..limit] {
        if *b <= start {
            continue;
        }
        if *a > at {
            out.push((at, (*a).min(end)));
        }
        at = at.max(*b);
        if at >= end {
            break;
        }
    }
    if at < end {
        out.push((at, end));
    }
    out
}

fn overlap_ms(start: u64, end: u64, spans: &[(u64, u64)]) -> u64 {
    spans
        .iter()
        .map(|(a, b)| end.min(*b).saturating_sub(start.max(*a)))
        .sum()
}

pub fn within_track(missing: Vec<(u64, u64)>, end: u64) -> Vec<(u64, u64)> {
    missing
        .into_iter()
        .filter(|(start, _)| *start < end)
        .map(|(start, len)| (start, len.min(end - start)))
        .collect()
}

pub fn sweep_missing(
    levels: &[(u64, f32)],
    heard: &[(u64, u64)],
    call: &[(u64, u64)],
    waiting: &[(u64, u64)],
) -> Vec<(u64, u64)> {
    let mut sounding: Vec<f32> = levels
        .iter()
        .map(|(_, db)| *db)
        .filter(|db| *db > -100.0)
        .collect();
    if sounding.is_empty() {
        return Vec::new();
    }
    let quiet_at = sounding.len() / 20;
    let (_, quiet, _) = sounding.select_nth_unstable_by(quiet_at, |a, b| a.total_cmp(b));
    let quiet = *quiet;
    let track_end = levels
        .iter()
        .map(|(at, _)| at + SWEEP_FRAME as u64)
        .max()
        .unwrap_or(0);
    let threshold = (quiet + SWEEP_ABOVE_QUIET_DB).clamp(SWEEP_MIN_DB, SWEEP_MAX_DB);
    let mut stretches: Vec<(u64, u64, usize)> = Vec::new();
    let mut last_loud: Option<usize> = None;
    for (i, (at, db)) in levels.iter().enumerate() {
        if *db < threshold {
            continue;
        }
        let end = at + SWEEP_FRAME as u64;
        match (stretches.last_mut(), last_loud) {
            (Some(s), Some(prev))
                if i - prev <= SWEEP_JOIN_FRAMES
                    && *at <= s.1 + (SWEEP_JOIN_FRAMES * SWEEP_FRAME) as u64 =>
            {
                s.1 = end;
                s.2 += 1;
            }
            _ => stretches.push((*at, end, 1)),
        }
        last_loud = Some(i);
    }
    let mut covered: Vec<(u64, u64)> = heard
        .iter()
        .map(|(a, b)| {
            (
                a.saturating_sub(SWEEP_HEARD_SLACK_MS),
                b + SWEEP_HEARD_SLACK_MS,
            )
        })
        .collect();
    covered.sort_unstable();
    let mut loud: Vec<u64> = levels
        .iter()
        .filter(|(_, db)| *db >= threshold)
        .map(|(at, _)| *at)
        .collect();
    loud.sort_unstable();
    let loud_frames = |a_ms: u64, b_ms: u64| {
        let from = ms_to_samples(a_ms);
        let to = ms_to_samples(b_ms);
        let lo = loud.partition_point(|at| *at < from);
        let hi = loud.partition_point(|at| *at < to);
        hi - lo
    };
    let mut missing: Vec<(u64, u64)> = Vec::new();
    for (start, end, frames) in stretches {
        if frames < SWEEP_MIN_SPEECH_FRAMES {
            continue;
        }
        let (a, b) = (samples_to_ms(start), samples_to_ms(end));
        for (pa, pb) in uncovered_sorted(a, b, &covered) {
            let len = pb - pa;
            if len < SWEEP_MIN_MS || loud_frames(pa, pb) < SWEEP_MIN_SPEECH_FRAMES {
                continue;
            }
            let share = |spans: &[(u64, u64)]| overlap_ms(pa, pb, spans) as f64 / len as f64;
            if share(call) >= SWEEP_COVERED || share(waiting) > 0.0 {
                continue;
            }
            let (ps, pe) = (ms_to_samples(pa), ms_to_samples(pb));
            let from = ps.saturating_sub(SWEEP_PAD_SAMPLES);
            let to = (pe + SWEEP_PAD_SAMPLES)
                .min(track_end)
                .max(pe.min(track_end));
            match missing.last_mut() {
                Some((s, l)) if from <= *s + *l + RATE as u64 && to - *s <= SWEEP_MAX_SAMPLES => {
                    *l = (*l).max(to - *s);
                }
                _ => missing.push((from, to - from)),
            }
        }
    }
    missing
        .into_iter()
        .flat_map(|(s, l)| {
            (0..l.div_ceil(SWEEP_MAX_SAMPLES)).map(move |n| {
                let at = s + n * SWEEP_MAX_SAMPLES;
                (at, SWEEP_MAX_SAMPLES.min(s + l - at))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_ms(i: usize) -> u64 {
        samples_to_ms((i * SWEEP_FRAME) as u64)
    }

    fn levels(loud: &[(usize, usize)], count: usize) -> Vec<(u64, f32)> {
        (0..count)
            .map(|i| {
                let db = if loud.iter().any(|(a, b)| (*a..*b).contains(&i)) {
                    -30.0
                } else {
                    -70.0
                };
                ((i * SWEEP_FRAME) as u64, db)
            })
            .collect()
    }

    #[test]
    fn sweep_uses_prefix_counts_without_changing_results() {
        let track = levels(&[(100, 160), (300, 360), (500, 540)], 600);
        let heard = [
            (frame_ms(300), frame_ms(360)),
            (frame_ms(100) + 1_000, frame_ms(100) + 4_000),
        ];
        let missing = sweep_missing(&track, &heard, &[], &[]);
        assert!(!missing.is_empty());
        let res = sweep_missing(&track, &heard, &[], &[]);
        assert_eq!(res, missing);
    }

    fn reference(
        levels: &[(u64, f32)],
        heard: &[(u64, u64)],
        call: &[(u64, u64)],
        waiting: &[(u64, u64)],
    ) -> Vec<(u64, u64)> {
        let mut sounding: Vec<f32> = levels
            .iter()
            .map(|(_, db)| *db)
            .filter(|db| *db > -100.0)
            .collect();
        if sounding.is_empty() {
            return Vec::new();
        }
        sounding.sort_by(f32::total_cmp);
        let track_end = levels
            .iter()
            .map(|(at, _)| at + SWEEP_FRAME as u64)
            .max()
            .unwrap_or(0);
        let quiet = sounding[sounding.len() / 20];
        let threshold = (quiet + SWEEP_ABOVE_QUIET_DB).clamp(SWEEP_MIN_DB, SWEEP_MAX_DB);
        let mut stretches: Vec<(u64, u64, usize)> = Vec::new();
        let mut last_loud: Option<usize> = None;
        for (i, (at, db)) in levels.iter().enumerate() {
            if *db < threshold {
                continue;
            }
            let end = at + SWEEP_FRAME as u64;
            match (stretches.last_mut(), last_loud) {
                (Some(s), Some(prev))
                    if i - prev <= SWEEP_JOIN_FRAMES
                        && *at <= s.1 + (SWEEP_JOIN_FRAMES * SWEEP_FRAME) as u64 =>
                {
                    s.1 = end;
                    s.2 += 1;
                }
                _ => stretches.push((*at, end, 1)),
            }
            last_loud = Some(i);
        }
        let covered: Vec<(u64, u64)> = heard
            .iter()
            .map(|(a, b)| {
                (
                    a.saturating_sub(SWEEP_HEARD_SLACK_MS),
                    b + SWEEP_HEARD_SLACK_MS,
                )
            })
            .collect();
        let loud_frames = |a_ms: u64, b_ms: u64| {
            let (from, to) = (ms_to_samples(a_ms), ms_to_samples(b_ms));
            levels
                .iter()
                .filter(|(at, db)| *at >= from && *at < to && *db >= threshold)
                .count()
        };
        let mut missing: Vec<(u64, u64)> = Vec::new();
        for (start, end, frames) in stretches {
            if frames < SWEEP_MIN_SPEECH_FRAMES {
                continue;
            }
            let (a, b) = (samples_to_ms(start), samples_to_ms(end));
            for (pa, pb) in uncovered(a, b, &covered) {
                let len = pb - pa;
                if len < SWEEP_MIN_MS || loud_frames(pa, pb) < SWEEP_MIN_SPEECH_FRAMES {
                    continue;
                }
                let share = |spans: &[(u64, u64)]| overlap_ms(pa, pb, spans) as f64 / len as f64;
                if share(call) >= SWEEP_COVERED || share(waiting) > 0.0 {
                    continue;
                }
                let (ps, pe) = (ms_to_samples(pa), ms_to_samples(pb));
                let from = ps.saturating_sub(SWEEP_PAD_SAMPLES);
                let to = (pe + SWEEP_PAD_SAMPLES)
                    .min(track_end)
                    .max(pe.min(track_end));
                match missing.last_mut() {
                    Some((s, l))
                        if from <= *s + *l + RATE as u64 && to - *s <= SWEEP_MAX_SAMPLES =>
                    {
                        *l = (*l).max(to - *s);
                    }
                    _ => missing.push((from, to - from)),
                }
            }
        }
        missing
            .into_iter()
            .flat_map(|(s, l)| {
                (0..l.div_ceil(SWEEP_MAX_SAMPLES)).map(move |n| {
                    let at = s + n * SWEEP_MAX_SAMPLES;
                    (at, SWEEP_MAX_SAMPLES.min(s + l - at))
                })
            })
            .collect()
    }

    #[test]
    fn optimized_sweep_matches_the_previous_sweep_on_varied_inputs() {
        let mut state = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for case in 0..60 {
            let count = 120 + (next() % 500) as usize;
            let mut lv = Vec::with_capacity(count);
            let mut loud_or_silent = Vec::new();
            let mut i = 0;
            while i < count {
                let run = 1 + (next() % 80) as usize;
                let db = [-70.0, -55.0, -46.0, -43.0, -30.0, -10.0][(next() % 6) as usize];
                for k in 0..run.min(count - i) {
                    loud_or_silent.push((i + k, db));
                }
                i += run;
            }
            for (at, db) in loud_or_silent {
                lv.push(((at * SWEEP_FRAME) as u64, db));
            }
            let mut spans = |limit: u64| -> Vec<(u64, u64)> {
                let mut v = Vec::new();
                for _ in 0..(next() % 20) {
                    let start = (next() % (limit * 1000 / 16 + 1)) as u64;
                    let len = (next() % 4_000) as u64;
                    v.push((start, start + len));
                }
                v.sort_unstable();
                v
            };
            let heard = spans(count as u64 * 30);
            let call = spans(count as u64 * 30);
            let waiting = spans(count as u64 * 30);
            assert_eq!(
                sweep_missing(&lv, &heard, &call, &waiting),
                reference(&lv, &heard, &call, &waiting),
                "case {case}"
            );
        }
    }
}
