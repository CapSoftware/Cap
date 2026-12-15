use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    sync::{Arc, Mutex},
};

use cap_project::{ProjectConfiguration, XY};

use crate::{
    camera3d::Camera3DPrepareCache, layers::image::ImagePrepareCache, mask::MaskPrepareCache,
    shape::ShapePrepareCache, takeover::TakeoverPrepareCache, text::TextPrepareCache,
};

#[derive(Default)]
pub(crate) struct OverlayCaches {
    pub camera3d: Camera3DPrepareCache,
    pub takeover: TakeoverPrepareCache,
    pub masks: MaskPrepareCache,
    pub texts: TextPrepareCache,
    pub shapes: ShapePrepareCache,
    pub images: ImagePrepareCache,
}

pub(crate) struct OverlayKey {
    project: Arc<ProjectConfiguration>,
    output_size: XY<u32>,
}

impl OverlayKey {
    fn new(project: &Arc<ProjectConfiguration>, output_size: XY<u32>) -> Self {
        Self {
            project: Arc::clone(project),
            output_size,
        }
    }

    fn matches(&self, project: &Arc<ProjectConfiguration>, output_size: XY<u32>) -> bool {
        Arc::ptr_eq(&self.project, project) && self.output_size == output_size
    }
}

pub(crate) struct QueryScratch {
    heap: BinaryHeap<Reverse<(usize, usize, usize)>>,
}

impl Default for QueryScratch {
    fn default() -> Self {
        Self {
            heap: BinaryHeap::new(),
        }
    }
}

pub(crate) struct IntervalIndex {
    inclusive: bool,
    starts: Vec<f64>,
    ends: Vec<f64>,
    bounds: Vec<f64>,
    nodes: Vec<Vec<u32>>,
    base: usize,
}

impl IntervalIndex {
    pub(crate) fn inclusive(intervals: impl Iterator<Item = (f64, f64)>) -> Self {
        Self::build(intervals, true)
    }

    pub(crate) fn half_open(intervals: impl Iterator<Item = (f64, f64)>) -> Self {
        Self::build(intervals, false)
    }

    pub(crate) fn empty(half_open: bool) -> Self {
        Self::build(std::iter::empty(), !half_open)
    }

    fn build(intervals: impl Iterator<Item = (f64, f64)>, inclusive: bool) -> Self {
        let raw: Vec<(f64, f64)> = intervals.collect();
        let starts: Vec<f64> = raw.iter().map(|(start, _)| *start).collect();
        let ends: Vec<f64> = raw.iter().map(|(_, end)| *end).collect();
        let mut bounds = vec![f64::NEG_INFINITY, f64::INFINITY];
        let mut normalized = Vec::with_capacity(raw.len());
        for &(start, end) in &raw {
            let (start, end) = if inclusive {
                (
                    if start.is_nan() {
                        f64::NEG_INFINITY
                    } else {
                        normalize_zero(start)
                    },
                    if end.is_nan() {
                        f64::INFINITY
                    } else {
                        normalize_zero(end)
                    },
                )
            } else {
                (normalize_zero(start), normalize_zero(end))
            };
            let valid = if inclusive {
                start <= end
                    && !(start == f64::INFINITY && start == end)
                    && !(end == f64::NEG_INFINITY && start == end)
            } else {
                start.is_finite() && end.is_finite() && end > start
            };
            if valid {
                bounds.push(start);
                bounds.push(end);
                normalized.push(Some((start, end)));
            } else {
                normalized.push(None);
            }
        }
        bounds.sort_by(f64::total_cmp);
        bounds.dedup_by(|a, b| a.to_bits() == b.to_bits());
        let leaves = 2 * bounds.len() - 1;
        let base = leaves.next_power_of_two();
        let mut nodes: Vec<Vec<u32>> = vec![Vec::new(); 2 * base];
        for (position, interval) in normalized.iter().enumerate() {
            let Some((start, end)) = *interval else {
                continue;
            };
            let start_index = bounds
                .binary_search_by(|bound| bound.total_cmp(&start))
                .unwrap_or_else(|index| index);
            let end_index = bounds
                .binary_search_by(|bound| bound.total_cmp(&end))
                .unwrap_or_else(|index| index);
            let left = 2 * start_index;
            let right = if inclusive {
                2 * end_index + 1
            } else {
                2 * end_index
            };
            if left >= right {
                continue;
            }
            let mut left = left + base;
            let mut right = right + base;
            while left < right {
                if left & 1 == 1 {
                    nodes[left].push(position as u32);
                    left += 1;
                }
                if right & 1 == 1 {
                    right -= 1;
                    nodes[right].push(position as u32);
                }
                left >>= 1;
                right >>= 1;
            }
        }
        Self {
            inclusive,
            starts,
            ends,
            bounds,
            nodes,
            base,
        }
    }

    pub(crate) fn cell_at(&self, time: f64) -> Option<usize> {
        if !time.is_finite() {
            return None;
        }
        let time = normalize_zero(time);
        match self.bounds.binary_search_by(|bound| bound.total_cmp(&time)) {
            Ok(index) => Some(2 * index),
            Err(index) => {
                if index == 0 || index >= self.bounds.len() {
                    None
                } else {
                    Some(2 * (index - 1) + 1)
                }
            }
        }
    }

    pub(crate) fn query_cell_into(
        &self,
        cell: usize,
        out: &mut Vec<usize>,
        scratch: &mut QueryScratch,
    ) {
        out.clear();
        scratch.heap.clear();
        let mut node = self.base + cell;
        while node >= 1 {
            if let Some(list) = self.nodes.get(node)
                && !list.is_empty()
            {
                scratch.heap.push(Reverse((list[0] as usize, node, 0usize)));
            }
            node >>= 1;
        }
        while let Some(Reverse((position, node, offset))) = scratch.heap.pop() {
            out.push(position);
            let next = offset + 1;
            let list = &self.nodes[node];
            if next < list.len() {
                scratch
                    .heap
                    .push(Reverse((list[next] as usize, node, next)));
            }
        }
    }

    pub(crate) fn query_into(&self, time: f64, out: &mut Vec<usize>, scratch: &mut QueryScratch) {
        if let Some(cell) = self.cell_at(time) {
            self.query_cell_into(cell, out, scratch);
            return;
        }
        out.clear();
        if !self.inclusive {
            return;
        }
        for (position, (&start, &end)) in self.starts.iter().zip(&self.ends).enumerate() {
            if !(time < start || time > end) {
                out.push(position);
            }
        }
    }

    pub(crate) fn first_at(&self, time: f64) -> Option<usize> {
        let cell = self.cell_at(time)?;
        let mut node = self.base + cell;
        let mut best: Option<usize> = None;
        while node >= 1 {
            if let Some(list) = self.nodes.get(node)
                && let Some(&first) = list.first()
            {
                let position = first as usize;
                best = Some(best.map_or(position, |current| current.min(position)));
            }
            node >>= 1;
        }
        best
    }
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

pub(crate) struct IndexedCache<E, S, P> {
    key: Option<OverlayKey>,
    entries: Vec<E>,
    index: IntervalIndex,
    scratch: QueryScratch,
    active: Vec<usize>,
    active_cell: Option<usize>,
    active_animated: bool,
    samples: Vec<S>,
    next_samples: Vec<S>,
    prepared: Arc<[P]>,
    has_prepared: bool,
    empty: Arc<[P]>,
}

impl<E, S: PartialEq, P> Default for IndexedCache<E, S, P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E, S: PartialEq, P> IndexedCache<E, S, P> {
    pub(crate) fn new() -> Self {
        Self {
            key: None,
            entries: Vec::new(),
            index: IntervalIndex::empty(false),
            scratch: QueryScratch::default(),
            active: Vec::new(),
            active_cell: None,
            active_animated: false,
            samples: Vec::new(),
            next_samples: Vec::new(),
            prepared: Vec::new().into(),
            has_prepared: false,
            empty: Vec::new().into(),
        }
    }

    pub(crate) fn empty_prepared(&self) -> Arc<[P]> {
        Arc::clone(&self.empty)
    }

    pub(crate) fn key_matches(
        &self,
        project: &Arc<ProjectConfiguration>,
        output_size: XY<u32>,
    ) -> bool {
        self.key
            .as_ref()
            .is_some_and(|key| key.matches(project, output_size))
    }

    pub(crate) fn replace(
        &mut self,
        project: &Arc<ProjectConfiguration>,
        output_size: XY<u32>,
        entries: Vec<E>,
        index: IntervalIndex,
    ) {
        self.key = Some(OverlayKey::new(project, output_size));
        self.entries = entries;
        self.index = index;
        self.active.clear();
        self.active_cell = None;
        self.active_animated = false;
        self.samples.clear();
        self.next_samples.clear();
        self.has_prepared = false;
    }

    pub(crate) fn prepare(
        &mut self,
        project: &Arc<ProjectConfiguration>,
        output_size: XY<u32>,
        time: f64,
        build_entries: impl FnOnce(&ProjectConfiguration, XY<u32>) -> (Vec<E>, IntervalIndex),
        is_animated: impl Fn(&E) -> bool,
        mut sample: impl FnMut(&E) -> S,
        mut prepare: impl FnMut(&[E], &[usize], &[S]) -> Vec<P>,
    ) -> Arc<[P]> {
        if !self.key_matches(project, output_size) {
            let (entries, index) = build_entries(project, output_size);
            self.replace(project, output_size, entries, index);
        }
        let cell = self.index.cell_at(time);
        let same_cell = cell.is_some() && self.active_cell == cell;
        if !same_cell {
            self.index
                .query_into(time, &mut self.active, &mut self.scratch);
            self.active_cell = cell;
            self.active_animated = self
                .active
                .iter()
                .any(|&position| is_animated(&self.entries[position]));
            self.samples.clear();
            self.next_samples.clear();
            self.has_prepared = false;
        }
        if self.active.is_empty() {
            return Arc::clone(&self.empty);
        }
        if !self.active_animated {
            if !self.has_prepared {
                let prepared = prepare(&self.entries, &self.active, &[]);
                self.prepared = prepared.into();
                self.has_prepared = true;
            }
            return Arc::clone(&self.prepared);
        }
        self.next_samples.clear();
        for &position in &self.active {
            let sample = sample(&self.entries[position]);
            self.next_samples.push(sample);
        }
        if self.has_prepared && self.samples == self.next_samples {
            return Arc::clone(&self.prepared);
        }
        std::mem::swap(&mut self.samples, &mut self.next_samples);
        let prepared = prepare(
            self.entries.as_slice(),
            self.active.as_slice(),
            self.samples.as_slice(),
        );
        self.prepared = prepared.into();
        self.has_prepared = true;
        Arc::clone(&self.prepared)
    }
}

pub(crate) struct CacheCell<T> {
    state: Mutex<T>,
}

impl<T: Default> Default for CacheCell<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(T::default()),
        }
    }
}

impl<T> CacheCell<T> {
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.state.lock().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(seed: &mut u64) -> f64 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let bits = (*seed >> 11) as f64 / (1u64 << 53) as f64;
        (bits * 40.0 - 10.0) * 4.0
    }

    #[test]
    fn interval_index_matches_linear_predicates_in_display_order() {
        let mut seed = 0x1234_5678_9abc_def0;
        let mut intervals = Vec::new();
        for index in 0..300 {
            let mut start = next(&mut seed);
            let mut end = next(&mut seed);
            if index % 17 == 0 {
                start = f64::NAN;
            }
            if index % 23 == 0 {
                end = f64::NAN;
            }
            if index % 29 == 0 {
                end = f64::INFINITY;
            }
            if index % 31 == 0 {
                start = f64::NEG_INFINITY;
            }
            intervals.push((start, end));
        }
        let inclusive = IntervalIndex::inclusive(intervals.iter().copied());
        let finite_intervals: Vec<(f64, f64)> = intervals
            .iter()
            .copied()
            .filter(|(start, end)| start.is_finite() && end.is_finite() && end > start)
            .collect();
        let half_open = IntervalIndex::half_open(finite_intervals.iter().copied());
        let mut times = vec![f64::NEG_INFINITY, f64::INFINITY, f64::NAN, -0.0, 0.0];
        for (start, end) in &intervals {
            if !start.is_nan() {
                times.push(*start);
            }
            if !end.is_nan() {
                times.push(*end);
            }
        }
        for _ in 0..100 {
            times.push(next(&mut seed));
        }
        let mut out = Vec::new();
        let mut scratch = QueryScratch::default();
        for time in times {
            inclusive.query_into(time, &mut out, &mut scratch);
            let expected: Vec<usize> = intervals
                .iter()
                .enumerate()
                .filter(|(_, (start, end))| !(time < *start || time > *end))
                .map(|(index, _)| index)
                .collect();
            assert_eq!(out, expected, "inclusive time {time}");
            if finite_intervals.len() == intervals.len() {
                half_open.query_into(time, &mut out, &mut scratch);
                let expected: Vec<usize> = intervals
                    .iter()
                    .enumerate()
                    .filter(|(_, (start, end))| time.is_finite() && time >= *start && time < *end)
                    .map(|(index, _)| index)
                    .collect();
                assert_eq!(out, expected, "half-open time {time}");
            }
            let first = inclusive.first_at(time);
            let expected_first = if time.is_finite() {
                intervals
                    .iter()
                    .enumerate()
                    .find(|(_, (start, end))| !(time < *start || time > *end))
                    .map(|(index, _)| index)
            } else {
                None
            };
            assert_eq!(first, expected_first, "first inclusive time {time}");
        }
    }
}
