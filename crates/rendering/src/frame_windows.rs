use std::ops::Range;

/// Below this many windows a linear scan beats the binary search
/// (see `window_index`).
const BINARY_SEARCH_MIN_WINDOWS: usize = 32;

/// The frames an export renders: every frame of the timeline, or sparse
/// windows sampled from it in one pass so decoders, layers and the encoder
/// are set up once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameWindows {
    windows: Vec<Range<u32>>,
    /// True when `windows` is sorted by start, non-empty and
    /// non-overlapping — the invariant `new` establishes, recorded once at
    /// construction so lookups never re-derive it.
    normalised: bool,
}

impl FrameWindows {
    pub fn all(total_frames: u32) -> Self {
        Self::new(std::iter::once(0..total_frames).collect())
    }

    pub fn new(windows: Vec<Range<u32>>) -> Self {
        let mut windows: Vec<Range<u32>> = windows
            .into_iter()
            .filter(|window| window.start < window.end)
            .collect();
        windows.sort_by_key(|window| window.start);
        windows.dedup_by(|next, previous| {
            if next.start <= previous.end {
                previous.end = previous.end.max(next.end);
                true
            } else {
                false
            }
        });
        Self {
            windows,
            normalised: true,
        }
    }

    pub fn clamped_to(self, total_frames: u32) -> Self {
        Self::new(
            self.windows
                .into_iter()
                .map(|window| window.start.min(total_frames)..window.end.min(total_frames))
                .collect(),
        )
    }

    pub fn windows(&self) -> &[Range<u32>] {
        &self.windows
    }

    pub fn first(&self) -> Option<u32> {
        self.windows.first().map(|window| window.start)
    }

    pub fn end(&self) -> u32 {
        self.windows.last().map_or(0, |window| window.end)
    }

    pub fn len(&self) -> u32 {
        self.windows
            .iter()
            .map(|window| window.end - window.start)
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub fn contains(&self, frame: u32) -> bool {
        self.window_index(frame).is_some()
    }

    pub fn next_after(&self, frame: u32) -> Option<u32> {
        let index = self.window_index(frame)?;
        let window = &self.windows[index];
        if frame + 1 < window.end {
            Some(frame + 1)
        } else {
            self.windows.get(index + 1).map(|next| next.start)
        }
    }

    /// Index of the window containing `frame`, `None` if there is none.
    ///
    /// For normalised windows (sorted, non-empty, non-overlapping — the
    /// invariant `new` establishes) only the last window starting at or
    /// before `frame` can contain it, so a binary search over the starts
    /// suffices and a miss means the frame is in a gap. Non-normalised
    /// values (only constructible in tests) keep the original linear scan,
    /// so the result is identical for every possible `self.windows`.
    ///
    /// The binary search only pays off once the list is long enough: every
    /// production path builds few windows (a normal export is one window,
    /// export estimates sample 1–4, previews at most 16), where a linear
    /// scan over a handful of ranges beats `partition_point`'s overhead.
    /// Small normalised lists therefore keep the linear scan too, and the
    /// search takes over where it wins.
    fn window_index(&self, frame: u32) -> Option<usize> {
        if self.windows.is_empty() {
            return None;
        }
        if self.normalised && self.windows.len() > BINARY_SEARCH_MIN_WINDOWS {
            let index = self.windows.partition_point(|window| window.start <= frame);
            let index = index.checked_sub(1)?;
            return self.windows[index].contains(&frame).then_some(index);
        }
        self.windows
            .iter()
            .position(|window| window.contains(&frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_walked_in_order_and_jump_between_them() {
        let windows = FrameWindows::new(vec![40..42, 0..3, 10..12, 12..13, 5..5]);
        assert_eq!(windows.windows(), &[0..3, 10..13, 40..42]);
        assert_eq!(windows.first(), Some(0));
        assert_eq!(windows.len(), 8);
        assert_eq!(windows.end(), 42);
        let mut walked = Vec::new();
        let mut next = windows.first();
        while let Some(frame) = next {
            walked.push(frame);
            next = windows.next_after(frame);
        }
        assert_eq!(walked, vec![0, 1, 2, 10, 11, 12, 40, 41]);
        assert_eq!(windows.next_after(7), None);
    }

    /// The linear scan the binary search replaced. Kept as the reference the
    /// public lookups must match for every frame.
    fn linear_contains(windows: &[Range<u32>], frame: u32) -> bool {
        windows.iter().any(|window| window.contains(&frame))
    }

    fn linear_next_after(windows: &[Range<u32>], frame: u32) -> Option<u32> {
        let index = windows.iter().position(|window| window.contains(&frame))?;
        let window = &windows[index];
        if frame + 1 < window.end {
            Some(frame + 1)
        } else {
            windows.get(index + 1).map(|next| next.start)
        }
    }

    fn assert_matches_linear(windows: FrameWindows) {
        let stored = windows.windows().to_vec();
        for frame in 0..=stored.iter().map(|window| window.end).max().unwrap_or(0) {
            assert_eq!(
                windows.contains(frame),
                linear_contains(&stored, frame),
                "contains({frame})"
            );
            assert_eq!(
                windows.next_after(frame),
                linear_next_after(&stored, frame),
                "next_after({frame})"
            );
        }
    }

    #[test]
    fn lookups_match_linear_scan_for_every_frame() {
        let cases: Vec<Vec<Range<u32>>> = vec![
            vec![],
            vec![0..1],
            vec![0..10],
            vec![5..6],
            vec![40..42, 0..3, 10..12, 12..13, 5..5],
            (0..64).map(|i| i * 100..i * 100 + 7).collect(),
            (0..64)
                .map(|i| 10_000 - i * 100..10_007 - i * 100)
                .collect(),
            vec![10..20, 20..30, 5..12, 100..200],
        ];
        for case in cases {
            assert_matches_linear(FrameWindows::new(case));
        }
        assert_matches_linear(FrameWindows::all(0));
        assert_matches_linear(FrameWindows::all(1));
        assert_matches_linear(FrameWindows::all(300));
        assert_matches_linear(FrameWindows::new(vec![0..10, 20..30, 50..60]).clamped_to(25));
        assert_matches_linear(FrameWindows::new(vec![0..10, 20..30, 50..60]).clamped_to(0));
    }

    #[test]
    fn lookups_match_linear_scan_for_unnormalised_windows() {
        // `new` normalises, so build the raw state directly to prove the
        // fallback keeps hand-built (unsorted/overlapping) lists correct.
        let cases: Vec<Vec<Range<u32>>> = vec![
            vec![40..42, 0..3, 10..13],
            vec![10..30, 15..20, 0..5],
            vec![10..30, 15..20, 0..5, 25..35],
            vec![100..110, 0..50, 60..70],
            vec![50..60, 10..20],
        ];
        for case in cases {
            assert_matches_linear(FrameWindows {
                windows: case,
                normalised: false,
            });
        }
    }

    #[test]
    #[ignore = "manual benchmark; run with: cargo test -p cap-rendering --release frame_window_lookup_benchmark -- --ignored --nocapture"]
    fn frame_window_lookup_benchmark() {
        use std::time::Instant;

        // Sparse export fixture: 10,000 one-frame windows spread over a
        // 1,000,000-frame timeline.
        let windows = FrameWindows::new((0..10_000).map(|i| i * 100..i * 100 + 1).collect());
        assert_eq!(windows.len(), 10_000);

        let frames: Vec<u32> = (0..windows.len()).map(|i| 500_000 + i * 2).collect();
        // Answer with the new lookup, then check against the linear scan so a
        // wrong candidate cannot silently win the benchmark.
        let expected: Vec<Option<u32>> = frames.iter().map(|&f| windows.next_after(f)).collect();
        let linear_stored = windows.windows().to_vec();
        let linear_expected: Vec<Option<u32>> = frames
            .iter()
            .map(|&f| linear_next_after(&linear_stored, f))
            .collect();
        assert_eq!(expected, linear_expected);

        let started = Instant::now();
        let mut sink = 0u64;
        for frame in &frames {
            sink += windows.next_after(*frame).unwrap_or(0) as u64;
        }
        let elapsed = started.elapsed();
        let per_lookup_ns = elapsed.as_nanos() as f64 / frames.len() as f64;
        println!(
            "FrameWindows::next_after: {} lookups in {:?} ({:.1} ns/lookup, sink={})",
            frames.len(),
            elapsed,
            per_lookup_ns,
            sink
        );
        assert!(sink > 0);
    }

    #[test]
    fn clamping_drops_windows_past_the_end() {
        let windows = FrameWindows::new(vec![0..10, 20..30, 50..60]).clamped_to(25);
        assert_eq!(windows.windows(), &[0..10, 20..25]);
        assert!(FrameWindows::all(0).is_empty());
        assert_eq!(FrameWindows::all(7).next_after(6), None);
    }
}
